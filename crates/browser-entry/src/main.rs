//! Browser entry point.
//!
//! Deliberately thin: wiring lives in the crates, so this only composes them
//! and keeps the LTO/PGO target small enough to audit.
//!
//! By default this launches the iced window. Set `ROWSER_HEADLESS=1` (or
//! `--headless`) for the text startup report — used by CI smoke tests and
//! for diagnosing sandbox status on headless machines.

use browser_config::BROWSER_NAME;
use shell_iced::Shell;
use std::fmt::Write as _;
use std::process::ExitCode;

/// The log filter in effect: `ROWSER_LOG` falls back to the ecosystem-standard
/// `RUST_LOG`, which falls back to warnings and errors only — a normal run
/// stays quiet, and diagnostics are opt-in.
///
/// Pure (env values in, filter out) so the selection logic is testable without
/// touching the process environment or installing a logging backend.
/// Log *state transitions* (topology, sandbox posture, permission decisions),
/// never content-derived payloads — URLs may carry tokens and form data is
/// user data (see the threat model).
fn log_filter(rowser_log: Option<String>, rust_log: Option<String>) -> String {
  rowser_log.or(rust_log).unwrap_or_else(|| "warn".to_string())
}

/// Install the logging backend with the filter from [`log_filter`].
fn init_logging() {
  let filter = log_filter(std::env::var("ROWSER_LOG").ok(), std::env::var("RUST_LOG").ok());
  env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter))
    .format_timestamp(None)
    .init();
}

/// Render the startup report: the opened tab plus every declared feature.
///
/// Split out from [`main`] so it can be tested without spawning a process.
pub fn startup_report(shell: &Shell, tab: browser_protocol::ViewId) -> String {
  let mut out = format!("{BROWSER_NAME}: opened tab {tab}\n");
  for row in shell.feature_rows() {
    let _ = writeln!(
      out,
      "  [{}] {:<28} ({})",
      if row.enabled { 'x' } else { ' ' },
      row.label,
      row.key
    );
  }
  out
}

fn main() -> ExitCode {
  init_logging();
  log::info!("{BROWSER_NAME} starting");

  // UI by default; headless is opt-in via env var or flag so CI and
  // display-less machines can still exercise the broker + startup report.
  if headless_requested() {
    return headless_main();
  }
  // `--servo-url <URL>`: load one page with the real engine, report what it
  // loaded, and exit. Proof-of-life for the Servo adapter without a window;
  // requires the `servo` feature (see AGENTS.md).
  if let Some(url) = servo_url_arg() {
    return servo_url_main(&url);
  }
  match shell_iced::ui::run() {
    Ok(()) => {
      log::info!("session ended");
      ExitCode::SUCCESS
    }
    Err(err) => {
      // `iced::run` errors are almost always "no display backend" on a
      // headless machine. Point at the opt-out instead of a raw stack.
      log::error!("UI failed to start: {err}");
      eprintln!("{BROWSER_NAME}: could not open a window ({err})");
      eprintln!("{BROWSER_NAME}: re-run with ROWSER_HEADLESS=1 for the headless report");
      ExitCode::FAILURE
    }
  }
}

/// `ROWSER_HEADLESS=1` or a `--headless` argument selects the text mode.
fn headless_requested() -> bool {
  let args: Vec<String> = std::env::args().collect();
  headless_from(&args, std::env::var("ROWSER_HEADLESS").ok())
}

/// Pure core of the headless decision: a `--headless` argument or the
/// `ROWSER_HEADLESS` env var set to `1`. Split from [`headless_requested`]
/// so the logic is testable without touching the process environment.
fn headless_from(args: &[String], headless_env: Option<String>) -> bool {
  args.iter().any(|arg| arg == "--headless") || headless_env.as_deref() == Some("1")
}

/// Parse `--servo-url <URL>` from the argument list. `None` when absent.
///
/// Kept pure (args in, option out) so it is testable without a process.
fn servo_url_from(args: &[String]) -> Option<String> {
  args
    .iter()
    .position(|arg| arg == "--servo-url")
    .and_then(|pos| args.get(pos + 1).cloned())
}

#[cfg(feature = "servo")]
fn servo_url_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  servo_url_from(&args)
}

/// Without the `servo` feature there is no real engine to drive; say so and
/// point at the feature rather than silently doing nothing.
#[cfg(not(feature = "servo"))]
fn servo_url_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  if servo_url_from(&args).is_some() {
    eprintln!("{BROWSER_NAME}: --servo-url requires building with --features servo");
    eprintln!("{BROWSER_NAME}: cargo run --features browser-entry/servo -- --servo-url <URL>");
    std::process::exit(2);
  }
  None
}

/// Unreachable without the `servo` feature (the arg parser exits first); the
/// stub exists only so `main` type-checks in both configurations.
#[cfg(not(feature = "servo"))]
fn servo_url_main(_url: &str) -> ExitCode {
  unreachable!("servo_url_arg exits before this is called without the feature")
}

/// Headless real-engine session: open one tab, pump events until the load
/// settles (or the deadline passes), report URL/title/state, and exit.
///
/// Bounded by a wall-clock deadline rather than an event count: a page that
/// never finishes must still end the run, and a fast page should not wait.
/// Returns `ExitCode::SUCCESS` when the load completed, `FAILURE` otherwise.
#[cfg(feature = "servo")]
fn servo_url_main(url: &str) -> ExitCode {
  use browser_engine_servo::{spawn, spawn_mode_for};
  use std::time::{Duration, Instant};

  /// Hard cap on the headless session. Long enough for a slow page over a
  /// bad connection, short enough that CI never hangs on it.
  const DEADLINE: Duration = Duration::from_secs(30);

  // Drive the engine directly over the protocol seam rather than through the
  // broker Shell: the proof-of-life is that a real Servo load produces real
  // events (URL, title, load state), and the Shell would only add a layer of
  // state that drops the load state on the floor.
  let config = browser_config::FeatureConfig::with_defaults();
  let (to_engine, from_engine) = spawn(spawn_mode_for(&config));
  let id: browser_protocol::ViewId = 0;
  let _ = to_engine.send(browser_protocol::Command::CreateView {
    id,
    bounds: browser_protocol::DEFAULT_BOUNDS,
    url: url.to_string(),
  });

  let start = Instant::now();
  let mut final_url = String::new();
  let mut title = String::new();
  // The loop evaluates to the terminal load state: every break path yields
  // one, so there is no initial value to carry. The run exits non-zero on
  // anything but `Complete`.
  let final_state = 'session: loop {
    // Block for the next event; a `RecvTimeoutError` (deadline) ends the run.
    match from_engine.recv_timeout(Duration::from_millis(200)) {
      Ok(browser_protocol::Event::UrlChanged { url: u, .. }) => final_url = u,
      Ok(browser_protocol::Event::TitleChanged { title: t, .. }) => title = t,
      Ok(browser_protocol::Event::LoadState { state, .. }) => {
        if matches!(
          state,
          browser_protocol::LoadState::Complete | browser_protocol::LoadState::Failed
        ) {
          break 'session state;
        }
      }
      Ok(browser_protocol::Event::Crashed { .. }) => {
        break 'session browser_protocol::LoadState::Failed;
      }
      // Other events (permissions, IME, frames) are not part of this
      // proof-of-life; keep waiting for a load-state transition.
      Ok(_) => {}
      Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
        break 'session browser_protocol::LoadState::Failed;
      }
      Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
        if start.elapsed() >= DEADLINE {
          log::warn!("servo-url session hit the {DEADLINE:?} deadline");
          break 'session browser_protocol::LoadState::Failed;
        }
      }
    }
  };

  println!("{BROWSER_NAME}: servo-url session");
  println!("  requested: {url}");
  println!("  final url: {final_url}");
  println!("  title: {title}");
  println!("  load: {final_state:?}");
  log::info!("session ended");

  if matches!(final_state, browser_protocol::LoadState::Complete) {
    ExitCode::SUCCESS
  } else {
    ExitCode::FAILURE
  }
}

/// Text-mode entry: report the security posture and the open tabs, then exit.
fn headless_main() -> ExitCode {
  let mut shell = Shell::new();

  // Report the security-relevant posture once, at startup: what the OS can
  // contain with and whether the session is confined. Fails closed and says
  // so; never overstates.
  match browser_sandbox::sandbox_status() {
    Some(primitive) => log::info!("sandbox primitive available: {primitive:?}"),
    None => log::info!("no sandbox primitive on this OS: session is uncontained"),
  }

  // Stub session: open a tab and drain whatever the engine reports. Real
  // rendering, event loop, and window lifecycle land with the Servo adapter.
  // A refused URL is a bug (the address is fixed and navigable by design);
  // report it and fail rather than emitting a report for a session with no
  // tab — `expect_used` stays denied in shipped code, and a silent zero-tab
  // session would mislead CI.
  let Some(tab) = shell.open_tab("https://example.com") else {
    log::error!("the startup address was refused; this build is broken");
    return ExitCode::FAILURE;
  };
  shell.pump_events();

  print!("{}", startup_report(&shell, tab));
  log::info!("session ended");

  ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;

  #[test]
  fn report_lists_every_declared_feature() {
    let shell = Shell::new();
    let report = startup_report(&shell, 0);
    let lines: Vec<&str> = report.lines().skip(1).collect();
    assert_eq!(lines.len(), browser_config::FEATURES.len());
    assert!(report.starts_with(&format!("{BROWSER_NAME}: opened tab 0\n")));
  }

  #[test]
  fn report_marks_disabled_features() {
    let mut shell = Shell::new();
    assert!(shell.set_feature("experimental.web_platform", true));
    let report = startup_report(&shell, 0);
    let line = report
      .lines()
      .find(|l| l.contains("experimental.web_platform"))
      .expect("feature line");
    assert!(line.starts_with("  [x]"), "{line}");
  }

  #[test]
  fn servo_url_arg_is_parsed() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    assert_eq!(
      servo_url_from(&args(&["rowser", "--servo-url", "https://example.com"])),
      Some("https://example.com".into())
    );
    assert_eq!(servo_url_from(&args(&["rowser"])), None);
    // A flag with no value after it yields None, not a panic.
    assert_eq!(servo_url_from(&args(&["rowser", "--servo-url"])), None);
    // The flag must be standalone; a prefixed token is not it.
    assert_eq!(servo_url_from(&args(&["--servo-urlish"])), None);
  }

  #[test]
  fn headless_is_selected_by_flag_or_env() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    // Neither: UI mode.
    assert!(!headless_from(&args(&["rowser"]), None));
    // The flag alone selects headless.
    assert!(headless_from(&args(&["rowser", "--headless"]), None));
    // The env var alone selects headless.
    assert!(headless_from(&args(&["rowser"]), Some("1".into())));
    // Any other env value does not.
    assert!(!headless_from(&args(&["rowser"]), Some("0".into())));
    assert!(!headless_from(&args(&["rowser"]), Some("true".into())));
    // A lookalike token is not the flag.
    assert!(!headless_from(&args(&["rowser", "--headless-ish"]), None));
  }

  /// ROWSER_LOG wins over RUST_LOG; with neither, diagnostics stay quiet.
  #[test]
  fn log_filter_prefers_rowser_log_then_rust_log() {
    assert_eq!(log_filter(Some("debug".into()), Some("info".into())), "debug");
    assert_eq!(log_filter(None, Some("info".into())), "info");
    assert_eq!(log_filter(None, None), "warn");
    // An empty ROWSER_LOG still counts as set: the user chose "empty".
    assert_eq!(log_filter(Some(String::new()), Some("info".into())), "");
  }

  /// The headless entry point must run to completion over the stub engine:
  /// it opens a tab, pumps the worker's echo, and reports success. Covers the
  /// process-level wiring (`init_logging` excluded: installing a global logger
  /// twice in one test binary panics, and its filter logic is tested above).
  #[test]
  fn headless_main_runs_to_completion() {
    assert_eq!(headless_main(), ExitCode::SUCCESS);
  }

  /// Every feature key must appear exactly once in the report.
  #[test]
  fn report_has_no_duplicate_feature_keys() {
    let shell = Shell::new();
    let report = startup_report(&shell, 0);
    for feature in browser_config::FEATURES {
      assert_eq!(
        report.matches(feature.key).count(),
        1,
        "key {} appears {} times",
        feature.key,
        report.matches(feature.key).count()
      );
    }
  }
}
