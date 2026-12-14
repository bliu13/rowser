//! Minimal shell: wires browser-core state to the engine adapter.
//!
//! Pure presentation + input forwarding. It never holds secrets or policy;
//! permission decisions are brokered through browser-core. The iced frontend
//! (`ui`) renders on top of this crate without touching core or engine.

pub mod theme;
pub mod ui;

use browser_config::{FeatureConfig, FeatureRow};
use browser_core::BrowserState;
use browser_engine_servo::{SpawnMode, spawn, spawn_mode_for};
use browser_protocol::{Command, DEFAULT_BOUNDS};
use crossbeam_channel::{Receiver, Sender};

#[derive(Debug)]
pub struct Shell {
  state: BrowserState,
  to_engine: Sender<Command>,
  from_engine: Receiver<browser_protocol::Event>,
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
    to_engine: Sender<Command>,
    from_engine: Receiver<browser_protocol::Event>,
  ) -> Self {
    Self {
      state,
      to_engine,
      from_engine,
    }
  }

  /// Read-only tab lookup, for shells that render tab state.
  pub fn tab(&self, id: browser_protocol::ViewId) -> Option<&browser_core::Tab> {
    self.state.tab(id)
  }

  /// (id, url) pairs for every open tab, ordered by id (creation order).
  pub fn tab_urls(&self) -> Vec<(browser_protocol::ViewId, String)> {
    let mut tabs: Vec<_> = self
      .state
      .tab_ids()
      .copied()
      .filter_map(|id| self.state.tab(id).map(|tab| (id, tab.url.clone())))
      .collect();
    tabs.sort_by_key(|(id, _)| *id);
    tabs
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

  /// Open a tab for `url`. The URL is untrusted input (driver request, UI
  /// text field): it is validated fail-closed and a non-navigable URL opens
  /// nothing, so `about:config`/`file:`/`data:` can never reach the engine
  /// by accident. Returns `None` when the URL was refused.
  pub fn open_tab(&mut self, url: &str) -> Option<browser_protocol::ViewId> {
    if !browser_sandbox::validate_navigable_url(url) {
      log::warn!("refused to open a tab for a non-navigable URL");
      return None;
    }
    let id = self.state.new_tab(url.to_string());
    let _ = self.to_engine.send(Command::CreateView {
      id,
      bounds: DEFAULT_BOUNDS,
      url: url.to_string(),
    });
    Some(id)
  }

  /// Navigate an existing tab in place, as a history entry of that tab's
  /// session (the engine records it; the broker tracks no history itself).
  /// The tab's URL is updated by the engine's `UrlChanged` event, not here.
  /// Returns `false` for an unknown tab or a non-navigable URL (nothing
  /// sent) — same fail-closed validation as [`Shell::open_tab`].
  pub fn navigate(&mut self, id: browser_protocol::ViewId, url: &str) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    if !browser_sandbox::validate_navigable_url(url) {
      log::warn!("refused to navigate tab {id} to a non-navigable URL");
      return false;
    }
    let _ = self.to_engine.send(Command::Navigate {
      id,
      url: url.to_string(),
    });
    true
  }

  /// Step one entry back/forward in the selected tab's engine history.
  /// The broker keeps no history of its own — content owns the session —
  /// so these are pure commands and the engine decides whether a step
  /// exists; the resulting `UrlChanged` event updates the address bar like
  /// any other navigation. Returns `false` for an unknown tab (nothing
  /// sent).
  pub fn go_back(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    let _ = self.to_engine.send(Command::GoBack { id });
    true
  }

  pub fn go_forward(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    let _ = self.to_engine.send(Command::GoForward { id });
    true
  }

  /// Close a tab and notify the engine so it can tear down the view.
  pub fn close_tab(&mut self, id: browser_protocol::ViewId) {
    self.state.close_tab(id);
    let _ = self.to_engine.send(Command::CloseView { id });
  }

  /// Drain events ready this tick; a real shell composites on vsync instead.
  pub fn pump_events(&mut self) {
    // Crossbeam's `try_recv` is std-shaped: `Ok(ev)` when ready, `Err(_)`
    // when empty or disconnected (the pump stops either way).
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
        browser_protocol::Event::PermissionRequested { id, permission } => {
          // Validation already ensured the view is known. Content can only
          // *request* (ADR-0006); the user decides. An unbrokered session
          // records the grant directly — notify content over the same seam
          // so it observes the grant without a prompt.
          if self.state.request_permission(id, permission)
            && !self
              .state
              .config()
              .is_enabled(browser_config::keys::BROKERED_PERMISSIONS)
          {
            let _ = self.to_engine.send(Command::GrantPermission { id, permission });
          }
        }
        _ => {}
      }
    }
  }

  /// Permissions requested for a tab but not yet decided, in arrival
  /// order. The UI renders the user prompt from this.
  pub fn pending_permissions(&self, id: browser_protocol::ViewId) -> Vec<browser_protocol::Permission> {
    self.state.pending_permissions(id).copied().collect()
  }

  /// Whether a tab holds a permission grant (the broker's record, not a
  /// pending request).
  pub fn has_permission(&self, id: browser_protocol::ViewId, permission: &browser_protocol::Permission) -> bool {
    self.state.has_permission(id, permission)
  }

  /// The user decided a pending permission request: record the outcome in
  /// the broker and notify content over the same seam — a grant as
  /// `GrantPermission`, a denial as `RevokePermission` so content can
  /// observe the outcome (the capability was never held). Returns `false`
  /// for a stale decision (nothing pending), which changes nothing.
  pub fn decide_permission(
    &mut self,
    id: browser_protocol::ViewId,
    permission: browser_protocol::Permission,
    allow: bool,
  ) -> bool {
    if !self.state.resolve_permission(id, permission, allow) {
      return false;
    }
    let command = if allow {
      Command::GrantPermission { id, permission }
    } else {
      Command::RevokePermission { id, permission }
    };
    let _ = self.to_engine.send(command);
    true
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
    let id = shell.open_tab("https://example.com").expect("navigable URL opens");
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
    shell.open_tab("https://example.com").expect("navigable URL opens");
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

  fn shell_with_events(events: Vec<browser_protocol::Event>) -> (Shell, Receiver<Command>) {
    // `events_tx` feeds the shell; `shell_tx` is what the shell sends to
    // the engine.
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, command_rx) = crossbeam_channel::unbounded();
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
    let id = shell.open_tab("https://target.example").expect("navigable URL opens");
    match from_shell.recv().expect("command") {
      Command::CreateView {
        id: cmd_id,
        url,
        bounds,
      } => {
        assert_eq!(cmd_id, id);
        assert_eq!(url, "https://target.example");
        assert!(bounds.is_valid());
        assert_eq!(
          (bounds.width, bounds.height),
          (
            browser_protocol::DEFAULT_VIEW_WIDTH,
            browser_protocol::DEFAULT_VIEW_HEIGHT
          )
        );
        assert_eq!(
          shell.state.tab(id).map(|t| t.url.as_str()),
          Some("https://target.example")
        );
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// Navigating an open tab sends a `Navigate` for that tab and leaves the
  /// tab count unchanged — navigation is in place, not a new tab.
  #[test]
  fn navigate_forwards_navigate_command_for_known_tab() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    assert!(shell.navigate(0, "https://target.example"));
    match from_shell.recv().expect("command") {
      Command::Navigate { id, url } => {
        assert_eq!(id, 0);
        assert_eq!(url, "https://target.example");
      }
      other => panic!("unexpected command: {other:?}"),
    }
    assert_eq!(shell.tab_urls().len(), 1);
  }

  /// Navigation to an unknown tab is refused, not forwarded.
  #[test]
  fn navigate_to_unknown_tab_is_refused() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(!shell.navigate(9_999, "https://evil.example"));
  }

  /// A refused (non-navigable) URL opens nothing: no tab, no id, and no
  /// `CreateView` on the wire — the engine never learns of the attempt.
  /// The address bar and any automation request are both untrusted inputs
  /// here, so both entry points must fail closed.
  #[test]
  fn non_navigable_urls_open_nothing_and_send_no_command() {
    for url in [
      "file:///etc/passwd",
      "data:text/html,<script>alert(1)</script>",
      "javascript:alert(1)",
      "about:config",
      "chrome://settings",
      "not a url",
      "",
    ] {
      let (mut shell, from_shell) = shell_with_events(vec![]);
      assert!(
        shell.open_tab(url).is_none(),
        "refused to open: {url:?} must not open a tab"
      );
      // The seeded tab is the only one: the refused URL added nothing.
      assert_eq!(
        shell.tab_urls(),
        vec![(0, "https://known.example".to_string())],
        "no tab added for {url:?}"
      );
      // The refused URL must never reach the engine channel.
      assert!(from_shell.try_recv().is_err(), "no command for {url:?}");
    }
  }

  /// Navigation to a refused URL is likewise fail-closed: no `Navigate`
  /// command on the wire, the tab untouched, and the broker's tab set
  /// unchanged.
  #[test]
  fn non_navigable_urls_navigate_nothing_and_send_no_command() {
    for url in [
      "file:///etc/passwd",
      "data:text/html,<script>alert(1)</script>",
      "javascript:alert(1)",
      "about:config",
      "",
    ] {
      let (mut shell, from_shell) = shell_with_events(vec![]);
      assert!(
        !shell.navigate(0, url),
        "refused to navigate: {url:?} must not navigate"
      );
      // The tab still holds its original URL; nothing was sent.
      assert_eq!(
        shell.tab(0).map(|t| t.url.as_str()),
        Some("https://known.example"),
        "tab {url:?} must be untouched"
      );
      assert!(from_shell.try_recv().is_err(), "no command for {url:?}");
    }
  }

  /// Back/Forward are pure history steps: one command each, for the
  /// selected tab, and unknown tabs are refused without sending.
  #[test]
  fn history_steps_forward_step_commands() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    assert!(shell.go_back(0));
    match from_shell.recv().expect("back command") {
      Command::GoBack { id } => assert_eq!(id, 0),
      other => panic!("unexpected command: {other:?}"),
    }
    assert!(shell.go_forward(0));
    match from_shell.recv().expect("forward command") {
      Command::GoForward { id } => assert_eq!(id, 0),
      other => panic!("unexpected command: {other:?}"),
    }
    assert!(!shell.go_back(9_999));
    assert!(!shell.go_forward(9_999));
  }

  /// Closing a tab forgets it in the broker and tells the engine to tear
  /// the view down over the same channel.
  #[test]
  fn close_tab_forwards_close_view_command() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    let id = shell.open_tab("https://target.example").expect("navigable URL opens");
    shell.close_tab(id);
    assert!(shell.state.tab(id).is_none());
    // First the CreateView from open_tab, then the CloseView from close_tab.
    let _create = from_shell.recv().expect("create command");
    match from_shell.recv().expect("close command") {
      Command::CloseView { id: closed } => assert_eq!(closed, id),
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// The tab-id set is checked at pump time, so a tab closed before the
  /// pump drops events that were already in flight for it.
  #[test]
  fn events_for_tabs_closed_before_pump_are_dropped() {
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::UrlChanged {
      id: 0,
      url: "https://moved.example".into(),
    }]);
    shell.close_tab(0);
    shell.pump_events();
    assert!(shell.state.tab(0).is_none());
  }

  #[test]
  fn default_matches_new() {
    let a = Shell::default();
    let b = Shell::new();
    assert_eq!(a.spawn_mode(), b.spawn_mode());
    assert_eq!(a.feature_rows().len(), b.feature_rows().len());
  }

  /// A permission request from content waits for the user; deciding
  /// "allow" records the grant and notifies content over the same seam
  /// (ADR-0006: the user decides, the driver/content never self-grants).
  #[test]
  fn permission_decision_is_recorded_and_notified() {
    let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Camera,
    }]);
    shell.pump_events();
    assert_eq!(shell.pending_permissions(0), vec![browser_protocol::Permission::Camera]);
    assert!(!shell.has_permission(0, &browser_protocol::Permission::Camera));

    assert!(shell.decide_permission(0, browser_protocol::Permission::Camera, true));
    assert!(shell.pending_permissions(0).is_empty());
    assert!(shell.has_permission(0, &browser_protocol::Permission::Camera));
    match from_shell.recv().expect("grant command") {
      Command::GrantPermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Camera);
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// A denial is notified as `RevokePermission` so content can observe the
  /// outcome; nothing is recorded as granted.
  #[test]
  fn permission_denial_notifies_without_granting() {
    let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Microphone,
    }]);
    shell.pump_events();
    assert!(shell.decide_permission(0, browser_protocol::Permission::Microphone, false));
    assert!(shell.pending_permissions(0).is_empty());
    assert!(!shell.has_permission(0, &browser_protocol::Permission::Microphone));
    match from_shell.recv().expect("revoke command") {
      Command::RevokePermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Microphone);
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// A decision for something not pending is stale: it changes nothing and
  /// sends nothing over the wire.
  #[test]
  fn stale_permission_decisions_are_refused() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    assert!(!shell.decide_permission(0, browser_protocol::Permission::Camera, true));
    assert!(!shell.decide_permission(0, browser_protocol::Permission::Camera, false));
    assert!(from_shell.try_recv().is_err());
  }

  /// With brokering off (the declared downgrade), a request is granted
  /// directly at pump time and notified without a prompt.
  #[test]
  fn unbrokered_permission_requests_grant_and_notify_immediately() {
    let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Geolocation,
    }]);
    shell.set_feature(browser_config::keys::BROKERED_PERMISSIONS, false);
    shell.pump_events();
    assert!(shell.has_permission(0, &browser_protocol::Permission::Geolocation));
    assert!(shell.pending_permissions(0).is_empty());
    match from_shell.recv().expect("grant command") {
      Command::GrantPermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Geolocation);
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }
}
