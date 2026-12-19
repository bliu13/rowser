//! Console shell: the same broker wiring as `shell-iced`, driven by a
//! line-oriented REPL instead of a window toolkit.
//!
//! This is the architecture's portability guard made real: a second shell
//! hosted against `browser-core` + `browser-protocol` with no engine or core
//! rewrites. If broker logic ever drifts into the UI, the two shells diverge
//! and the duplication stops being cheap — so the thin wiring (validate ->
//! apply -> command) is deliberately repeated here rather than shared behind
//! a "shell base" crate: a shared base would hide exactly the drift this
//! pair exists to detect.
//!
//! Scope: no frame rendering (a console has no viewport — `FrameReady`
//! events are validated and dropped), no driver-request hosting (no
//! webdriver port, so `automation.enabled` stays at its declared default),
//! and no logging backend (library crates stay facade-only; the REPL
//! reports through stdout, and `log` calls here are quiet no-ops).

pub mod repl;

use browser_config::{FeatureConfig, FeatureRow};
use browser_core::BrowserState;
use browser_engine_servo::{SpawnMode, spawn, spawn_mode_for};
use browser_protocol::{Command, DEFAULT_BOUNDS};
use crossbeam_channel::{Receiver, Sender, TryRecvError};

/// The console counterpart of the iced shell's `Shell`: broker state plus
/// the engine seam, without the frame store, capture descriptors, or driver
/// request handling a windowed shell needs.
#[derive(Debug)]
pub struct ConsoleShell {
  state: BrowserState,
  to_engine: Sender<Command>,
  from_engine: Receiver<browser_protocol::Event>,
  /// Whether the engine event channel has been seen disconnected. The pump
  /// runs once per command; without this latch a dead engine would be
  /// reported on every prompt instead of once.
  engine_disconnected: bool,
}

impl ConsoleShell {
  /// Start a session with the shipped feature defaults and the topology they
  /// select. No webdriver port: this shell hosts no driver server, so
  /// `automation.enabled` stays at its declared default.
  pub fn new() -> Self {
    Self::with_config(FeatureConfig::with_defaults())
  }

  /// Build a shell honouring an explicit feature configuration.
  pub fn with_config(config: FeatureConfig) -> Self {
    let mut state = BrowserState::default();
    *state.config_mut() = config;
    // Topology and confinement are both chosen from config, not hardcoded,
    // so `set` can switch them on next launch (the worker already running
    // keeps its mode). Confinement also needs this OS+ISA pair to have a
    // containment primitive; the shell decides because the engine crate
    // cannot see the platform layer.
    let confine = browser_sandbox::content_confinement(state.config(), browser_sandbox::engine_sandbox_support());
    let (to_engine, from_engine) = spawn(spawn_mode_for(state.config()), None, confine);
    Self {
      state,
      to_engine,
      from_engine,
      engine_disconnected: false,
    }
  }

  /// Construct a shell over channels the caller controls.
  ///
  /// Production code uses [`ConsoleShell::new`]. This exists so tests can
  /// inject events a stub engine would never produce — including hostile
  /// ones — and assert on how the broker reacts.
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
      engine_disconnected: false,
    }
  }

  /// Read-only tab lookup, for the REPL's listings.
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

  /// Whether the broker knows about this view. The REPL reports precisely
  /// ("no such tab") instead of guessing from a command's silence.
  pub fn has_tab(&self, id: browser_protocol::ViewId) -> bool {
    self.state.has_tab(id)
  }

  /// Open a tab for `url`. The URL is untrusted input (REPL text): it is
  /// validated fail-closed and a non-navigable URL opens nothing, so
  /// `about:config`/`file:`/`data:` can never reach the engine by accident.
  /// Returns `None` when the URL was refused.
  pub fn open_tab(&mut self, url: &str) -> Option<browser_protocol::ViewId> {
    if !browser_sandbox::validate_navigable_url(url) {
      log::warn!("refused to open a tab for a non-navigable URL");
      return None;
    }
    let id = self.state.new_tab(url.to_string());
    self.send_command(Command::CreateView {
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
  /// sent) — same fail-closed validation as [`ConsoleShell::open_tab`].
  pub fn navigate(&mut self, id: browser_protocol::ViewId, url: &str) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    if !browser_sandbox::validate_navigable_url(url) {
      log::warn!("refused to navigate tab {id} to a non-navigable URL");
      return false;
    }
    self.send_command(Command::Navigate {
      id,
      url: url.to_string(),
    });
    true
  }

  /// Step one entry back/forward in the selected tab's engine history.
  /// The broker keeps no history of its own — content owns the session —
  /// so these are pure commands and the engine decides whether a step
  /// exists; the resulting `UrlChanged` event updates the tab like any
  /// other navigation. Returns `false` for an unknown tab (nothing sent).
  pub fn go_back(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.send_command(Command::GoBack { id });
    true
  }

  pub fn go_forward(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.send_command(Command::GoForward { id });
    true
  }

  /// Close a tab and notify the engine so it can tear down the view.
  /// Returns `false` for an unknown tab (nothing sent): a mistyped id in
  /// the REPL must not fabricate a close command. (The iced shell's
  /// `close_tab` returns nothing because its UI only ever closes tabs it
  /// is showing.)
  pub fn close_tab(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.state.close_tab(id);
    self.send_command(Command::CloseView { id });
    true
  }

  /// Drain events ready this pass. The REPL calls it after every command;
  /// unlike the iced shell there is no vsync timer — one prompt, one pump.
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
        browser_protocol::Event::MediaMetadata {
          id,
          title,
          artist,
          album,
        } => {
          if let Some(tab) = self.state.tab_mut(id) {
            let media = tab.media.get_or_insert_with(browser_core::MediaState::default);
            media.title = title;
            media.artist = artist;
            media.album = album;
          }
        }
        browser_protocol::Event::MediaPlaybackState { id, state } => {
          if let Some(tab) = self.state.tab_mut(id) {
            tab.media.get_or_insert_with(browser_core::MediaState::default).playback = state;
          }
        }
        browser_protocol::Event::PermissionRequested { id, permission } => {
          // Validation already ensured the view is known. Content can only
          // *request*; with brokering on (the default) the user decides via
          // `allow`/`deny`. An unbrokered session records the grant directly
          // — notify content over the same seam so it observes the grant
          // without a prompt.
          if self.state.request_permission(id, permission)
            && !self
              .state
              .config()
              .is_enabled(browser_config::keys::BROKERED_PERMISSIONS)
          {
            self.send_command(Command::GrantPermission { id, permission });
          }
        }
        // Everything else is validated (hostile payloads still dropped
        // above) and then ignored: `FrameReady` and friends describe
        // rendering a console cannot display, and the load-state chatter has
        // no UI here. The tab list and URLs are the console's whole view of
        // a page.
        _ => {}
      }
    }
    // `try_recv` above conflates empty with disconnected, and a dead engine
    // must not go unnoticed — especially here, where the logging backend is
    // absent and a log line would be silent anyway. Check once per pump call
    // after the queue has drained; the latch keeps the report from repeating
    // on every prompt.
    if !self.engine_disconnected && matches!(self.from_engine.try_recv(), Err(TryRecvError::Disconnected)) {
      self.engine_disconnected = true;
      log::warn!("the engine event channel disconnected; the browser will stop updating");
    }
  }

  /// Whether the engine event channel has been seen disconnected. The REPL
  /// surfaces this at the prompt so a dead worker is visible instead of as
  /// silently frozen state.
  pub fn engine_gone(&self) -> bool {
    self.engine_disconnected
  }

  /// Permissions requested for a tab but not yet decided, in arrival
  /// order. The REPL renders the user prompt from this.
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
    self.send_command(command);
    true
  }

  /// Settings data: every declared feature with its effective value.
  pub fn feature_rows(&self) -> Vec<FeatureRow> {
    self.state.config().rows()
  }

  /// Apply a user toggle. Returns `false` for an undeclared key.
  ///
  /// Topology and confinement changes (`process.model.split`,
  /// `sandbox.os_policy`) take effect on next launch, since the worker is
  /// already running; the caller should surface that.
  pub fn set_feature(&mut self, key: &str, enabled: bool) -> bool {
    self.state.config_mut().set(key, enabled)
  }

  /// The topology this session actually started with.
  pub fn spawn_mode(&self) -> SpawnMode {
    // Recomputed from config for display; the live worker keeps its mode.
    spawn_mode_for(self.state.config())
  }

  /// Send a command to the engine, reporting delivery failure instead of
  /// dropping it silently. A dead engine (thread gone or panicked) must not
  /// freeze the session without a trace: every send site funnels through
  /// here so the loss is visible. Broker state still updates — the tab
  /// exists whether or not the engine can render it.
  fn send_command(&mut self, command: Command) {
    if let Err(err) = self.to_engine.send(command) {
      log::warn!("the engine is unreachable; dropped a command ({err})");
    }
  }
}

impl Default for ConsoleShell {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;

  /// Injected events + a command sink, mirroring shell-iced's harness: the
  /// console must behave identically over hand-made events. `events_tx` is
  /// returned so a test can keep (or drop) the engine side at will — an
  /// abandoned sender is what trips the disconnect latch, and a test that
  /// does not hold it would latch spuriously after its first pump.
  fn harness(
    state: BrowserState,
    events: Vec<browser_protocol::Event>,
  ) -> (ConsoleShell, Receiver<Command>, Sender<browser_protocol::Event>) {
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (to_engine_tx, command_rx) = crossbeam_channel::unbounded();
    for ev in events {
      events_tx.send(ev).expect("inject event");
    }
    let shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
    (shell, command_rx, events_tx)
  }

  /// One known tab (id 0), the harness's baseline state.
  fn seeded_state() -> BrowserState {
    let mut state = BrowserState::default();
    state.new_tab("https://known.example".into());
    state
  }

  /// The vertical slice on the console side: engine events update the tab
  /// and the REPL-visible state follows.
  #[test]
  fn pump_applies_url_and_title_for_known_tabs() {
    let (mut shell, _commands, _events_tx) = harness(
      seeded_state(),
      vec![
        browser_protocol::Event::UrlChanged {
          id: 0,
          url: "https://moved.example".into(),
        },
        browser_protocol::Event::TitleChanged {
          id: 0,
          title: "Moved".into(),
        },
      ],
    );
    shell.pump_events();
    let tab = shell.tab(0).expect("tab");
    assert_eq!(tab.url, "https://moved.example");
    assert_eq!(tab.title, "Moved");
  }

  /// Opening a tab registers it and forwards `CreateView` with the default
  /// bounds — the same command the windowed shell sends.
  #[test]
  fn open_tab_registers_the_tab_and_forwards_create_view() {
    let (mut shell, commands, _events_tx) = harness(BrowserState::default(), vec![]);
    let id = shell.open_tab("https://target.example").expect("navigable URL opens");
    match commands.recv().expect("command") {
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
      }
      other => panic!("unexpected command: {other:?}"),
    }
    assert_eq!(shell.tab_urls(), vec![(id, "https://target.example".to_string())]);
  }

  /// Hostile events are dropped without touching state or crashing: an id
  /// the broker never gave, and an oversized payload under strict
  /// validation.
  #[test]
  fn hostile_events_are_dropped() {
    let (mut shell, _commands, _events_tx) = harness(
      seeded_state(),
      vec![
        browser_protocol::Event::UrlChanged {
          id: 9_999,
          url: "https://evil.example".into(),
        },
        browser_protocol::Event::ImeUpdate {
          id: 0,
          text: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
        },
      ],
    );
    shell.pump_events();
    let tab = shell.tab(0).expect("tab");
    assert_eq!(tab.url, "https://known.example", "hostile event applied");
  }

  /// Operations on unknown tabs are refused everywhere with no command on
  /// the wire: the REPL must be able to report "no such tab" rather than
  /// guess from silence.
  #[test]
  fn operations_on_unknown_tabs_send_nothing() {
    let (mut shell, commands, _events_tx) = harness(seeded_state(), vec![]);
    assert!(!shell.has_tab(9_999));
    assert!(!shell.navigate(9_999, "https://evil.example"));
    assert!(!shell.go_back(9_999));
    assert!(!shell.go_forward(9_999));
    assert!(!shell.close_tab(9_999));
    assert!(commands.try_recv().is_err());
  }

  /// A refused URL opens nothing and navigates nothing: no tab, no command —
  /// the engine never learns of the attempt (the same fail-closed rule the
  /// windowed shell's address bar follows).
  #[test]
  fn non_navigable_urls_are_refused() {
    for url in [
      "file:///etc/passwd",
      "data:text/html,<script>alert(1)</script>",
      "javascript:alert(1)",
      "about:config",
      "not a url",
      "",
    ] {
      let (mut shell, commands, _events_tx) = harness(seeded_state(), vec![]);
      assert!(shell.open_tab(url).is_none(), "{url:?} must not open a tab");
      assert!(!shell.navigate(0, url), "{url:?} must not navigate");
      assert_eq!(
        shell.tab_urls(),
        vec![(0, "https://known.example".to_string())],
        "no tab added for {url:?}"
      );
      assert!(commands.try_recv().is_err(), "no command for {url:?}");
    }
  }

  /// Brokered permissions (the default): a request waits for the user;
  /// deciding "allow" records the grant and notifies content over the same
  /// seam — content never self-grants.
  #[test]
  fn allowed_permission_is_recorded_and_notified() {
    let (mut shell, commands, _events_tx) = harness(
      seeded_state(),
      vec![browser_protocol::Event::PermissionRequested {
        id: 0,
        permission: browser_protocol::Permission::Camera,
      }],
    );
    shell.pump_events();
    assert_eq!(shell.pending_permissions(0), vec![browser_protocol::Permission::Camera]);
    assert!(!shell.has_permission(0, &browser_protocol::Permission::Camera));

    assert!(shell.decide_permission(0, browser_protocol::Permission::Camera, true));
    assert!(shell.pending_permissions(0).is_empty());
    assert!(shell.has_permission(0, &browser_protocol::Permission::Camera));
    match commands.recv().expect("grant command") {
      Command::GrantPermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Camera);
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// A denial is notified as `RevokePermission` so content can observe the
  /// outcome; nothing is recorded as granted. A decision for something no
  /// longer pending is stale: it changes nothing and sends nothing.
  #[test]
  fn denied_permission_notifies_without_granting() {
    let (mut shell, commands, _events_tx) = harness(
      seeded_state(),
      vec![browser_protocol::Event::PermissionRequested {
        id: 0,
        permission: browser_protocol::Permission::Microphone,
      }],
    );
    shell.pump_events();
    assert!(shell.decide_permission(0, browser_protocol::Permission::Microphone, false));
    assert!(!shell.has_permission(0, &browser_protocol::Permission::Microphone));
    match commands.recv().expect("revoke command") {
      Command::RevokePermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Microphone);
      }
      other => panic!("unexpected command: {other:?}"),
    }
    assert!(!shell.decide_permission(0, browser_protocol::Permission::Microphone, true));
    assert!(commands.try_recv().is_err());
  }

  /// With brokering off (the declared downgrade), a request is granted
  /// directly at pump time and notified without a prompt.
  #[test]
  fn unbrokered_permission_requests_grant_immediately() {
    let (mut shell, commands, _events_tx) = harness(
      seeded_state(),
      vec![browser_protocol::Event::PermissionRequested {
        id: 0,
        permission: browser_protocol::Permission::Geolocation,
      }],
    );
    shell.set_feature(browser_config::keys::BROKERED_PERMISSIONS, false);
    shell.pump_events();
    assert!(shell.has_permission(0, &browser_protocol::Permission::Geolocation));
    assert!(shell.pending_permissions(0).is_empty());
    match commands.recv().expect("grant command") {
      Command::GrantPermission { id, permission } => {
        assert_eq!(id, 0);
        assert_eq!(permission, browser_protocol::Permission::Geolocation);
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  /// A dead engine (its event sender dropped) is reported once and latches:
  /// the pump keeps working, and the REPL can surface `engine_gone()` at
  /// the prompt instead of silently frozen state.
  #[test]
  fn engine_disconnect_latches() {
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (to_engine_tx, _commands) = crossbeam_channel::unbounded();
    let mut shell = ConsoleShell::with_channels(BrowserState::default(), to_engine_tx, events_rx);
    assert!(!shell.engine_gone());
    drop(events_tx); // the engine is gone: nothing more will ever arrive
    shell.pump_events();
    assert!(shell.engine_gone());
    // The latch holds: further pumps change nothing and do not panic.
    shell.pump_events();
    assert!(shell.engine_gone());
  }

  #[test]
  fn default_matches_new() {
    let a = ConsoleShell::default();
    let b = ConsoleShell::new();
    assert_eq!(a.spawn_mode(), b.spawn_mode());
    assert_eq!(a.feature_rows().len(), b.feature_rows().len());
  }
}
