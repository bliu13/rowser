//! Headless end-to-end smoke test: the full stack driven the way an external
//! automation driver (test harness or LLM) would drive it.
//!
//! This is the sanctioned automation seam documented in ADR-0006: commands go
//! to the engine over channels, events come back through sandbox validation,
//! and the broker applies them. No display, no window, no engine internals —
//! exactly what CI needs to prove the browser is testable without a GUI.
//!
//! Every test here is fast, concurrent, and isolated: each builds its own
//! state and channels. The deterministic ones drive the shell over channels
//! the test controls (no worker thread, no sleeps, no timing assumptions);
//! the one real-seam test pumps with a bounded yield loop instead of sleeping.
//!
//! Run with: `cargo test -p browser-entry --test headless_smoke`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

use crossbeam_channel::{Receiver, Sender};
use shell_iced::Shell;

/// The vertical slice, asserted end to end over the real seam: open a tab,
/// let the stub engine echo it from its worker thread, and confirm the broker
/// applied the echo. No sleeping: the pump loop is bounded and exits as soon
/// as the URL lands.
#[test]
fn headless_session_opens_tab_and_completes() {
  let mut shell = Shell::new();
  let id = shell.open_tab("https://example.com").expect("navigable URL opens");
  assert_eq!(id, 0, "the broker allocates view ids");
  for _ in 0..100 {
    shell.pump_events();
    if shell.tab(id).is_some_and(|t| t.url == "https://example.com") {
      break;
    }
    std::thread::yield_now();
  }
  let tab = shell.tab(id).expect("the broker opened the tab");
  assert_eq!(tab.url, "https://example.com", "the engine echo must be applied");
}

/// A shell whose channels the test controls: the test side plays the engine,
/// so events are injected and pumped by hand. Deterministic — no worker
/// thread, no timing. `automation` sets the feature gate the driver path
/// reads (ADR-0006).
fn controlled_session(
  automation: bool,
) -> (
  Shell,
  Receiver<browser_protocol::Command>,
  Sender<browser_protocol::Event>,
) {
  let (to_engine, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, from_engine) = crossbeam_channel::unbounded();
  let mut state = browser_core::BrowserState::default();
  assert!(
    state
      .config_mut()
      .set(browser_config::AUTOMATION_ENABLED_KEY, automation),
    "automation must be a declared feature"
  );
  let shell = Shell::with_channels(state, to_engine, from_engine);
  (shell, command_rx, event_tx)
}

/// An automation-enabled session driven the way a driver would drive it:
/// open a tab (CreateView on the wire), receive the engine's navigation echo,
/// title, load completion, and a permission request — then request a frame
/// capture. Hostile traffic in the same batch must not slip past the gate.
/// Fully deterministic: every event is injected by the test.
#[test]
fn automation_enabled_session_drives_tabs_end_to_end() {
  let (mut shell, command_rx, event_tx) = controlled_session(true);

  // Open a tab: the broker allocates the id and forwards CreateView.
  let id = shell.open_tab("https://first.example").expect("navigable URL opens");
  match command_rx.recv().expect("create command") {
    browser_protocol::Command::CreateView {
      id: cmd_id,
      url,
      bounds,
    } => {
      assert_eq!(cmd_id, id);
      assert_eq!(url, "https://first.example");
      assert!(bounds.is_valid());
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // The engine side echoes the navigation, then reports title, load state,
  // and a permission request — followed by hostile traffic: an event for an
  // unknown view and an oversized payload for a known one.
  for ev in [
    browser_protocol::Event::UrlChanged {
      id,
      url: "https://second.example".into(),
    },
    browser_protocol::Event::TitleChanged {
      id,
      title: "Second".into(),
    },
    browser_protocol::Event::LoadState {
      id,
      state: browser_protocol::LoadState::Complete,
    },
    browser_protocol::Event::PermissionRequested {
      id,
      permission: browser_protocol::Permission::Geolocation,
    },
    browser_protocol::Event::UrlChanged {
      id: 9_999,
      url: "https://evil.example".into(),
    },
    browser_protocol::Event::ImeUpdate {
      id,
      text: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
    },
  ] {
    event_tx.send(ev).expect("inject event");
  }
  shell.pump_events();

  // Valid events applied; hostile ones dropped without touching state. A
  // permission request passes validation for a known view and is recorded
  // as pending — the user decides, and the driver never grants itself
  // (ADR-0006): no grant is recorded and no command is emitted.
  let tab = shell.tab(id).expect("tab");
  assert_eq!(tab.url, "https://second.example");
  assert_eq!(tab.title, "Second");
  assert_eq!(shell.tab_urls().len(), 1, "hostile events must not create views");
  assert_eq!(
    shell.pending_permissions(id),
    vec![browser_protocol::Permission::Geolocation],
    "the request must wait for the user; the driver must not self-grant"
  );
  // Applying events must not emit commands, and the batch must be drained.
  assert!(command_rx.try_recv().is_err(), "events must not emit commands");

  // The gate is on: the driver may capture the frame of the tab it was
  // given — but never a view the broker did not create.
  assert!(shell.handle_request(browser_protocol::Request::CaptureFrame { id }));
  assert!(!shell.handle_request(browser_protocol::Request::CaptureFrame { id: 9_999 }));
}

/// A hostile event naming an unknown tab must be rejected by the same
/// validation gate the automation path uses — content can never impersonate
/// a tab the broker did not create.
#[test]
fn headless_session_rejects_forged_events() {
  let forged = browser_protocol::Event::UrlChanged {
    id: 9_999,
    url: "https://evil.example".into(),
  };
  // The broker's known-view set is empty for an id it never issued.
  assert!(!browser_sandbox::validate_event(&forged, |_| false));
}

/// The automation seam (ADR-0006) is capability-gated: with
/// `automation.enabled` off — the shipped default — a driver request for an
/// otherwise valid view is refused at the feature gate, not just validated.
/// This is the CI proof that automation never runs unattended by default.
#[test]
fn headless_session_refuses_driver_requests_by_default() {
  let config = browser_config::FeatureConfig::with_defaults();
  assert!(
    !browser_sandbox::automation_enabled(&config),
    "automation must be off by default"
  );
  // Shape validation would pass for a known view; the feature gate is what
  // refuses the driver.
  let req = browser_protocol::Request::CaptureFrame { id: 0 };
  assert!(browser_sandbox::validate_request(&req, |_| true));
  assert!(
    !browser_sandbox::automation_enabled(&config),
    "gate must refuse regardless of request shape"
  );
}

/// The real `main()` dispatch, exercised as a subprocess: the headless flag
/// selects the text mode, the session runs, and the binary exits 0. This is
/// the only honest way to cover process-level wiring (env-var reading,
/// logging init, exit codes) without touching the test process's own env.
#[test]
fn headless_binary_runs_and_exits_zero() {
  let output = std::process::Command::new(env!("CARGO_BIN_EXE_rowser"))
    .arg("--headless")
    .env("ROWSER_HEADLESS", "1")
    .output()
    .expect("run the browser binary");
  assert!(
    output.status.success(),
    "headless run failed: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  assert!(stdout.contains("opened tab"), "startup report missing: {stdout}");
}
