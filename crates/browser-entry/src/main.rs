//! Browser entry point.
//!
//! Deliberately thin: wiring lives in the crates, so this only composes them
//! and keeps the LTO/PGO target small enough to audit.
//!
//! By default this launches the iced window. Set `ROWSER_HEADLESS=1` (or
//! `--headless`) for the text startup report — used by CI smoke tests and
//! for diagnosing sandbox status on headless machines.

use browser_config::{BROWSER_NAME, FeatureConfig, FeatureStatus};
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
  // The filter is applied directly rather than through `Builder::from_env`:
  // from_env reads `RUST_LOG` from the environment itself and would let it
  // override `ROWSER_LOG`, breaking the precedence [`log_filter`] documents.
  env_logger::Builder::new()
    .parse_filters(&filter)
    .format_timestamp(None)
    .init();
}

/// Render the startup report: the opened tab plus every declared feature.
///
/// Split out from [`main`] so it can be tested without spawning a process.
///
/// A feature with no enforcement path yet prints `[ ]` even when enabled, and
/// says `planned`: a checked box would claim a capability the session does not
/// have (hard rule: never overstate security). The enabled-but-unenforced
/// state stays visible as `(planned)` rather than hidden.
pub fn startup_report(shell: &Shell, tab: browser_protocol::ViewId) -> String {
  let mut out = format!("{BROWSER_NAME}: opened tab {tab}\n");
  for row in shell.feature_rows() {
    let mark = match (row.enabled, row.status) {
      (true, FeatureStatus::Enforced) => 'x',
      (true, FeatureStatus::Planned) => ' ',
      (false, _) => ' ',
    };
    let planned = if row.status == FeatureStatus::Planned {
      " planned"
    } else {
      ""
    };
    // `key` is bound locally: inline format captures only accept plain
    // identifiers, not field accesses like `{row.key}`.
    let key = row.key;
    let _ = writeln!(out, "  [{mark}] {:<28} ({key}{planned})", row.label);
  }
  out
}

fn main() -> ExitCode {
  init_logging();

  // Servo's content-process re-exec (ADR-0001): when the process split
  // runs, Servo relaunches this binary with `--content-process <token>`
  // for each content process. Handle it before anything else — a content
  // process is not a browser session and must never reach UI, headless,
  // or driver startup. The stub build reports "not handled" (Servo is
  // not here to re-exec).
  if browser_engine_servo::maybe_run_content_process(&std::env::args().collect::<Vec<_>>()) {
    // Unreachable: handling the pair ends the process inside Servo.
    return ExitCode::SUCCESS;
  }

  log::info!("{BROWSER_NAME} starting");

  // `--webdriver-port <PORT>`: run Servo's WebDriver HTTP server for the
  // session so external drivers can drive the browser (ADR-0006). Parsed
  // before mode selection: an invalid port must fail in every mode, not only
  // where it happens to be honoured.
  let webdriver_port = match webdriver_port_arg() {
    Ok(port) => port,
    Err(message) => {
      eprintln!("{BROWSER_NAME}: {message}");
      return ExitCode::FAILURE;
    }
  };

  // UI by default; headless is opt-in via env var or flag so CI and
  // display-less machines can still exercise the broker + startup report.
  if headless_requested() {
    return headless_main(webdriver_port);
  }
  // `--servo-url <URL>`: load one page with the real engine, report what it
  // loaded, and exit. Proof-of-life for the Servo adapter without a window;
  // requires the `servo` feature (see AGENTS.md). `--screenshot-out <PATH>`
  // additionally writes the last rendered frame as a PPM image.
  if let Some(url) = servo_url_arg() {
    let screenshot_out = screenshot_out_arg();
    return servo_url_main(&url, screenshot_out.as_deref(), webdriver_port);
  }
  match shell_iced::ui::run(webdriver_port) {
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

/// Parse `--webdriver-port <PORT>` from the argument list: the port when
/// present and valid.
///
/// `Err` carries the reason when the flag is there but its value is missing
/// or not a port number. Unlike [`servo_url_from`]'s silent `None`, an
/// explicit driver request that cannot be honoured fails loudly here: the
/// flag asks for a network listener, and falling through to the default mode
/// in silence would hide that nothing was bound.
///
/// Pure (args in, result out) so it is testable without a process.
fn webdriver_port_from(args: &[String]) -> Result<Option<u16>, String> {
  let Some(pos) = args.iter().position(|arg| arg == "--webdriver-port") else {
    return Ok(None);
  };
  let Some(raw) = args.get(pos + 1) else {
    return Err("--webdriver-port needs a port number after it".to_string());
  };
  raw
    .parse::<u16>()
    .map(Some)
    .map_err(|_| format!("--webdriver-port: {raw:?} is not a valid port number (0-65535)"))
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

/// Parse `--screenshot-out <PATH>` from the argument list. `None` when absent.
///
/// Pure like [`servo_url_from`]. Without the `servo` feature the flag is
/// inert, so this parser is too — it is only read where frames exist.
#[cfg(feature = "servo")]
fn screenshot_out_from(args: &[String]) -> Option<String> {
  args
    .iter()
    .position(|arg| arg == "--screenshot-out")
    .and_then(|pos| args.get(pos + 1).cloned())
}

/// Append a non-negative integer's decimal digits to `out` (PPM header
/// fields). Tiny and local: avoids pulling a formatting trait into a byte
/// vector where `write!` resolves ambiguously.
#[cfg(feature = "servo")]
fn write_u32(out: &mut Vec<u8>, value: u32) {
  if value == 0 {
    out.push(b'0');
    return;
  }
  let mut digits = [0u8; 10]; // u32::MAX is 10 digits
  let mut cursor = digits.len();
  let mut value = value;
  while value > 0 {
    cursor -= 1;
    digits[cursor] = b'0' + (value % 10) as u8;
    value /= 10;
  }
  out.extend_from_slice(&digits[cursor..]);
}

/// Encode a frame as a binary PPM (P6): the simplest raster format there is,
/// so the screenshot needs no image crate in the dependency graph. RGBA input
/// is dropped to RGB by design — PPM has no alpha channel, and a browser
/// screenshot never needs one.
///
/// Pure (bytes in, bytes out) so it is testable without touching the filesystem.
#[cfg(feature = "servo")]
fn ppm_from(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
  // The caller (frame store) guarantees `rgba.len() == width * height * 4`;
  // checked arithmetic keeps that contract honest where the debug assert is
  // live. Capacity comes from the buffer length rather than `width * height`
  // so the multiplication itself cannot overflow on any target.
  let expected = (width as usize)
    .checked_mul(height as usize)
    .and_then(|pixels| pixels.checked_mul(4))
    .is_some_and(|expected| expected == rgba.len());
  debug_assert!(expected, "ppm_from got pixel data of the wrong length");
  let mut out = Vec::with_capacity(15 + (rgba.len() / 4) * 3);
  // Header built by hand: a tiny itoa keeps this dependency-free and avoids
  // any formatting-trait imports on a byte vector.
  out.extend_from_slice(b"P6\n");
  write_u32(&mut out, width);
  out.push(b' ');
  write_u32(&mut out, height);
  out.extend_from_slice(b"\n255\n");
  for pixel in rgba.chunks_exact(4) {
    out.extend_from_slice(&pixel[..3]);
  }
  out
}

/// Fold an announced frame into the session's latest-frame holder: resolve
/// the store entry now and hold it by refcount, so a later repaint
/// replacing the entry in place cannot take the pixels away before the
/// screenshot. Handles that name no store entry are left as "no frame yet".
#[cfg(feature = "servo")]
fn keep_frame(slot: &mut Option<browser_frames::Frame>, handle: browser_protocol::FrameHandle) {
  if let browser_protocol::FrameHandle::SharedMemory { name, .. } = handle {
    if let Some(resolved) = browser_frames::get(&name) {
      *slot = Some(resolved);
    }
  }
}

#[cfg(feature = "servo")]
fn servo_url_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  servo_url_from(&args)
}

/// Parse `--screenshot-out <PATH>`; only meaningful alongside `--servo-url`.
#[cfg(feature = "servo")]
fn screenshot_out_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  screenshot_out_from(&args)
}

/// Parse `--webdriver-port <PORT>`; see [`webdriver_port_from`].
#[cfg(feature = "servo")]
fn webdriver_port_arg() -> Result<Option<u16>, String> {
  let args: Vec<String> = std::env::args().collect();
  webdriver_port_from(&args)
}

/// Without the `servo` feature there is no engine to drive; say so and point
/// at the feature rather than silently doing nothing.
#[cfg(not(feature = "servo"))]
fn webdriver_port_arg() -> Result<Option<u16>, String> {
  let args: Vec<String> = std::env::args().collect();
  // Any occurrence of the flag — valid value or not — means the user asked
  // for a server this build cannot start; the feature hint outranks the
  // parse verdict.
  match webdriver_port_from(&args) {
    Ok(None) => {}
    Err(_) | Ok(Some(_)) => {
      eprintln!("{BROWSER_NAME}: --webdriver-port requires building with --features servo");
      eprintln!("{BROWSER_NAME}: cargo run --features browser-entry/servo -- --webdriver-port <PORT>");
      std::process::exit(2);
    }
  }
  Ok(None)
}

/// Without the `servo` feature the flag is inert: there is no engine and no
/// frame to write. Say so once if it is set alongside `--servo-url`, so a
/// script does not silently get no screenshot.
#[cfg(not(feature = "servo"))]
fn screenshot_out_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  if args.iter().any(|arg| arg == "--screenshot-out") {
    eprintln!("{BROWSER_NAME}: --screenshot-out requires --servo-url (build with --features servo)");
  }
  None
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
fn servo_url_main(_url: &str, _screenshot_out: Option<&str>, _webdriver_port: Option<u16>) -> ExitCode {
  unreachable!("servo_url_arg exits before this is called without the feature")
}

/// Headless real-engine session: open one tab, pump events until the load
/// settles (or the deadline passes), report URL/title/state, and exit.
///
/// With `screenshot_out`, the last frame the engine published for the view
/// is additionally written to that path as a binary PPM. The pixels never
/// ride the event channel: `FrameReady` carries only a store name, and the
/// frame lives in the process-wide [`browser_frames`] store (zero-copy rule).
///
/// Bounded by a wall-clock deadline rather than an event count: a page that
/// never finishes must still end the run, and a fast page should not wait.
/// Returns `ExitCode::SUCCESS` when the load completed, `FAILURE` otherwise.
#[cfg(feature = "servo")]
fn servo_url_main(url: &str, screenshot_out: Option<&str>, webdriver_port: Option<u16>) -> ExitCode {
  use browser_engine_servo::{spawn, spawn_mode_for};
  use std::time::{Duration, Instant};

  /// Hard cap on the headless session. Long enough for a slow page over a
  /// bad connection, short enough that CI never hangs on it.
  const DEADLINE: Duration = Duration::from_secs(30);

  // Drive the engine directly over the protocol seam rather than through the
  // broker Shell: the proof-of-life is that a real Servo load produces real
  // events (URL, title, load state), and the Shell would only add a layer of
  // state that drops the load state on the floor.
  let mut config = FeatureConfig::with_defaults();
  if webdriver_port.is_some() {
    // A running WebDriver server makes automation a live capability: the
    // declared feature must reflect it (the same rule `Shell::with_config`
    // applies for shell-hosted sessions).
    config.set(browser_config::AUTOMATION_ENABLED_KEY, true);
  }
  // Confinement is the caller's decision here too — the same AND that the
  // broker shells apply (the sandbox.os_policy toggle × the mirrored
  // availability matrix). The adapter keeps the last invariant: only content
  // processes can be confined, so asking is safe in either topology.
  let support = browser_sandbox::engine_sandbox_support();
  let confine = browser_sandbox::content_confinement(&config, support);
  let (to_engine, from_engine) = spawn(spawn_mode_for(&config), webdriver_port, confine);
  let id: browser_protocol::ViewId = 0;
  let _ = to_engine.send(browser_protocol::Command::CreateView {
    id,
    bounds: browser_protocol::DEFAULT_BOUNDS,
    url: url.to_string(),
  });

  let start = Instant::now();
  let mut final_url = String::new();
  let mut title = String::new();
  // Latest frame the engine published for this session's view, resolved
  // from the store the moment its name is announced; `None` until the
  // first paint lands. Holding the frame rather than its name matters:
  // every later repaint replaces the view's store entry in place, so a
  // remembered name would resolve to whichever pixels landed last (and
  // vanish entirely if the view closed). The held pixels are a refcounted
  // buffer, so replacement of the store entry cannot free them.
  let mut frame: Option<browser_frames::Frame> = None;
  // The loop evaluates to the terminal load state: every break path yields
  // one, so there is no initial value to carry. The run exits non-zero on
  // anything but `Complete`.
  let final_state = 'session: loop {
    // Check the deadline every iteration, not only on a `recv_timeout`
    // timeout: a page that keeps painting (or sending events) never leaves
    // a 200 ms idle gap for the timeout to fire in, and would hang the
    // session forever.
    if start.elapsed() >= DEADLINE {
      log::warn!("servo-url session hit the {DEADLINE:?} deadline");
      break 'session browser_protocol::LoadState::Failed;
    }
    // Block for the next event, waking at least every 200 ms so the check
    // above gets its turn; `Disconnected` ends the run.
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
      Ok(browser_protocol::Event::FrameReady { handle, .. }) => keep_frame(&mut frame, handle),
      // Other events (permissions, IME) are not part of this proof-of-life;
      // keep waiting for a load-state transition.
      Ok(_) => {}
      Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
        break 'session browser_protocol::LoadState::Failed;
      }
      // Nothing arrived within 200 ms: loop back so the deadline check at
      // the top of the iteration can end a stalled session.
      Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
    }
  };

  // The terminal load state is queued before the same iteration's
  // `FrameReady` (Servo's callbacks land during `spin_event_loop`, paints
  // happen after it), so the loop can break with the freshest announcement
  // still in the channel. Consume whatever is ready so the screenshot is
  // the latest frame, not one queued behind the state that ended the run.
  while let Ok(ev) = from_engine.try_recv() {
    if let browser_protocol::Event::FrameReady { handle, .. } = ev {
      keep_frame(&mut frame, handle);
    }
  }

  println!("{BROWSER_NAME}: servo-url session");
  println!("  requested: {url}");
  println!("  final url: {final_url}");
  println!("  title: {title}");
  println!("  load: {final_state:?}");

  // The screenshot is attempted regardless of load outcome: a partially
  // rendered frame of a failed load is still useful diagnostic output.
  if let Some(path) = screenshot_out {
    match frame {
      Some(frame) => {
        let ppm = ppm_from(frame.width, frame.height, &frame.pixels);
        match std::fs::write(path, ppm) {
          Ok(()) => println!("  screenshot: {path} ({}x{})", frame.width, frame.height),
          Err(err) => log::error!("could not write screenshot to {path}: {err}"),
        }
      }
      // No frame means the engine never painted this session (or published
      // under a name the store no longer holds); report, do not fail the
      // run — the load outcome above is the session's result.
      None => log::warn!("--screenshot-out: no frame was published for this session"),
    }
  }

  log::info!("session ended");

  if matches!(final_state, browser_protocol::LoadState::Complete) {
    ExitCode::SUCCESS
  } else {
    ExitCode::FAILURE
  }
}

/// Text-mode entry: report the security posture and the open tabs, then exit.
///
/// `webdriver_port` is passed through to the engine like every other mode:
/// the report session is short-lived, but the flag must not be silently
/// dropped wherever it happens to land.
fn headless_main(webdriver_port: Option<u16>) -> ExitCode {
  let config = FeatureConfig::with_defaults();
  let mut shell = Shell::with_config(config.clone(), webdriver_port);

  // Report the security-relevant posture once, at startup: what the OS can
  // contain with and whether the session is confined. Fails closed and says
  // so; never overstates.
  match browser_sandbox::sandbox_status() {
    Some(primitive) => log::info!("sandbox primitive available: {primitive:?}"),
    None => log::info!("no sandbox primitive on this OS: session is uncontained"),
  }
  // Engine-side containment, stated without blur: availability (the mirrored
  // engine matrix for this OS+ISA pair), intent (the sandbox.os_policy
  // toggle), topology (only split mode gives content a process to confine),
  // and the engine's real ability to drive any of it. No claim stands in
  // for another.
  let split = matches!(
    browser_engine_servo::spawn_mode_for(&config),
    browser_engine_servo::SpawnMode::Split
  );
  let support = browser_sandbox::engine_sandbox_support();
  let wanted = browser_sandbox::content_confinement(&config, support);
  match support {
    None => log::info!("no engine content-process containment on this OS/arch"),
    Some(primitive) if !split => {
      log::info!("containment available here ({primitive:?}) but content runs in-process: nothing to confine")
    }
    Some(primitive) if !wanted => {
      log::info!("containment available here ({primitive:?}) but sandbox.os_policy is off: content will be unsandboxed")
    }
    Some(primitive) => {
      // Requested where supported; whether it actually happens depends on
      // the engine build — only the real one can drive Servo's profiles.
      #[cfg(feature = "servo")]
      log::info!(
        "engine content confinement requested where supported: {primitive:?} (Servo drives its sandbox profiles)"
      );
      #[cfg(not(feature = "servo"))]
      log::info!(
        "containment available here ({primitive:?}) and requested, but the stub engine cannot drive it: unsandboxed"
      );
    }
  }

  // The session opens a tab and drains whatever the engine reports. A
  // refused URL is a bug (the address is fixed and navigable by design);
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
    // Enabled, but with no enforcement path: an unchecked box labelled
    // `planned`, never `[x]`.
    assert!(line.starts_with("  [ ]"), "{line}");
    assert!(line.contains("planned"), "{line}");
  }

  /// An enforced feature that is on checks its box; a security feature the
  /// broker actually honours must not be reported as merely planned.
  #[test]
  fn report_checks_enforced_features() {
    let shell = Shell::new();
    let report = startup_report(&shell, 0);
    let line = report
      .lines()
      .find(|l| l.contains(browser_config::keys::BROKERED_PERMISSIONS))
      .expect("feature line");
    assert!(line.starts_with("  [x]"), "{line}");
    assert!(!line.contains("planned"), "{line}");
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

  // The parser and encoder only exist with the `servo` feature (the flag is
  // inert without an engine), so the tests gate with it.
  #[cfg(feature = "servo")]
  #[test]
  fn screenshot_out_arg_is_parsed() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    assert_eq!(
      screenshot_out_from(&args(&["rowser", "--screenshot-out", "/tmp/shot.ppm"])),
      Some("/tmp/shot.ppm".into())
    );
    assert_eq!(screenshot_out_from(&args(&["rowser"])), None);
    // A flag with no value after it yields None, not a panic.
    assert_eq!(screenshot_out_from(&args(&["rowser", "--screenshot-out"])), None);
    // The flag must be standalone; a prefixed token is not it.
    assert_eq!(screenshot_out_from(&args(&["--screenshot-output"])), None);
  }

  /// The PPM encoder must produce a valid binary P6 file: header, then
  /// width*height*3 bytes of RGB in row order, alpha dropped.
  #[cfg(feature = "servo")]
  #[test]
  fn ppm_encoder_writes_p6_rgb() {
    // 2x1 image: red pixel then green pixel, both opaque.
    let rgba = [255, 0, 0, 255, 0, 255, 0, 255];
    let ppm = ppm_from(2, 1, &rgba);
    // Header: "P6\n2 1\n255\n" = 11 bytes, then 6 RGB bytes.
    assert_eq!(&ppm[..11], b"P6\n2 1\n255\n");
    assert_eq!(ppm.len(), 17);
    assert_eq!(&ppm[11..14], &[255, 0, 0]);
    assert_eq!(&ppm[14..17], &[0, 255, 0]);
  }

  #[cfg(feature = "servo")]
  #[test]
  fn ppm_encoder_handles_zero_size() {
    let ppm = ppm_from(0, 0, &[]);
    // "P6\n0 0\n255\n" is 11 bytes, and no pixel data follows.
    assert_eq!(&ppm[..], b"P6\n0 0\n255\n");
    assert_eq!(ppm.len(), 11);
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
    assert_eq!(headless_main(None), ExitCode::SUCCESS);
  }

  #[test]
  fn webdriver_port_arg_is_parsed() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    assert_eq!(
      webdriver_port_from(&args(&["rowser", "--webdriver-port", "4444"])),
      Ok(Some(4444))
    );
    assert_eq!(webdriver_port_from(&args(&["rowser"])), Ok(None));
    // An explicit request that cannot be honoured fails loudly: a missing
    // or invalid value is never a silent fall-through to the default mode.
    assert!(webdriver_port_from(&args(&["rowser", "--webdriver-port"])).is_err());
    assert!(webdriver_port_from(&args(&["rowser", "--webdriver-port", "abc"])).is_err());
    assert!(webdriver_port_from(&args(&["rowser", "--webdriver-port", "65536"])).is_err());
    // The flag must be standalone; a prefixed token is not it.
    assert_eq!(webdriver_port_from(&args(&["--webdriver-portish"])), Ok(None));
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
