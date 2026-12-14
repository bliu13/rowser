//! Minimal shell: wires browser-core state to the engine adapter.
//!
//! Pure presentation + input forwarding. It never holds secrets or policy;
//! permission decisions are brokered through browser-core. A full Iced frontend
//! replaces this crate without touching core or engine.

use browser_config::{FeatureConfig, FeatureRow};
use browser_core::BrowserState;
use browser_engine_servo::{SpawnMode, spawn, spawn_mode_for};
use browser_protocol::{Bounds, Command};
use std::sync::mpsc;

/// Default initial view size for a newly opened tab, before the shell window
/// manager measures the real surface. A 16:9 720p size is the same default
/// most browsers open new windows at.
const DEFAULT_VIEW_WIDTH: u32 = 1280;
const DEFAULT_VIEW_HEIGHT: u32 = 720;

#[derive(Debug)]
pub struct Shell {
  state: BrowserState,
  to_engine: mpsc::Sender<Command>,
  from_engine: mpsc::Receiver<browser_protocol::Event>,
}

impl Shell {
  pub fn new() -> Self {
    Self::with_config(FeatureConfig::with_defaults())
  }

  /// Build a shell honouring an explicit feature configuration.
  pub fn with_config(config: FeatureConfig) -> Self {
    let mut state = BrowserState::default();
    *state.config_mut() = config;
    // Topology is chosen from config, not hardcoded, so the settings UI
    // can switch modes on next launch.
    let (to_engine, from_engine) = spawn(spawn_mode_for(state.config()));
    Self {
      state,
      to_engine,
      from_engine,
    }
  }

  /// Construct a shell over channels the caller controls.
  ///
  /// Production code uses [`Shell::new`]. This exists so tests can inject
  /// events a stub engine would never produce — including hostile ones — and
  /// assert on how the broker reacts.
  #[doc(hidden)]
  pub fn with_channels(
    state: BrowserState,
    to_engine: mpsc::Sender<Command>,
    from_engine: mpsc::Receiver<browser_protocol::Event>,
  ) -> Self {
    Self {
      state,
      to_engine,
      from_engine,
    }
  }

  /// Settings-UI data: every declared feature with its effective value.
  pub fn feature_rows(&self) -> Vec<FeatureRow> {
    self.state.config().rows()
  }

  /// Apply a user toggle. Returns `false` for an undeclared key.
  ///
  /// Topology changes (`process.model.split`) take effect on next launch,
  /// since the worker is already running; the caller should surface that.
  pub fn set_feature(&mut self, key: &str, enabled: bool) -> bool {
    self.state.config_mut().set(key, enabled)
  }

  /// The topology this session actually started with.
  pub fn spawn_mode(&self) -> SpawnMode {
    // Recomputed from config for display; the live worker keeps its mode.
    spawn_mode_for(self.state.config())
  }

  /// Handle a driver request arriving over the automation seam (ADR-0006).
  ///
  /// Fail-closed: when `automation.enabled` is off every request is refused,
  /// even one naming a valid tab — the driver is not allowed to drive at all.
  /// When on, the request passes the same hostile-input validation the event
  /// path uses, then is dispatched to the engine over the same channel.
  ///
  /// Returns `true` if the request was accepted (and forwarded), `false` if
  /// it was refused by the feature gate or validation.
  pub fn handle_request(&mut self, request: browser_protocol::Request) -> bool {
    if !browser_sandbox::automation_enabled(self.state.config()) {
      // A refused driver is a security-relevant event, logged sparsely
      // and never with the payload.
      log::warn!("dropped driver request: automation disabled");
      return false;
    }
    let known = |id: browser_protocol::ViewId| self.state.has_tab(id);
    if !browser_sandbox::validate_request(&request, known) {
      return false;
    }
    // The engine adapter currently acts on commands only; the request
    // family exists for responses/state reads (frame capture), whose
    // transport lands with the Servo adapter.
    match request {
      browser_protocol::Request::CaptureFrame { id } => {
        log::debug!("driver requested frame capture for view {id}");
        true
      }
    }
  }

  pub fn open_tab(&mut self, url: &str) -> browser_protocol::ViewId {
    let id = self.state.new_tab(url.to_string());
    let _ = self.to_engine.send(Command::CreateView {
      id,
      bounds: Bounds {
        x: 0,
        y: 0,
        width: DEFAULT_VIEW_WIDTH,
        height: DEFAULT_VIEW_HEIGHT,
      },
      url: url.to_string(),
    });
    id
  }

  /// Drain events ready this tick; a real shell composites on vsync instead.
  pub fn pump_events(&mut self) {
    while let Ok(ev) = self.from_engine.try_recv() {
      let known = |id: browser_protocol::ViewId| self.state.has_tab(id);
      if !browser_sandbox::validate_event_configured(&ev, self.state.config(), known) {
        continue; // hostile or malformed input dropped
      }
      match ev {
        browser_protocol::Event::UrlChanged { id, url } => {
          if let Some(tab) = self.state.tab_mut(id) {
            tab.url = url;
          }
        }
        browser_protocol::Event::TitleChanged { id, title } => {
          if let Some(tab) = self.state.tab_mut(id) {
            tab.title = title;
          }
        }
        _ => {}
      }
    }
  }
}

impl Default for Shell {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;
  use browser_core::BrowserState;

  #[test]
  fn vertical_slice_opens_tab_and_receives_url() {
    let mut shell = Shell::new();
    let id = shell.open_tab("https://example.com");
    // The stub engine replies asynchronously from a worker thread; pump
    // until the expected state arrives rather than relying on a single tick.
    for _ in 0..100 {
      shell.pump_events();
      if shell.state.tab(id).is_some_and(|t| t.url == "https://example.com") {
        break;
      }
      std::thread::yield_now();
    }
    assert_eq!(shell.state.tab(id).map(|t| t.url.as_str()), Some("https://example.com"));
  }

  /// Events referencing a tab the broker never created must not reach state.
  #[test]
  fn unknown_tab_events_are_dropped() {
    let mut shell = Shell::new();
    shell.open_tab("https://example.com");
    // Nothing pushes a forged event into the channel in this stub, so
    // validate the gate directly: an id outside the broker's set is rejected.
    let forged = browser_protocol::Event::UrlChanged {
      id: 9_999,
      url: "https://evil.example".into(),
    };
    assert!(!browser_sandbox::validate_event_configured(
      &forged,
      shell.state.config(),
      |id| shell.state.has_tab(id)
    ));
    shell.pump_events();
    assert!(shell.state.tab(0).is_some());
  }

  /// The settings UI and the enforcement path must read the same table.
  #[test]
  fn feature_rows_reflect_user_toggles() {
    let mut shell = Shell::new();
    let before = shell
      .feature_rows()
      .into_iter()
      .find(|r| r.key == "network.http3")
      .expect("row");
    assert!(before.enabled && before.is_default);

    assert!(shell.set_feature("network.http3", false));
    let after = shell
      .feature_rows()
      .into_iter()
      .find(|r| r.key == "network.http3")
      .expect("row");
    assert!(!after.enabled);
    assert!(!after.is_default);
  }

  #[test]
  fn undeclared_feature_cannot_be_toggled() {
    let mut shell = Shell::new();
    assert!(!shell.set_feature("not.a.real.feature", true));
  }

  #[test]
  fn default_topology_is_split() {
    let shell = Shell::new();
    assert_eq!(shell.spawn_mode(), SpawnMode::Split);
  }

  /// A non-default config must be honoured at construction, not just stored.
  #[test]
  fn config_supplied_at_construction_selects_topology() {
    let mut config = FeatureConfig::with_defaults();
    config.set("process.model.split", false);
    let shell = Shell::with_config(config);
    assert_eq!(shell.spawn_mode(), SpawnMode::InProcess);
  }

  fn shell_with_events(events: Vec<browser_protocol::Event>) -> (Shell, mpsc::Receiver<Command>) {
    // `events_tx` feeds the shell; `shell_tx` is what the shell sends to
    // the engine.
    let (events_tx, events_rx) = mpsc::channel();
    let (shell_tx, command_rx) = mpsc::channel();
    for ev in events {
      events_tx.send(ev).expect("inject event");
    }
    let mut state = BrowserState::default();
    state.new_tab("https://known.example".into());
    let shell = Shell::with_channels(state, shell_tx, events_rx);
    (shell, command_rx)
  }

  /// Valid events for a known tab update state.
  #[test]
  fn valid_events_update_known_tabs() {
    let id = 0;
    let (mut shell, from_shell) = shell_with_events(vec![
      browser_protocol::Event::UrlChanged {
        id,
        url: "https://moved.example".into(),
      },
      browser_protocol::Event::TitleChanged {
        id,
        title: "Moved".into(),
      },
    ]);
    shell.pump_events();
    let tab = shell.state.tab(id).expect("tab");
    assert_eq!(tab.url, "https://moved.example");
    assert_eq!(tab.title, "Moved");
    assert!(from_shell.try_recv().is_err());
  }

  /// Hostile events are dropped without touching state or crashing.
  #[test]
  fn hostile_events_are_dropped() {
    let (mut shell, _from_shell) = shell_with_events(vec![
      // Unknown tab.
      browser_protocol::Event::UrlChanged {
        id: 9_999,
        url: "https://evil.example".into(),
      },
      // Oversized payload for a known tab, under strict validation.
      browser_protocol::Event::ImeUpdate {
        id: 0,
        text: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
      },
    ]);
    shell.pump_events();
    let tab = shell.state.tab(0).expect("tab");
    assert_eq!(tab.url, "https://known.example", "hostile event applied");
  }

  /// Disabling strict validation lets oversized payloads through, which is
  /// the documented (if inadvisable) behaviour of that toggle.
  #[test]
  fn relaxed_validation_allows_oversized_payloads() {
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::UrlChanged {
      id: 0,
      url: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
    }]);
    shell.set_feature("sandbox.strict_validation", false);
    shell.pump_events();
    assert_eq!(
      shell.state.tab(0).expect("tab").url.len(),
      (browser_sandbox::LIMITS.max_string + 1) as usize
    );
  }

  /// With `automation.enabled` off (the default), driver requests are
  /// refused even for a valid tab: the gate is feature-level, not request-level.
  #[test]
  fn driver_requests_are_refused_when_automation_is_off() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(!shell.handle_request(browser_protocol::Request::CaptureFrame { id: 0 }));
  }

  /// With the toggle on, a valid request passes validation and is accepted.
  #[test]
  fn driver_requests_are_accepted_when_automation_is_on() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
    assert!(shell.handle_request(browser_protocol::Request::CaptureFrame { id: 0 }));
  }

  /// Even with automation on, an unknown tab is rejected — the driver cannot
  /// capture a view the broker never created.
  #[test]
  fn driver_requests_for_unknown_views_are_rejected_when_enabled() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
    assert!(!shell.handle_request(browser_protocol::Request::CaptureFrame { id: 9_999 }));
  }

  /// Events carrying no payload must pass through without altering state.
  #[test]
  fn unhandled_event_variants_are_ignored() {
    let (mut shell, _from_shell) = shell_with_events(vec![
      browser_protocol::Event::LoadState {
        id: 0,
        state: browser_protocol::LoadState::Progress(0.5),
      },
      browser_protocol::Event::Crashed { id: 0 },
    ]);
    shell.pump_events();
    assert_eq!(shell.state.tab(0).expect("tab").url, "https://known.example");
  }

  #[test]
  fn open_tab_forwards_a_create_view_command() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    let id = shell.open_tab("https://target.example");
    match from_shell.recv().expect("command") {
      Command::CreateView {
        id: cmd_id,
        url,
        bounds,
      } => {
        assert_eq!(cmd_id, id);
        assert_eq!(url, "https://target.example");
        assert!(bounds.is_valid());
        assert_eq!((bounds.width, bounds.height), (DEFAULT_VIEW_WIDTH, DEFAULT_VIEW_HEIGHT));
        assert_eq!(
          shell.state.tab(id).map(|t| t.url.as_str()),
          Some("https://target.example")
        );
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  #[test]
  fn default_matches_new() {
    let a = Shell::default();
    let b = Shell::new();
    assert_eq!(a.spawn_mode(), b.spawn_mode());
    assert_eq!(a.feature_rows().len(), b.feature_rows().len());
  }
}
