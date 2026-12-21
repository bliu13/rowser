//! End-to-end gate for the driver keep-alive (ledger EG-09): with
//! `--webdriver-port`, the short-lived modes stay alive for a driver instead
//! of exiting before a session command can land — Servo's `NewSession`
//! waits for an already-open browsing context and never creates one.
//!
//! Three seams, all at the process boundary: a real WebDriver handshake
//! (hand-rolled HTTP — no client dependency) attaches to the kept-alive
//! session and Servo's shutdown extension route ends it cleanly; both
//! short-lived modes then survive SIGTERM with 128 + signum.
//!
//! The handshake test waits for the keep-alive announcement on stdout before
//! sending `NewSession`: the server binds at process start, but the first
//! view — the context a session attaches to — only exists once the load has
//! settled; an earlier request would race the `NewWindow` refusal path (the
//! engine crate's `webdriver` module documents its consequences), and this
//! suite must never trip one by accident.
//!
//! Gated on the real engine (the stub build rejects the flag, exit 2 —
//! pinned in `headless_smoke`) and, for the signal tests, on unix. Run:
//! `cargo test -p browser-entry --features servo --test webdriver_keepalive`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

#[cfg(feature = "servo")]
use std::io::{Read, Write};
#[cfg(feature = "servo")]
use std::net::{TcpListener, TcpStream};
#[cfg(feature = "servo")]
use std::process::{Command, Stdio};
#[cfg(feature = "servo")]
use std::sync::mpsc::{Receiver, RecvTimeoutError};
#[cfg(feature = "servo")]
use std::time::{Duration, Instant};

/// How long the handshake test waits for the server to bind and the session
/// to announce its keep-alive before failing: engine startup plus a loopback
/// load is a second or two on any machine; this bound catches a wedged
/// session without ever passing by accident.
#[cfg(feature = "servo")]
const STARTUP_BOUND: Duration = Duration::from_secs(30);

/// Bound from the driver's shutdown command (or the termination signal) to
/// process exit: the engine's own teardown deadline is 10 s (see
/// `browser_engine_servo`'s shutdown contract), so a well-behaved session
/// exits well inside this.
#[cfg(feature = "servo")]
const EXIT_BOUND: Duration = Duration::from_secs(30);

/// Grace for the wind-down when a session ignores the driver's shutdown, and
/// for collecting output after exit: the pipes close as every holder is gone;
/// anything holding them past this is outside the parent and the guard's
/// teardown sweeps it (same discipline as `support`'s pipe grace).
#[cfg(feature = "servo")]
const COLLECT_GRACE: Duration = Duration::from_secs(15);

/// Poll interval for the bounded pipe receives: idle-cheap, and short enough
/// that a wedged session shows up as a missed deadline rather than a stall.
#[cfg(feature = "servo")]
const PIPE_POLL: Duration = Duration::from_millis(250);

/// How long the signal tests let the session run before its group is
/// signalled: long enough for the load to settle and the keep-alive to
/// announce itself, short enough to stay far from every bound.
#[cfg(all(feature = "servo", unix))]
const SIGNAL_DELAY: Duration = Duration::from_secs(6);

/// The page `/` is answered with: minimal, valid HTML. The handshake only
/// needs a top-level browsing context to exist — any loaded document opens
/// one — but a real page keeps the fixture honest about what "loaded" means.
#[cfg(feature = "servo")]
const PAGE: &str = concat!(
  "<!DOCTYPE html>",
  "<html><head><title>rowser keep-alive</title></head>",
  "<body><p>hello rowser</p></body></html>"
);

#[cfg(feature = "servo")]
fn pages() -> Vec<(&'static str, support::FixtureBody)> {
  vec![("/", support::FixtureBody::Html(PAGE.to_string()))]
}

/// A loopback port that was free a moment ago: bind, read, release. The
/// WebDriver server binds every interface on its own thread right after
/// process start; losing the race to another local binder is theoretical on
/// a test machine, and would fail loudly (the server never answers) rather
/// than pass by accident.
#[cfg(feature = "servo")]
fn free_port() -> u16 {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
  listener.local_addr().expect("read the bound port").port()
}

/// Proxy variables would route loopback URLs through an external proxy and
/// break hermeticity; stripped from every run here (same discipline as
/// `support`'s runners).
#[cfg(feature = "servo")]
fn strip_proxy_env(cmd: &mut Command) {
  for name in [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
  ] {
    cmd.env_remove(name);
  }
}

/// The shipped binary under test: piped stdio (the handshake test talks to
/// the running session and reads what it prints), diagnostic logging on, and
/// a quiet environment.
#[cfg(feature = "servo")]
fn session_command(args: &[&str]) -> Command {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_rowser"));
  cmd
    .args(args)
    .env("RUST_LOG", "info")
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  strip_proxy_env(&mut cmd);
  cmd
}

/// Wait until the WebDriver server accepts connections, bounded. The bind
/// happens on the server's own thread right after process start; the poll
/// absorbs the gap between spawn and listen.
#[cfg(feature = "servo")]
fn wait_for_server(port: u16, bound: Duration) {
  let deadline = Instant::now() + bound;
  loop {
    if TcpStream::connect(("127.0.0.1", port)).is_ok() {
      return;
    }
    assert!(
      Instant::now() < deadline,
      "the WebDriver server never accepted a connection on port {port}"
    );
    std::thread::sleep(Duration::from_millis(50));
  }
}

/// One minimal HTTP/1.1 request: `Connection: close` so the server hangs up
/// after answering, and an optional JSON body with its exact length. The
/// Host header carries the port: the server's host check parses it as a URL
/// and requires the port to match the bound one (an IP-literal host passes
/// the hostname check outright). No HTTP client dependency — the wire here
/// is two requests and two responses, and a hand-rolled exchange keeps the
/// test hermetic and readable.
#[cfg(feature = "servo")]
fn http_request(port: u16, method: &str, path: &str, body: Option<&str>) -> String {
  let mut request = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
  if let Some(body) = body {
    request.push_str("Content-Type: application/json\r\n");
    request.push_str(&format!("Content-Length: {}\r\n", body.len()));
  }
  request.push_str("\r\n");
  if let Some(body) = body {
    request.push_str(body);
  }
  request
}

/// One request/response exchange over a fresh connection. The read side is
/// bounded: `Connection: close` makes the server hang up after answering,
/// but a wedged session must fail the test, not hang it. A failed exchange
/// reports only the caller's endpoint label and the body size: the request
/// line can carry the session id, and identifiers never ride log lines.
#[cfg(feature = "servo")]
fn exchange(port: u16, endpoint: &str, request: &str) -> String {
  let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("the server accepted a connection moments ago");
  stream.set_read_timeout(Some(EXIT_BOUND)).expect("set the read timeout");
  stream.write_all(request.as_bytes()).expect("write the request");
  stream.flush().expect("flush the request");
  let mut response = String::new();
  match stream.read_to_string(&mut response) {
    Ok(_) => response,
    Err(err) => panic!(
      "the WebDriver server did not answer cleanly on {endpoint} ({err}); body {} bytes",
      request.split("\r\n\r\n").nth(1).map(str::len).unwrap_or(0)
    ),
  }
}

/// One forwarded chunk of pipe output, or the read error that ended it.
#[cfg(feature = "servo")]
type PipeChunk = std::io::Result<Vec<u8>>;

/// Forward one pipe's bytes on its own thread until end of output. Std has
/// no bounded read for child pipes — no timeout API exists for them — so
/// every wait on the output happens on the receiving side as a bounded
/// receive; the thread ends at end of input, carrying a read error on the
/// channel so a failure stays distinguishable from a session that simply
/// ended.
#[cfg(feature = "servo")]
fn spawn_pipe_forwarder(pipe: impl Read + Send + 'static) -> Receiver<PipeChunk> {
  let (tx, rx) = std::sync::mpsc::channel();
  std::thread::spawn(move || {
    let mut pipe = pipe;
    let mut chunk = [0u8; 4096];
    loop {
      match pipe.read(&mut chunk) {
        Ok(0) => break,
        Ok(n) => {
          if tx.send(Ok(chunk[..n].to_vec())).is_err() {
            break;
          }
        }
        Err(err) => {
          let _ = tx.send(Err(err));
          break;
        }
      }
    }
  });
  rx
}

/// Collect the session's stdout until `needle` shows up (or the bound
/// passes), returning everything seen so far. The handshake test waits on
/// this before sending `NewSession`: the announcement proves the load
/// settled and the first view exists — the state a session can attach to. A
/// session that ends before announcing anything is exactly the pre-keep-alive
/// behaviour, and fails here carrying its output.
#[cfg(feature = "servo")]
fn wait_for_stdout(stdout: &Receiver<PipeChunk>, needle: &str, bound: Duration) -> Vec<u8> {
  let mut seen = Vec::new();
  let deadline = Instant::now() + bound;
  loop {
    match stdout.recv_timeout(PIPE_POLL) {
      Ok(Ok(chunk)) => {
        seen.extend_from_slice(&chunk);
        if String::from_utf8_lossy(&seen).contains(needle) {
          return seen;
        }
      }
      Ok(Err(err)) => panic!(
        "reading the session's stdout failed: {err}\n{}",
        String::from_utf8_lossy(&seen)
      ),
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => panic!(
        "the session ended before announcing {needle:?}:\n{}",
        String::from_utf8_lossy(&seen)
      ),
    }
    assert!(Instant::now() < deadline, "the session never announced {needle:?}");
  }
}

/// Drain one forwarded pipe into `into` until end of output, sharing the
/// caller's deadline; the collect contract lives in [`drain_session_output`].
/// A read error ends the drain as end-of-output: a killed child closes its
/// pipes mid-read.
#[cfg(feature = "servo")]
fn drain_forwarded(rx: &Receiver<PipeChunk>, deadline: &Instant, into: &mut Vec<u8>) {
  loop {
    assert!(
      Instant::now() < *deadline,
      "a pipe holder outlived the session's exit grace"
    );
    match rx.recv_timeout(PIPE_POLL) {
      Ok(Ok(chunk)) => into.extend_from_slice(&chunk),
      Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => return,
      Err(RecvTimeoutError::Timeout) => {}
    }
  }
}

/// Collect both pipes after the session exited, bounded by one shared
/// deadline: a pipe still open past it is held by something outside the
/// parent — the guard's teardown sweeps that, and whatever was read stands
/// as the diagnosis.
#[cfg(feature = "servo")]
fn drain_session_output(
  stdout: &Receiver<PipeChunk>,
  stderr: &Receiver<PipeChunk>,
  bound: Duration,
) -> (String, String) {
  let deadline = Instant::now() + bound;
  let mut out = Vec::new();
  let mut err = Vec::new();
  drain_forwarded(stdout, &deadline, &mut out);
  drain_forwarded(stderr, &deadline, &mut err);
  (
    String::from_utf8_lossy(&out).into_owned(),
    String::from_utf8_lossy(&err).into_owned(),
  )
}

/// The full EG-09 loop at the process seam: the kept-alive session answers a
/// real `NewSession` handshake, and the driver's shutdown command ends it
/// cleanly — exit 0, the keep-alive announcement and the load report on
/// stdout.
#[cfg(feature = "servo")]
#[test]
fn webdriver_session_attaches_and_driver_shutdown_ends_it() {
  // The fixture server ends — and its worker thread is joined — when this
  // scope exits, panic included; nothing outlives the test.
  let server = support::FixtureServer::spawn(pages());
  let url = server.url("/");
  let port = free_port();

  let cmd = session_command(&["--servo-url", &url, "--webdriver-port", &port.to_string()]);
  let mut guard = support::GuardedChild::spawn(cmd);
  // Both pipes are forwarded from the start: an unread pipe can fill its
  // buffer and wedge the session — stderr included while stdout is waited on.
  let stdout_rx = spawn_pipe_forwarder(guard.take_stdout().expect("stdout is piped"));
  let stderr_rx = spawn_pipe_forwarder(guard.take_stderr().expect("stderr is piped"));

  // The server binds as the process starts; the keep-alive announcement
  // proves the load settled and the first view exists — see this file's
  // module docs for why `NewSession` must not precede it.
  wait_for_server(port, STARTUP_BOUND);
  let announced = wait_for_stdout(&stdout_rx, "keeping the session alive", STARTUP_BOUND);

  // The W3C minimal handshake: an empty first-match entry matches anything.
  let new_session = exchange(
    port,
    "NewSession (POST /session)",
    &http_request(
      port,
      "POST",
      "/session",
      Some(r#"{"capabilities":{"firstMatch":[{}]}}"#),
    ),
  );
  assert!(
    new_session.starts_with("HTTP/1.1 2"),
    "NewSession was refused:\n{new_session}"
  );
  let session_id = new_session
    .split("\"sessionId\":\"")
    .nth(1)
    .and_then(|rest| rest.split('"').next())
    .expect("the handshake answered with a session id");

  // Servo's shutdown extension route: the driver asks the browser to end,
  // which ends the engine loop — the keep-alive's exit condition.
  let shutdown = exchange(
    port,
    "driver shutdown (DELETE /session/<id>/servo/shutdown)",
    &http_request(port, "DELETE", &format!("/session/{session_id}/servo/shutdown"), None),
  );
  assert!(
    shutdown.starts_with("HTTP/1.1 2"),
    "the shutdown route refused:\n{shutdown}"
  );

  // The session winds itself down: bounded exit, then the captured output.
  let status = match guard.wait_bounded(EXIT_BOUND) {
    Some(status) => status,
    None => {
      // The keep-alive ignored the driver's shutdown: signal it, give the
      // wind-down a grace, and fail carrying whatever it logged (the
      // guard's Drop kills what is left).
      guard.request_shutdown();
      let late = guard.wait_bounded(COLLECT_GRACE);
      let (stdout_text, stderr_text) = drain_session_output(&stdout_rx, &stderr_rx, COLLECT_GRACE);
      panic!("the session outlived the driver's shutdown (late status: {late:?}):\n{stdout_text}\n{stderr_text}");
    }
  };
  let (rest_out, rest_err) = drain_session_output(&stdout_rx, &stderr_rx, COLLECT_GRACE);
  let mut stdout_text = String::from_utf8_lossy(&announced).into_owned();
  stdout_text.push_str(&rest_out);

  assert!(
    status.success(),
    "the session did not exit cleanly: {status:?}\n{stdout_text}\n{rest_err}"
  );
  // The report still describes this flag's load — the driver's era changed
  // nothing in it — and the announcement said why the session lived.
  assert!(
    stdout_text.contains("keeping the session alive"),
    "{stdout_text}\n{rest_err}"
  );
  assert!(stdout_text.contains("load: Complete"), "{stdout_text}\n{rest_err}");
}

/// `--servo-url` + the flag must survive its page settling: pre-fix this
/// session exited on its own (exit 0) before any driver command could land;
/// post-fix it is still alive when signalled, and winds down carrying the
/// signal (128 + SIGTERM). The load outcome in the report stands on its own:
/// an interrupted keep-alive is not a failed load.
#[cfg(all(feature = "servo", unix))]
#[test]
fn servo_url_keep_alive_winds_down_on_sigterm() {
  let server = support::FixtureServer::spawn(pages());
  let url = server.url("/");
  let port = free_port();
  let cmd = session_command(&["--servo-url", &url, "--webdriver-port", &port.to_string()]);

  let output = support::run_guarded_signalled(cmd, EXIT_BOUND, SIGNAL_DELAY);
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert_eq!(
    output.status.code(),
    Some(143),
    "the kept-alive session did not exit with 143:\n{stdout}\n{stderr}"
  );
  // The announcement reached the user, and the report describes the load:
  // the session was asked to stop after it completed, not because of it.
  assert!(stdout.contains("keeping the session alive"), "{stdout}\n{stderr}");
  assert!(stdout.contains("load: Complete"), "{stdout}\n{stderr}");
}

/// The headless report mode does the same: pre-fix it exited right after
/// printing; post-fix it stays pumped for the driver until signalled. Its
/// page is `https://example.com` — background noise here: with or without
/// network, the load outcome never reaches the keep-alive, which ends only
/// on a signal (or a driver shutdown, which needs the handshake test's
/// client machinery to exercise).
#[cfg(all(feature = "servo", unix))]
#[test]
fn headless_keep_alive_winds_down_on_sigterm() {
  let port = free_port();
  let cmd = session_command(&["--headless", "--webdriver-port", &port.to_string()]);

  let output = support::run_guarded_signalled(cmd, EXIT_BOUND, SIGNAL_DELAY);
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert_eq!(
    output.status.code(),
    Some(143),
    "the kept-alive headless session did not exit with 143:\n{stdout}\n{stderr}"
  );
  assert!(
    stdout.contains("opened tab"),
    "the startup report is missing:\n{stdout}\n{stderr}"
  );
  assert!(stdout.contains("keeping the session alive"), "{stdout}\n{stderr}");
}
