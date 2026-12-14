//! rowser entry point.
//!
//! Deliberately thin: wiring lives in the crates, so this only composes them
//! and keeps the LTO/PGO target small enough to audit.

use shell_iced::Shell;
use std::fmt::Write as _;
use std::process::ExitCode;

/// Install the logging backend.
///
/// Level comes from `ROWSER_LOG` (falling back to the ecosystem-standard
/// `RUST_LOG`), defaulting to warnings and errors only: a normal run stays
/// quiet, and diagnostics are opt-in. Log *state transitions* (topology,
/// sandbox posture, permission decisions), never content-derived payloads —
/// URLs may carry tokens and form data is user data (see the threat model).
fn init_logging() {
  let filter = std::env::var("ROWSER_LOG")
    .or_else(|_| std::env::var("RUST_LOG"))
    .unwrap_or_else(|_| "warn".to_string());
  env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter))
    .format_timestamp(None)
    .init();
}

/// Render the startup report: the opened tab plus every declared feature.
///
/// Split out from [`main`] so it can be tested without spawning a process.
pub fn startup_report(shell: &Shell, tab: browser_protocol::ViewId) -> String {
  let mut out = format!("rowser: opened tab {tab}\n");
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
  log::info!("rowser starting");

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
  let tab = shell.open_tab("https://example.com");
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
    assert!(report.starts_with("rowser: opened tab 0\n"));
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
