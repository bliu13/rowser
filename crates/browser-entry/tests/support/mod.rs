//! Shared test support for the end-to-end tests under `tests/`: a loopback
//! fixture server with deterministic shutdown, a hardened child-process
//! runner for the shipped binary, and PPM readers for screenshot assertions.
//! Not a cargo test target — it is a module pulled in by the integration-test
//! crates with `mod support;`.
//!
//! The runner's contract is that no test run can hang or leak: every browser
//! child spawns in its own process group (so Servo's re-exec'd content
//! children share that group), every wait is bounded, a session past its
//! bound is killed group-and-all and fails the run carrying its captured
//! output, and — because the terminal only signals the test's own process
//! group — a termination signal aimed at the test process tears every live
//! child down before the harness exits.
//!
//! The helpers are plain std code (plus unix-only test dependencies): they
//! compile (and stay type-checked) in every build. Only the tests that run
//! the real engine are gated on the `servo` feature, so the fast stub loop
//! still checks this file.
#![allow(dead_code)] // called only from some test targets; see above

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(unix)]
use nix::sys::signal::Signal;
#[cfg(unix)]
use nix::unistd::Pid;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;

/// A fixture body: inlined page text, or generated binary bytes. The type
/// keeps the two apart end to end, so a binary fixture is never squeezed
/// through text machinery that would corrupt it.
pub enum FixtureBody {
  /// An HTML page, served as `text/html`.
  Html(String),
  /// Binary bytes (today: a PNG icon), served as `image/png`.
  Image(Vec<u8>),
}

/// The shared fixture table, keyed by request path. Bodies are inlined with
/// `include_str!`, so a missing or renamed fixture fails the build rather
/// than a test run. `/subresource-inner.html` is the iframe target of
/// `/subresource.html` and must be served on its own as well.
pub fn fixtures() -> Vec<(&'static str, FixtureBody)> {
  vec![
    (
      "/layout.html",
      FixtureBody::Html(include_str!("../fixtures/layout.html").to_string()),
    ),
    (
      "/script.html",
      FixtureBody::Html(include_str!("../fixtures/script.html").to_string()),
    ),
    (
      "/subresource.html",
      FixtureBody::Html(include_str!("../fixtures/subresource.html").to_string()),
    ),
    (
      "/subresource-inner.html",
      FixtureBody::Html(include_str!("../fixtures/subresource_inner.html").to_string()),
    ),
    (
      "/svg.html",
      FixtureBody::Html(include_str!("../fixtures/svg.html").to_string()),
    ),
  ]
}

/// Harness bound for any engine session the suite starts. The `--servo-url`
/// path carries its own 30 s deadline (see `DEADLINE` in the entry crate's
/// `servo_url_main`), which engine startup and slow machines eat into; the
/// `--headless` path carries none at all. Either way, a session past this
/// bound must fail the run — not hang the test harness forever.
pub const SESSION_WATCHDOG: Duration = Duration::from_secs(90);

/// Grace between signalling a hung session's group (SIGTERM) and killing it
/// outright (SIGKILL): enough for well-behaved children to wind down on
/// their own terms, short enough that a failure path never drags on.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// Bound on how long an exited session's output pipes may stay open before
/// the suite concludes something outside the parent is holding them (a
/// content child that outlived the session — the fault class this suite
/// guards against) and sweeps it.
const PIPE_GRACE: Duration = Duration::from_secs(10);

/// A loopback fixture server bound to an ephemeral port, answering request
/// paths from a fixed page table until dropped. Dropping ends the accept
/// loop and joins the worker — including when the surrounding test panics —
/// so no listener outlives its test.
pub struct FixtureServer {
  port: u16,
  stop: Arc<AtomicBool>,
  worker: Option<JoinHandle<()>>,
}

impl FixtureServer {
  /// Bind and serve `pages` by request path on an ephemeral loopback port.
  /// Unknown paths get a bare 404: Servo may follow up with things like a
  /// favicon, and a fixture server that only knows its fixtures should not
  /// answer them with fixture HTML.
  pub fn spawn(pages: Vec<(&'static str, FixtureBody)>) -> Self {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback listener");
    let port = listener.local_addr().expect("read the bound port").port();
    // The accept loop polls instead of blocking: std offers no portable way
    // to wake a blocked `accept`, and unwinding it would need a self-connect
    // or platform-specific code. The poll interval bounds shutdown latency.
    listener.set_nonblocking(true).expect("set the listener nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = std::thread::spawn(move || {
      while !worker_stop.load(Ordering::Relaxed) {
        match listener.accept() {
          Ok((stream, _)) => {
            let _ = respond(stream, &pages);
          }
          Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            std::thread::sleep(Duration::from_millis(20));
          }
          Err(_) => break,
        }
      }
    });
    Self {
      port,
      stop,
      worker: Some(worker),
    }
  }

  /// The base URL fetching `path` from this server.
  pub fn url(&self, path: &str) -> String {
    format!("http://127.0.0.1:{}{path}", self.port)
  }
}

impl Drop for FixtureServer {
  fn drop(&mut self) {
    self.stop.store(true, Ordering::Relaxed);
    if let Some(worker) = self.worker.take() {
      // The idle worker exits within one poll interval; an in-flight
      // response is bounded by the per-connection read timeout.
      let _ = worker.join();
    }
  }
}

/// Read one request head and answer it: the body registered for the request
/// path with `200`, or a bare 404. A stalled or never-finishing client is
/// dropped: the read timeout and the head-size bound keep this from wedging
/// the server thread.
fn respond(mut stream: TcpStream, pages: &[(&str, FixtureBody)]) -> std::io::Result<()> {
  stream.set_read_timeout(Some(Duration::from_secs(5)))?;
  let mut head = Vec::new();
  let mut buf = [0u8; 512];
  while !head.windows(4).any(|window| window == b"\r\n\r\n") {
    let read = stream.read(&mut buf)?;
    if read == 0 || head.len() > 8192 {
      break;
    }
    head.extend_from_slice(&buf[..read]);
  }
  // Request line: `GET <path> HTTP/1.1`. The method is ignored — the pages
  // are only ever fetched — and a malformed head simply matches no
  // registered path, which is a 404.
  let head = String::from_utf8_lossy(&head);
  let mut words = head.lines().next().unwrap_or("").split_whitespace();
  let _method = words.next();
  let path = words.next().unwrap_or("");
  match pages.iter().find(|(registered, _)| *registered == path) {
    Some((_, body)) => write_response(&mut stream, "200 OK", Some(body)),
    None => write_response(&mut stream, "404 Not Found", None),
  }
}

fn write_response(stream: &mut TcpStream, status: &str, body: Option<&FixtureBody>) -> std::io::Result<()> {
  let (content_type, bytes): (&str, &[u8]) = match body {
    Some(FixtureBody::Html(html)) => ("text/html; charset=utf-8", html.as_bytes()),
    Some(FixtureBody::Image(image)) => ("image/png", image),
    None => ("text/html; charset=utf-8", &[]),
  };
  // The head is plain text; the body rides as bytes and is never
  // interpolated into a formatted string — binary fixtures would not
  // survive that.
  let head = format!(
    "HTTP/1.1 {status}\r\n\
    Content-Type: {content_type}\r\n\
    Content-Length: {}\r\n\
    Connection: close\r\n\
    \r\n",
    bytes.len()
  );
  stream.write_all(head.as_bytes())?;
  stream.write_all(bytes)
}

// ---------------------------------------------------------------------------
// Process-group teardown (unix). Every guarded child spawns as the leader of
// its own process group (`process_group(0)`), so the browser and every Servo
// content process it re-execs share one addressable group — and one kill.
// ---------------------------------------------------------------------------

/// Pids (== process group ids) of every browser child the suite has spawned
/// and not yet torn down. The signal reaper drains this when the test
/// process is signalled, so a killed run never leaves browsers behind.
#[cfg(unix)]
static LIVE_CHILDREN: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// Send `signal` to the whole process group led by `pid`, best-effort: a
/// group that no longer exists (ESRCH) is success as far as cleanup cares.
#[cfg(unix)]
fn signal_process_group(pid: i32, signal: Signal) {
  let _ = nix::sys::signal::killpg(Pid::from_raw(pid), signal);
}

/// Tear down a child's whole process group — the browser and every Servo
/// content process it re-exec'd — but only while the group still has
/// members. The membership probe (killpg with no signal: error checking
/// only, nothing sent) keeps a recycled pid from dragging an unrelated
/// group down.
#[cfg(unix)]
fn teardown_group(pid: i32) {
  if nix::sys::signal::killpg(Pid::from_raw(pid), None).is_ok() {
    signal_process_group(pid, Signal::SIGKILL);
  }
}

#[cfg(not(unix))]
fn teardown_group(_pid: i32) {}

/// Kill every live guarded child. Runs on a normal thread (the signal
/// iterator delivers there, not in a signal handler), so locking is allowed.
#[cfg(unix)]
fn teardown_all_children() {
  let pids: Vec<i32> = {
    let mut live = LIVE_CHILDREN.lock().expect("the live-children table locks");
    std::mem::take(&mut *live)
  };
  for pid in pids {
    teardown_group(pid);
  }
}

/// Install the suite's termination handling once: a termination signal
/// aimed at the test process tears down every live browser child, then exits
/// the way the signal would have (128 + signum). Without this, a killed run
/// leaks its children — the terminal signals the test's own process group,
/// and the guarded children deliberately sit outside it.
#[cfg(unix)]
fn ensure_signal_reaper() {
  static REGISTERED: OnceLock<()> = OnceLock::new();
  if REGISTERED.set(()).is_err() {
    return;
  }
  use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
  let mut signals = match signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM]) {
    Ok(signals) => signals,
    Err(err) => panic!("the test suite cannot watch for termination signals: {err}"),
  };
  std::thread::spawn(move || {
    // `forever()` blocks until a termination signal arrives and yields it;
    // the first one tears every live child down and ends the harness the way
    // the signal would have (128 + signum). The iterator only ends when the
    // instance is closed, which never happens here — the `if let` keeps the
    // thread honest about that without inviting a "never loops" reading of
    // the exit.
    if let Some(signal) = signals.forever().next() {
      teardown_all_children();
      std::process::exit(128 + signal);
    }
  });
}

#[cfg(unix)]
fn register_live_child(pid: i32) {
  let mut live = LIVE_CHILDREN.lock().expect("the live-children table locks");
  live.push(pid);
}

/// A spawned browser child whose whole process tree the suite owns. It runs
/// in its own process group on unix (so Servo's re-exec'd content children
/// share that group and one kill reaches them all), it is registered in the
/// live-children table until torn down, and dropping it sweeps whatever is
/// left of its group. This is what keeps a hung, failed, or signalled test
/// run from leaving browsers behind.
#[derive(Debug)]
pub struct GuardedChild {
  child: Child,
  /// The child's pid, which doubles as its process group id on unix (it is
  /// spawned with `process_group(0)`, making it the group leader).
  pid: i32,
  reaped: bool,
}

impl GuardedChild {
  /// Spawn `cmd` under suite ownership. Stdio is whatever the caller
  /// configured (the runners force pipes); the child joins the suite's
  /// process-group discipline from this point on.
  pub fn spawn(mut cmd: Command) -> Self {
    #[cfg(unix)]
    ensure_signal_reaper();
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn().expect("run the browser binary");
    let pid = i32::try_from(child.id()).expect("a child pid fits the process-group table");
    #[cfg(unix)]
    register_live_child(pid);
    Self {
      child,
      pid,
      reaped: false,
    }
  }

  /// Poll for exit until `timeout`; `None` means it outlasted the bound.
  pub fn wait_bounded(&mut self, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
      match self.child.try_wait().expect("wait on the session process") {
        Some(status) => {
          self.reaped = true;
          self.deregister();
          return Some(status);
        }
        None if Instant::now() >= deadline => return None,
        None => std::thread::sleep(Duration::from_millis(50)),
      }
    }
  }

  /// Take the child's stdout pipe — for a caller that wants to talk to the
  /// running session and read what it prints while it lives. `None` when
  /// stdio was not piped.
  pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
    self.child.stdout.take()
  }

  /// Take the child's stderr pipe (same rules as [`Self::take_stdout`]).
  pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
    self.child.stderr.take()
  }

  /// Ask the group to wind down (SIGTERM where signals exist; a kill of the
  /// direct child elsewhere). [`Self::force_kill_group`] finishes the job.
  pub fn request_shutdown(&mut self) {
    #[cfg(unix)]
    signal_process_group(self.pid, Signal::SIGTERM);
    #[cfg(not(unix))]
    let _ = self.child.kill();
  }

  /// Kill the group outright (SIGKILL where signals exist; a kill of the
  /// direct child elsewhere) and reap what is left of it, so a killed run
  /// never leaves a zombie or a stray content process behind.
  pub fn force_kill_group(&mut self) {
    #[cfg(unix)]
    signal_process_group(self.pid, Signal::SIGKILL);
    #[cfg(unix)]
    if !self.reaped {
      // SIGKILL cannot be caught, blocked, or ignored: the reap below
      // cannot outlive the kill by more than scheduler latency.
      let _ = self.child.wait();
      self.reaped = true;
      self.deregister();
    }
    #[cfg(not(unix))]
    let _ = self.child.kill();
  }

  #[cfg(unix)]
  fn deregister(&mut self) {
    let mut live = LIVE_CHILDREN.lock().expect("the live-children table locks");
    if let Some(at) = live.iter().position(|pid| *pid == self.pid) {
      live.swap_remove(at);
    }
  }

  #[cfg(not(unix))]
  fn deregister(&mut self) {}
}

impl Drop for GuardedChild {
  fn drop(&mut self) {
    if !self.reaped {
      // Still running at test end — pass, panic, or timeout: the group goes
      // down with it. SIGKILL first; a teardown must not wait on a child
      // that ignores shutdown.
      self.force_kill_group();
    } else {
      // The browser exited on its own, but its content children may not
      // have: they share the group and may still hold the session's pipes.
      // Sweep only while the group has members (see `teardown_group`).
      #[cfg(unix)]
      teardown_group(self.pid);
    }
    self.deregister();
  }
}

/// Drain one child pipe to EOF on its own thread. A read error is treated as
/// end-of-output: a killed child closes its pipes mid-read.
fn spawn_pipe_reader(mut pipe: impl Read + Send + 'static) -> JoinHandle<Vec<u8>> {
  std::thread::spawn(move || {
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    buf
  })
}

/// Run `cmd` (the shipped binary) to completion under suite ownership, with
/// its stdio piped and every wait bounded. The child runs in its own process
/// group; on the watchdog bound it is signalled, given [`TERM_GRACE`] to
/// wind down, killed outright, and the run fails carrying whatever it
/// logged. After a clean parent exit, the output pipes are given
/// [`PIPE_GRACE`] to close — if they do not, something outside the parent is
/// holding them (content children that outlived the session), the group is
/// swept, and the run fails: a session whose content processes must be
/// killed to finish has not passed.
fn run_guarded(cmd: Command, watchdog: Duration) -> Output {
  run_guarded_inner(cmd, watchdog, |_: &mut GuardedChild| {})
}

/// Like [`run_guarded`], but signals the child's whole process group with
/// SIGTERM after `delay` has elapsed — the mid-session termination path a
/// guarded session must survive: wind down on its own terms and exit
/// carrying the signal in its status. The `watchdog` bound applies from the
/// signal on; a session that ignores it is killed outright and the run fails
/// with captured output.
#[cfg(unix)]
pub fn run_guarded_signalled(cmd: Command, watchdog: Duration, delay: Duration) -> Output {
  run_guarded_inner(cmd, watchdog, move |guard| {
    std::thread::sleep(delay);
    // The group gets the signal, not just the parent: the session records it
    // and winds down (see the `signals` module in the entry crate), while the
    // re-exec'd content children keep the default disposition and are reaped
    // at once.
    signal_process_group(guard.pid, Signal::SIGTERM);
  })
}

/// The shared body of [`run_guarded`] and [`run_guarded_signalled`]: piping,
/// bounded waits, watchdog teardown. `before_wait` runs after spawn and the
/// pipe readers' setup, immediately before the exit wait — a no-op for plain
/// runs.
fn run_guarded_inner<F>(mut cmd: Command, watchdog: Duration, before_wait: F) -> Output
where
  F: FnOnce(&mut GuardedChild),
{
  cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
  let mut guard = GuardedChild::spawn(cmd);
  let stdout_reader = spawn_pipe_reader(guard.child.stdout.take().expect("stdout is piped"));
  let stderr_reader = spawn_pipe_reader(guard.child.stderr.take().expect("stderr is piped"));

  // The reader threads hand their buffers back over a channel so the wait
  // for them can be bounded too: an unbounded join would turn a lingering
  // pipe holder into exactly the hang this runner exists to catch.
  let (tx, rx) = crossbeam_channel::bounded(1);
  std::thread::spawn(move || {
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let _ = tx.send((stdout, stderr));
  });

  before_wait(&mut guard);

  let status = match guard.wait_bounded(watchdog) {
    Some(status) => status,
    None => {
      // The watchdog fired: wind the group down, give it a moment to exit
      // on its own terms, then kill it outright and fail carrying the
      // captured output. A hung session must never pass, and never hang
      // the run.
      guard.request_shutdown();
      let _ = guard.wait_bounded(TERM_GRACE);
      guard.force_kill_group();
      let (stdout, stderr) = rx.recv_timeout(PIPE_GRACE).unwrap_or((Vec::new(), Vec::new()));
      panic!(
        "the session outlived its {:?} watchdog and was killed:\n{}\n{}",
        watchdog,
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
      );
    }
  };

  // The parent exited; its pipes should close as the readers hit EOF. Bound
  // that too (see the function docs): sweep the group if it does not, and
  // fail with whatever was buffered.
  let (stdout, stderr) = match rx.recv_timeout(PIPE_GRACE) {
    Ok(pair) => pair,
    Err(_) => {
      guard.force_kill_group();
      let (stdout, stderr) = rx.recv_timeout(PIPE_GRACE).unwrap_or((Vec::new(), Vec::new()));
      panic!(
        "the session exited but its pipes stayed open — content children \
        outlived it and were killed:\n{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
      );
    }
  };
  Output { status, stdout, stderr }
}

/// Run the shipped binary headless against `url` through the default
/// topology, writing the last rendered frame to `shot` as a PPM. Proxy
/// environment variables are stripped for hermeticity (a loopback URL must
/// never route through an external proxy), and `RUST_LOG=info` keeps the
/// engine's state transitions in the captured output so a failure is
/// diagnosable from it alone. Teardown and bounds are [`run_guarded`]'s.
pub fn run_headless_session(url: &str, shot: &Path) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_rowser"));
  cmd
    .arg("--servo-url")
    .arg(url)
    .arg("--screenshot-out")
    .arg(shot)
    .env("RUST_LOG", "info")
    // Proxy variables would route the loopback URL through an external proxy
    // and break hermeticity; stripped for this run only.
    .env_remove("http_proxy")
    .env_remove("https_proxy")
    .env_remove("all_proxy")
    .env_remove("HTTP_PROXY")
    .env_remove("HTTPS_PROXY")
    .env_remove("ALL_PROXY");
  run_guarded(cmd, SESSION_WATCHDOG)
}

/// Run the shipped binary with `args`, each `(name, value)` pair added to
/// the inherited environment, bounded by `watchdog`. Same teardown and bound
/// guarantees as [`run_headless_session`]; used by the seam tests that only
/// need argument-parsing behaviour. Defaults `RUST_LOG=info` (unless
/// `extra_env` supplies it) so captured output carries the session's INFO
/// lines on failure.
pub fn run_binary(args: &[&str], extra_env: &[(&str, &str)], watchdog: Duration) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_rowser"));
  cmd.args(args);
  // The binary's own default filter is `warn`, which would hide the session
  // and engine INFO lines a failure diagnosis needs from the captured output.
  // Default to `info`; an explicit pair in `extra_env` wins (and an inherited
  // `ROWSER_LOG` outranks both in the binary's own precedence).
  if !extra_env.iter().any(|(name, _)| *name == "RUST_LOG") {
    cmd.env("RUST_LOG", "info");
  }
  for (name, value) in extra_env {
    cmd.env(name, value);
  }
  run_guarded(cmd, watchdog)
}

/// Parse a P6 screenshot header, returning `(width, height)` and the offset
/// of the pixel bytes. The header is three newline-terminated lines (`P6`,
/// the dimensions, the max value); `None` when the input does not have that
/// shape.
pub fn ppm_header(ppm: &[u8]) -> Option<(usize, usize, usize)> {
  if !ppm.starts_with(b"P6\n") {
    return None;
  }
  let mut breaks = ppm.iter().enumerate().filter(|(_, byte)| **byte == b'\n');
  let after_magic = breaks.next()?; // the break ending "P6"
  let after_dims = breaks.next()?; // the break ending the dimensions
  let after_maxval = breaks.next()?; // the break ending the max value
  let dims = std::str::from_utf8(&ppm[after_magic.0 + 1..after_dims.0]).ok()?;
  let mut parts = dims.split_whitespace();
  let width: usize = parts.next()?.parse().ok()?;
  let height: usize = parts.next()?.parse().ok()?;
  Some((width, height, after_maxval.0 + 1))
}

/// The pixel bytes of a P6 screenshot; `None` when the input does not start
/// with the expected header shape.
pub fn pixel_data(ppm: &[u8]) -> Option<&[u8]> {
  ppm_header(ppm).map(|(_, _, offset)| &ppm[offset..])
}

/// Assert that every pixel of the rectangle `(x0, y0, w, h)` in the P6
/// screenshot equals `expected`; `what` names the region in the failure
/// message. The region is bounds-checked against the frame so a fixture that
/// outgrows the viewport fails loudly instead of slicing past the end.
pub fn assert_uniform_region(what: &str, ppm: &[u8], x0: usize, y0: usize, w: usize, h: usize, expected: [u8; 3]) {
  let (width, height, offset) = ppm_header(ppm).expect("the screenshot is a P6 file");
  assert!(
    x0 + w <= width && y0 + h <= height,
    "{what}: the {w}x{h} region at ({x0},{y0}) does not fit the {width}x{height} frame"
  );
  let pixels = &ppm[offset..];
  for y in y0..y0 + h {
    for x in x0..x0 + w {
      let at = (y * width + x) * 3;
      let got = [pixels[at], pixels[at + 1], pixels[at + 2]];
      assert_eq!(
        got, expected,
        "{what}: pixel ({x},{y}) is {got:?}, not the expected colour"
      );
    }
  }
}
