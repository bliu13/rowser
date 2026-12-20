//! Headless smoke test at the process seam: the shipped binary is run as a
//! subprocess and judged by its exit code and output. Process-level wiring
//! (env-var reading, logging init, exit codes, argument handling) cannot be
//! covered from inside the test process, so this file stays entirely at the
//! subprocess boundary.
//!
//! Every run goes through the shared [`support`] runner: the binary spawns
//! in its own process group, each wait is bounded by the session watchdog,
//! and a run past the bound — or a termination signal aimed at the test
//! process — kills the browser and any Servo content children it re-exec'd
//! before failing the test. No seam test can hang the suite or leak a
//! browser.
//!
//! In-process behaviour of the automation seam (ADR-0006) is unit-tested at
//! its home crates (`shell-iced`, `browser-sandbox`); the two never overlap.
//!
//! Run with: `cargo test -p browser-entry --test headless_smoke`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

/// The real `main()` dispatch: the headless flag selects the text mode, the
/// session runs, and the binary exits 0 with its startup report on stdout.
#[test]
fn headless_binary_runs_and_exits_zero() {
  let output = support::run_binary(&["--headless"], &[("ROWSER_HEADLESS", "1")], support::SESSION_WATCHDOG);
  assert!(
    output.status.success(),
    "headless run failed: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  assert!(stdout.contains("opened tab"), "startup report missing: {stdout}");
}

/// On a build without the `servo` feature, engine flags cannot be honoured:
/// each one fails loudly with exit code 2 and points at the feature, rather
/// than silently doing nothing. One subprocess per flag; the hint is printed
/// during argument parsing, before any mode selection.
#[cfg(not(feature = "servo"))]
#[test]
fn engine_flags_fail_loudly_without_the_servo_feature() {
  for flag in [
    ["--webdriver-port", "4444"],
    ["--screenshot-out", "/tmp/never-written.ppm"],
    ["--servo-url", "https://example.com"],
  ] {
    let output = support::run_binary(&flag, &[], support::SESSION_WATCHDOG);
    assert_eq!(output.status.code(), Some(2), "flag {flag:?} must exit 2");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
      stderr.contains("--features servo"),
      "flag {flag:?} must point at the feature: {stderr}"
    );
  }
}

/// Servo's re-exec pair must be judged at the process seam even when it is
/// malformed: `--content-process` without its token exits 2 naming the flag
/// instead of falling through to a session. Both builds reject it the same
/// way — the servo build because a pair without its token is a spawn bug,
/// the stub build because it has no content-process machinery to host — so
/// this pins the dispatch wiring in `main()` for either feature set. The
/// pure scan behind the rejection is unit-tested in `browser-engine-servo`;
/// this covers the seam those tests cannot see.
#[test]
fn malformed_content_process_pair_is_rejected() {
  let output = support::run_binary(&["--content-process"], &[], support::SESSION_WATCHDOG);
  assert_eq!(output.status.code(), Some(2), "malformed pair must exit 2");
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    stderr.contains("--content-process"),
    "rejection must name the flag: {stderr}"
  );
}
