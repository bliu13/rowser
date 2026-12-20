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
///
/// Stub-only, because in-process split runs cannot work from a test harness:
/// with the `servo` feature the default topology makes Servo re-exec
/// `current_exe()` with `--content-process <token>` for each content process
/// (ADR-0001), and here that executable is the libtest harness — it rejects
/// the flag before any rowser code runs, so the handshake never completes and
/// dropping the shell joins a worker wedged inside Servo forever. In-process
/// split runs only work when the current executable is the shipped binary;
/// that path is covered at the process seam by
/// `headless_smoke::headless_binary_runs_and_exits_zero` in either build.
#[cfg(not(feature = "servo"))]
#[test]
fn headless_main_runs_to_completion() {
  // A fresh flag: no signal arrives during the run, so it ends clean.
  assert_eq!(headless_main(None, &AtomicU8::new(0)), ExitCode::SUCCESS);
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

/// `write_u32` appends the decimal digits of any non-negative value. The
/// digit loop is pinned beyond what the PPM headers reach: multi-digit
/// values and the ten-digit `u32::MAX` that fills the buffer exactly
/// (single digits and zero ride `ppm_encoder_writes_p6_rgb` and
/// `ppm_encoder_handles_zero_size`).
#[cfg(feature = "servo")]
#[test]
fn write_u32_appends_decimal_digits() {
  let mut out = Vec::new();
  write_u32(&mut out, 42);
  assert_eq!(&out[..], b"42");

  out.clear();
  write_u32(&mut out, u32::MAX);
  assert_eq!(&out[..], b"4294967295");
}

/// `keep_frame` folds an announced frame into the session's holder: a
/// shared-memory name that resolves to a store entry is held by refcount;
/// a GPU descriptor or a name the store does not hold leaves the slot at
/// "no frame yet".
#[cfg(feature = "servo")]
#[test]
fn keep_frame_holds_resolved_store_entries_only() {
  let mut slot = None;

  // A GPU descriptor is not this session's concern (zero-copy handoff is a
  // later milestone), and an unresolvable name must not fabricate a frame.
  keep_frame(
    &mut slot,
    browser_protocol::FrameHandle::GpuTexture {
      platform_handle: 1,
      stride: 4,
      format: 1,
    },
  );
  assert!(slot.is_none());
  keep_frame(
    &mut slot,
    browser_protocol::FrameHandle::SharedMemory {
      name: "keep-frame-absent".into(),
      size: 4,
    },
  );
  assert!(slot.is_none());

  // A resolvable name is held; the pixels are the store's, by refcount.
  assert!(browser_frames::put("keep-frame-view", 1, 1, vec![7, 8, 9, 255]));
  keep_frame(
    &mut slot,
    browser_protocol::FrameHandle::SharedMemory {
      name: "keep-frame-view".into(),
      size: 4,
    },
  );
  let held = slot.expect("the resolved frame is held");
  assert_eq!((held.width, held.height), (1, 1));
  assert_eq!(held.pixels.as_ref(), &[7, 8, 9, 255]);

  // Leave the shared store clean for tests running alongside.
  assert!(browser_frames::remove("keep-frame-view"));
}

/// The run must fail before any engine starts when the URL is refused;
/// this pins both refusal shapes (unparseable and wrong-scheme).
#[cfg(feature = "servo")]
#[test]
fn servo_url_main_refuses_non_http_urls() {
  // A fresh signal flag: the refusal paths decide the status on their own.
  assert_eq!(
    servo_url_main("not a url", None, None, &AtomicU8::new(0)),
    ExitCode::FAILURE
  );
  assert_eq!(
    servo_url_main("file:///etc/hostname", None, None, &AtomicU8::new(0)),
    ExitCode::FAILURE
  );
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
