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
use std::sync::Arc;
use std::sync::atomic::AtomicU8;

mod signals;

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
  // Servo's content-process re-exec (ADR-0001): when the process split
  // runs, Servo relaunches this binary with `--content-process <token>`
  // for each content process. Handle it before anything else — a content
  // process is not a browser session and must never reach UI, headless,
  // or driver startup, and the dispatch must precede the logging install
  // below (the ordering constraint: see `maybe_run_content_process`'s
  // docs). The stub build has no content processes to host; it rejects
  // a stray pair instead of starting a session (Servo is not here to
  // re-exec).
  if browser_engine_servo::maybe_run_content_process(&std::env::args().collect::<Vec<_>>()) {
    // Unreachable: handling the pair ends the process inside Servo.
    return ExitCode::SUCCESS;
  }

  init_logging();

  log::info!("{BROWSER_NAME} starting");

  // Termination handling for the session process (see `signals`): the first
  // SIGINT/SIGTERM is recorded so every mode winds down through its bounded
  // teardown; a second one forces an immediate exit. Spawned after logging so
  // a degraded watcher can say why, and after the content-process dispatch
  // above — re-exec'd children keep the default disposition, so a terminal
  // Ctrl-C reaps them at once while the parent winds down on its own terms.
  let shutdown = signals::spawn();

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

  // `--screenshot-out <PATH>` is parsed here — before any mode selection —
  // so every configuration sees it: the stub build rejects the flag with a
  // feature hint (inside `screenshot_out_arg`), and below, the servo build
  // warns when the flag has no `--servo-url` to attach to.
  let screenshot_out = screenshot_out_arg();
  #[cfg(feature = "servo")]
  if screenshot_out.is_some() && servo_url_arg().is_none() {
    eprintln!("{BROWSER_NAME}: --screenshot-out only applies with --servo-url; ignoring it");
  }

  // UI by default; headless is opt-in via env var or flag so CI and
  // display-less machines can still exercise the broker + startup report.
  if headless_requested() {
    // Headless drives no engine, so `--servo-url` here would be dropped on
    // the floor: say so instead. (In a stub build this check never reports:
    // `servo_url_arg` exits with the feature hint first.)
    if servo_url_arg().is_some() {
      eprintln!("{BROWSER_NAME}: --servo-url is ignored in headless mode");
    }
    return headless_main(webdriver_port, &shutdown);
  }
  // `--servo-url <URL>`: load one page with the real engine, report what it
  // loaded, and exit. Proof-of-life for the Servo adapter without a window;
  // requires the `servo` feature (see AGENTS.md). `--screenshot-out <PATH>`
  // additionally writes the last rendered frame as a PPM image.
  if let Some(url) = servo_url_arg() {
    return servo_url_main(&url, screenshot_out.as_deref(), webdriver_port, &shutdown);
  }
  match shell_iced::ui::run(webdriver_port, Arc::clone(&shutdown)) {
    Ok(()) => {
      log::info!("session ended");
      // The UI exited on its own (the window closed) or on a recorded
      // signal; a signal that was seen decides the status, the way the
      // shell would have killed it.
      let signalled = signals::take(&shutdown);
      if signalled != 0 {
        ExitCode::from(signals::exit_code(signalled))
      } else {
        ExitCode::SUCCESS
      }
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
  for pixel in rgba.as_chunks::<4>().0 {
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
  if let browser_protocol::FrameHandle::SharedMemory { name, .. } = handle
    && let Some(resolved) = browser_frames::get(&name)
  {
    *slot = Some(resolved);
  }
}

/// Fold an announced favicon into the session's report holder: resolve the
/// store entry now and keep its dimensions for the report. Anything else —
/// no handle (the page has no icon any more), a GPU descriptor, or a name
/// the store does not hold — resets the holder to "no icon", so the report
/// simply omits the line rather than vouching for pixels it cannot resolve.
#[cfg(feature = "servo")]
fn keep_favicon(slot: &mut Option<(u32, u32)>, handle: Option<browser_protocol::FrameHandle>) {
  *slot = match handle {
    Some(browser_protocol::FrameHandle::SharedMemory { name, .. }) => {
      browser_frames::get(&name).map(|frame| (frame.width, frame.height))
    }
    _ => None,
  };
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

/// Without the `servo` feature there is no engine and no frame to write;
/// any occurrence of the flag means the user asked for a write this build
/// cannot perform, so exit with the feature hint rather than silently
/// producing no screenshot (same pattern as [`webdriver_port_arg`]).
#[cfg(not(feature = "servo"))]
fn screenshot_out_arg() -> Option<String> {
  let args: Vec<String> = std::env::args().collect();
  if args.iter().any(|arg| arg == "--screenshot-out") {
    eprintln!("{BROWSER_NAME}: --screenshot-out requires building with --features servo");
    eprintln!("{BROWSER_NAME}: cargo run --features browser-entry/servo -- --servo-url <URL> --screenshot-out <PATH>");
    std::process::exit(2);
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
fn servo_url_main(
  _url: &str,
  _screenshot_out: Option<&str>,
  _webdriver_port: Option<u16>,
  _signalled: &AtomicU8,
) -> ExitCode {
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
/// The report also carries the view's last announced favicon dimensions,
/// when the page has one (`favicon: WxH`); a page that never publishes an
/// icon simply omits the line.
///
/// Bounded by a wall-clock deadline rather than an event count: a page that
/// never finishes must still end the run, and a fast page should not wait.
/// A termination signal (`signalled_flag`, see the `signals` module) ends it
/// the same way — teardown and report included, status 128 + signum.
/// With `webdriver_port`, the session instead stays alive for the driver
/// once the load settles (ledger EG-09): the run ends when the driver shuts
/// the server down or a termination signal lands, and reporting, teardown,
/// and the exit status follow.
/// Returns `ExitCode::SUCCESS` when the load completed and any requested
/// screenshot was written, `FAILURE` otherwise.
#[cfg(feature = "servo")]
fn servo_url_main(
  url: &str,
  screenshot_out: Option<&str>,
  webdriver_port: Option<u16>,
  signalled_flag: &AtomicU8,
) -> ExitCode {
  use browser_engine_servo::{join_worker_bounded, spawn, spawn_mode_for};
  use std::time::{Duration, Instant};

  // Fail closed like every other typed-URL surface (see the threat model):
  // `--servo-url` is typing, and only absolute http/https may reach the
  // engine from it. This function drives the engine directly as described
  // below, but never without the check the shells apply — validate before
  // spawning, so a refused URL starts no session at all. The refusal states
  // the rule without echoing the URL, matching the shells' rejection logs.
  if !browser_sandbox::validate_navigable_url(url) {
    eprintln!("{BROWSER_NAME}: --servo-url accepts only absolute http/https URLs");
    return ExitCode::FAILURE;
  }

  /// Hard cap on the headless session. Long enough for a slow page over a
  /// bad connection, short enough that CI never hangs on it.
  const DEADLINE: Duration = Duration::from_secs(30);

  /// Bounded window to collect frames after a completed load, used only when
  /// a screenshot was requested. Servo queues the terminal load state before
  /// the load's own paint lands (callbacks fire during `spin_event_loop`,
  /// paints follow), so breaking on `Complete` alone can screenshot the
  /// pre-load blank frame instead of the loaded page. The window lets the
  /// first content paint reach the store; a session that never paints still
  /// reports honestly — a warning and no screenshot, never a fabricated
  /// frame — and the hard deadline above caps everything.
  const PAINT_GRACE: Duration = Duration::from_secs(2);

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
  // Confinement is the caller's decision here too — the same gated AND the
  // broker shells apply (the sandbox.os_policy toggle × the mirrored
  // availability matrix × the platform's chain-health answer). The adapter
  // keeps the last invariant: only content processes can be confined, so
  // asking is safe in either topology.
  let support = browser_sandbox::engine_sandbox_support();
  let confine = browser_sandbox::content_confinement(&config, support);
  let (to_engine, from_engine, worker, stopped) = spawn(spawn_mode_for(&config), webdriver_port, confine);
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
  // Latest favicon dimensions announced for this session's view, reported
  // alongside title and load state; `None` while the page has no icon (or
  // none has been announced — Servo stays silent for pages that never had
  // one, so absence here is not a failure).
  let mut favicon: Option<(u32, u32)> = None;
  // When `Complete` arrived, if the paint grace applies (pixels were
  // requested): the session keeps collecting frames for `PAINT_GRACE`
  // instead of ending on the load state alone. `None` while no grace is
  // pending — the run then ends exactly where it did before.
  let mut completed_at: Option<Instant> = None;
  // The signal that ends the session, once one arrives: consumed by the loop
  // below (the session winds down on its own tick) or, if it lands during the
  // teardown and reporting, by the check after them. Zero until then. Set
  // alongside `interrupted`, which keeps the report honest about what ended
  // the run: an interruption is not a load outcome.
  let mut signalled = 0u8;
  let mut interrupted = false;
  // The loop evaluates to the terminal load state: every break path yields
  // one, so there is no initial value to carry. The run exits non-zero on
  // anything but `Complete`.
  let final_state = 'session: loop {
    // A termination signal arrived (see the `signals` module): end the
    // session now — teardown and report below still run, bounded as usual.
    let sig = signals::take(signalled_flag);
    if sig != 0 {
      log::warn!("termination signal received; winding the session down");
      signalled = sig;
      interrupted = true;
      break 'session browser_protocol::LoadState::Failed;
    }
    // The paint grace elapsed: the terminal state is already `Complete`,
    // and everything collected since is the freshest the engine published.
    // Checked before the session deadline so the grace window's own expiry
    // is never preempted by the hard cap once reached; a load completing
    // inside the deadline's last `PAINT_GRACE` can still end `Failed`.
    if completed_at.is_some_and(|at| at.elapsed() >= PAINT_GRACE) {
      break 'session browser_protocol::LoadState::Complete;
    }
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
          // On `Complete` with pixels requested, start the bounded paint
          // grace and keep collecting instead of breaking: Servo queues this
          // terminal state before the load's own paint lands, so an
          // immediate break would screenshot the pre-load blank frame.
          // A failed load — or a run that asked for no pixels — ends here.
          if matches!(state, browser_protocol::LoadState::Complete) && screenshot_out.is_some() {
            if completed_at.is_none() {
              completed_at = Some(Instant::now());
            }
          } else {
            break 'session state;
          }
        }
      }
      Ok(browser_protocol::Event::Crashed { .. }) => {
        break 'session browser_protocol::LoadState::Failed;
      }
      Ok(browser_protocol::Event::FrameReady { handle, .. }) => keep_frame(&mut frame, handle),
      Ok(browser_protocol::Event::FaviconChanged { handle, .. }) => keep_favicon(&mut favicon, handle),
      // Other events (permissions, credentials, IME) are not part of this
      // proof-of-life; keep waiting for a load-state transition.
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
    match ev {
      browser_protocol::Event::FrameReady { handle, .. } => keep_frame(&mut frame, handle),
      browser_protocol::Event::FaviconChanged { handle, .. } => keep_favicon(&mut favicon, handle),
      _ => {}
    }
  }

  // Keep-alive for the driver (ledger EG-09): with a WebDriver server
  // running, this session *is* the browser a driver attaches to — Servo's
  // handshake waits for an already-open browsing context and never creates
  // one. It ends when the engine loop does (the driver's shutdown command,
  // or a dead worker) or a termination signal arrives; events meanwhile
  // narrate the driver's activity, not this flag's load, so they are
  // consumed and dropped.
  let mut kept_alive_signalled = 0u8;
  if let Some(port) = webdriver_port {
    println!(
      "{BROWSER_NAME}: keeping the session alive for the driver on port {port}; \
        a termination signal or the driver's shutdown ends it"
    );
    loop {
      let sig = signals::take(signalled_flag);
      if sig != 0 {
        log::warn!("termination signal received during the driver keep-alive; winding down");
        kept_alive_signalled = sig;
        break;
      }
      // A quiet page produces no events: the bounded wait keeps returning
      // to the signal check above.
      match from_engine.recv_timeout(Duration::from_millis(200)) {
        Ok(_) => {}
        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
      }
    }
  }

  // Deterministic teardown via `join_worker_bounded` (contract in its
  // docs): the report below must reach the user whatever the engine did.
  drop(to_engine);
  join_worker_bounded(worker, stopped);

  println!("{BROWSER_NAME}: servo-url session");
  println!("  requested: {url}");
  println!("  final url: {final_url}");
  println!("  title: {title}");
  if let Some((width, height)) = favicon {
    println!("  favicon: {width}x{height}");
  }
  if interrupted {
    // Honest about the interruption: the load did not fail, the session was
    // asked to stop (the exit status below carries the signal).
    println!("  load: interrupted");
  } else {
    println!("  load: {final_state:?}");
  }

  // The screenshot is attempted regardless of load outcome: a partially
  // rendered frame of a failed load is still useful diagnostic output. A
  // write that fails, though, fails the run — a script that asked for
  // --screenshot-out must not see success without the file on disk. (A
  // session that never published a frame only warns; see below.)
  let mut screenshot_failed = false;
  if let Some(path) = screenshot_out {
    match frame {
      Some(frame) => {
        let ppm = ppm_from(frame.width, frame.height, &frame.pixels);
        match std::fs::write(path, ppm) {
          Ok(()) => println!("  screenshot: {path} ({}x{})", frame.width, frame.height),
          Err(err) => {
            log::error!("could not write screenshot to {path}: {err}");
            eprintln!("{BROWSER_NAME}: could not write screenshot to {path}: {err}");
            screenshot_failed = true;
          }
        }
      }
      // No frame means the engine never painted this session (or published
      // under a name the store no longer holds); report, do not fail the
      // run — the load outcome above is the session's result.
      None => log::warn!("--screenshot-out: no frame was published for this session"),
    }
  }

  log::info!("session ended");

  // A signal that landed after the loop broke (keep-alive, teardown, or
  // reporting) still decides the status (128 + signum): the session was
  // asked to stop, and stopping is what happened. The load outcome stands —
  // an interrupted keep-alive is not a failed load.
  if signalled == 0 {
    signalled = kept_alive_signalled;
  }
  if signalled == 0 {
    signalled = signals::take(signalled_flag);
  }
  if signalled != 0 {
    return ExitCode::from(signals::exit_code(signalled));
  }

  if matches!(final_state, browser_protocol::LoadState::Complete) && !screenshot_failed {
    ExitCode::SUCCESS
  } else {
    ExitCode::FAILURE
  }
}

/// Text-mode entry: report the security posture and the open tabs, then exit.
///
/// `webdriver_port` is passed through to the engine like every other mode:
/// the flag must not be silently dropped wherever it happens to land. With a
/// port the session is no longer short-lived — it stays alive for the driver
/// after reporting (ledger EG-09) until the driver shuts the server down or a
/// termination signal lands.
///
/// `signalled_flag` is the entry binary's termination-signal flag (see the
/// `signals` module): a signal recorded during the session decides the exit
/// status instead of a clean success. The shell's Drop teardown runs either
/// way.
fn headless_main(webdriver_port: Option<u16>, signalled_flag: &AtomicU8) -> ExitCode {
  use std::time::Duration;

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
  // toggle), chain health (whether this platform's containment chain can be
  // activated at all), topology (only split mode gives content a process to
  // confine), and the engine's real ability to drive any of it. No claim
  // stands in for another.
  let split = matches!(
    browser_engine_servo::spawn_mode_for(&config),
    browser_engine_servo::SpawnMode::Split
  );
  let support = browser_sandbox::engine_sandbox_support();
  let toggle_on = config.is_enabled(browser_config::keys::OS_POLICY);
  let wanted = browser_sandbox::content_confinement(&config, support);
  match support {
    None => log::info!("no engine content-process containment on this OS/arch"),
    Some(primitive) if !split => {
      log::info!("containment available here ({primitive:?}) but content runs in-process: nothing to confine")
    }
    Some(primitive) if !toggle_on => {
      log::info!("containment available here ({primitive:?}) but sandbox.os_policy is off: content will be unsandboxed")
    }
    Some(primitive) if wanted => {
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
    Some(primitive) => {
      // Toggle on and a primitive exists, yet the session is not confined:
      // the platform declined to activate the engine's containment chain
      // here (a ROWSER_CONTENT_SANDBOX=1 override would have made `wanted`
      // true). Say exactly that — never blame the toggle when it is on.
      log::info!(
        "containment available here ({primitive:?}) and requested, but DECLINED: this platform's engine containment chain is known unhealthy (see ADR-0001); content will be unsandboxed (ROWSER_CONTENT_SANDBOX=1 forces it)"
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

  // Keep-alive for the driver (ledger EG-09): same rule and rationale as
  // `servo_url_main` — stay pumped until the engine loop ends (the driver's
  // shutdown command; the pump latches the disconnect) or a signal arrives.
  let mut signalled = 0u8;
  if let Some(port) = webdriver_port {
    println!(
      "{BROWSER_NAME}: keeping the session alive for the driver on port {port}; \
        a termination signal or the driver's shutdown ends it"
    );
    loop {
      let sig = signals::take(signalled_flag);
      if sig != 0 {
        log::warn!("termination signal received during the driver keep-alive; winding down");
        signalled = sig;
        break;
      }
      shell.pump_events();
      if !shell.engine_running() {
        break;
      }
      // A quiet page produces no events; the sleep bounds the poll so the
      // signal check above gets its turn.
      std::thread::sleep(Duration::from_millis(200));
    }
  }

  log::info!("session ended");

  // A termination signal during the session — or during the keep-alive — is
  // reported in the status instead of a clean success; one that lands late
  // (teardown included) reaches the check here too. The shell's Drop
  // teardown runs whichever way the function returns.
  if signalled == 0 {
    signalled = signals::take(signalled_flag);
  }
  if signalled != 0 {
    return ExitCode::from(signals::exit_code(signalled));
  }

  ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
