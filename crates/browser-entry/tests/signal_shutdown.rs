//! End-to-end gate for bounded termination handling in `--servo-url` mode:
//! a session stalled on a silent server must wind itself down when signalled
//! and exit carrying the signal (128 + signum) — never hang, and never be
//! killed by the harness watchdog first.
//!
//! The stall is a loopback listener that accepts the request and never
//! answers: the engine waits on a response that will not come, which is the
//! state a real-world network hang leaves a session in. SIGTERM goes to the
//! child's whole process group after [`SIGNAL_DELAY`]; the parent session is
//! expected to record it, tear down through its bounded contract, report, and
//! exit with the shell-convention status. The re-exec'd content children keep
//! the default signal disposition and are reaped at once; the harness's
//! group discipline sweeps whatever remains either way.
//!
//! Gated on the real engine (the stub has no session to stall) and on unix
//! (signals), like the rest of the servo suite. Run with:
//! `cargo test -p browser-entry --features servo --test signal_shutdown`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

#[cfg(all(feature = "servo", unix))]
use std::net::{TcpListener, TcpStream};
#[cfg(all(feature = "servo", unix))]
use std::sync::Arc;
#[cfg(all(feature = "servo", unix))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(feature = "servo", unix))]
use std::time::Duration;

/// How long the session runs before its process group is signalled: long
/// enough for the engine to start and stall on the silent server, short
/// enough that the test never approaches its bound. If the engine ever gave
/// up on a silent connection faster than this, the session would end on its
/// own before the signal — the exit-status assertion below fails loudly
/// rather than passing by accident.
#[cfg(all(feature = "servo", unix))]
const SIGNAL_DELAY: Duration = Duration::from_secs(2);

/// Bound from the signal to exit. The engine's own teardown deadline is 10 s
/// (see `browser_engine_servo`'s shutdown contract), so a session that winds
/// down as contracted exits well inside this; anything slower is a hang the
/// harness kills and fails with captured output.
#[cfg(all(feature = "servo", unix))]
const EXIT_BOUND: Duration = Duration::from_secs(30);

/// A loopback listener that accepts connections and never answers: the
/// request stalls inside the engine, which is exactly the state a real
/// network hang leaves a session in. Accepted streams are held open — a
/// closed socket would end the load with an error instead of stalling it.
/// Mirrors [`support::FixtureServer`]'s shape: nonblocking accept loop,
/// bounded-stop flag, worker joined on drop — no listener outlives its test.
#[cfg(all(feature = "servo", unix))]
struct Blackhole {
  port: u16,
  stop: Arc<AtomicBool>,
  worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(all(feature = "servo", unix))]
impl Blackhole {
  fn spawn() -> Self {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback listener");
    let port = listener.local_addr().expect("read the bound port").port();
    // Same nonblocking poll as the fixture server: std offers no portable way
    // to wake a blocked `accept`, and the poll interval bounds shutdown
    // latency.
    listener.set_nonblocking(true).expect("set the listener nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = std::thread::spawn(move || {
      // Held silent: never read, never answered. The connections drop when
      // the worker exits (the stop flag ends its loop within one poll).
      let mut held: Vec<TcpStream> = Vec::new();
      while !worker_stop.load(Ordering::Relaxed) {
        match listener.accept() {
          Ok((stream, _)) => held.push(stream),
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

  fn url(&self) -> String {
    format!("http://127.0.0.1:{}/", self.port)
  }
}

#[cfg(all(feature = "servo", unix))]
impl Drop for Blackhole {
  fn drop(&mut self) {
    self.stop.store(true, Ordering::Relaxed);
    if let Some(worker) = self.worker.take() {
      // The idle worker exits within one poll interval; the held connections
      // go with it.
      let _ = worker.join();
    }
  }
}

#[cfg(all(feature = "servo", unix))]
#[test]
fn servo_url_session_winds_down_on_sigterm() {
  // The silent server ends — and its worker thread is joined — when this
  // scope exits, panic included; nothing outlives the test.
  let blackhole = Blackhole::spawn();

  let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_rowser"));
  cmd
    .arg("--servo-url")
    .arg(blackhole.url())
    .env("RUST_LOG", "info")
    // Proxy variables would route the loopback URL through an external proxy
    // and break hermeticity; stripped for this run only (same discipline as
    // `support::run_headless_session`).
    .env_remove("http_proxy")
    .env_remove("https_proxy")
    .env_remove("all_proxy")
    .env_remove("HTTP_PROXY")
    .env_remove("HTTPS_PROXY")
    .env_remove("ALL_PROXY");

  // The session stalls on the silent server; after SIGNAL_DELAY its group is
  // signalled and the bounded wait decides: exit carrying the signal, or a
  // failure with captured output. Never a hang.
  let output = support::run_guarded_signalled(cmd, EXIT_BOUND, SIGNAL_DELAY);

  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);

  // POSIX convention: 128 + SIGTERM. The session wound itself down — it was
  // not killed by the harness watchdog (that path fails the run instead).
  assert_eq!(
    output.status.code(),
    Some(143),
    "the signalled session did not exit with 143:\n{stdout}\n{stderr}"
  );
  // The report still reached the user, and says what happened: an
  // interruption is not a load failure.
  assert!(stdout.contains("servo-url session"), "{stdout}");
  assert!(stdout.contains("load: interrupted"), "{stdout}");
}
