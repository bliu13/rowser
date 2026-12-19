//! Minimal shell: wires browser-core state to the engine adapter.
//!
//! Pure presentation + input forwarding. It never holds secrets or policy;
//! permission decisions are brokered through browser-core. The iced frontend
//! (`ui`) renders on top of this crate without touching core or engine.

pub mod theme;
pub mod ui;

use browser_config::{AUTOMATION_ENABLED_KEY, FeatureConfig, FeatureRow, ThemePreference};
use browser_core::BrowserState;
use browser_engine_servo::{SpawnMode, spawn, spawn_mode_for};
use browser_protocol::{Command, DEFAULT_BOUNDS};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::collections::HashMap;

/// A driver request's reply channel (ADR-0006). Named here because
/// `Sender`/`Receiver` above already mean the engine's command/event
/// channels.
type ReplySender = crossbeam_channel::Sender<browser_protocol::Reply<browser_protocol::FrameHandle>>;

#[derive(Debug)]
pub struct Shell {
  state: BrowserState,
  to_engine: Sender<Command>,
  from_engine: Receiver<browser_protocol::Event>,
  /// Latest frame per tab: the raw RGBA pixels plus dimensions, fetched
  /// from the process-wide frame store when a `FrameReady` arrives. The
  /// broker holds pixels only for display — the engine owns the canonical
  /// store and evicts its own copies; this map is the shell's read cache.
  frames: HashMap<browser_protocol::ViewId, browser_frames::Frame>,
  /// The store descriptor of each tab's latest frame, kept alongside the
  /// pixels so a driver capture (ADR-0006) can hand back a [`FrameHandle`]
  /// instead of raw pixels. Consumed by the capture it answers, so a second
  /// capture for the same frame gets nothing rather than a stale duplicate.
  captured: HashMap<browser_protocol::ViewId, browser_protocol::FrameHandle>,
  /// Per-tab generation counter, bumped whenever a new frame lands in
  /// `frames`. Consumers cache rendered output against it (the UI viewport
  /// does) so an unchanged frame is not rebuilt on every tick.
  frame_versions: HashMap<browser_protocol::ViewId, u64>,
  /// Whether the engine event channel has been seen disconnected. The pump
  /// runs on a timer; without this latch a dead engine would be reported on
  /// every tick instead of once.
  engine_disconnected: bool,
}

impl Shell {
  pub fn new() -> Self {
    Self::with_config(FeatureConfig::with_defaults(), None)
  }

  /// Build a shell honouring an explicit feature configuration.
  ///
  /// `webdriver_port`, when `Some`, hosts Servo's WebDriver HTTP server on
  /// that port for the session (ADR-0006) and declares `automation.enabled`
  /// on, so the reported posture always reflects the running session.
  pub fn with_config(config: FeatureConfig, webdriver_port: Option<u16>) -> Self {
    let mut state = BrowserState::default();
    *state.config_mut() = config;
    if webdriver_port.is_some() {
      // A running driver server makes automation a live capability: declare
      // it on so reports and the settings screen cannot understate it.
      state.config_mut().set(AUTOMATION_ENABLED_KEY, true);
    }
    // Topology and confinement are both chosen from config, not hardcoded,
    // so the settings UI can switch them on next launch. Confinement also
    // needs this OS+ISA pair to have a containment primitive; the shell
    // decides because the engine crate cannot see the platform layer.
    let confine = browser_sandbox::content_confinement(state.config(), browser_sandbox::engine_sandbox_support());
    let (to_engine, from_engine) = spawn(spawn_mode_for(state.config()), webdriver_port, confine);
    Self {
      state,
      to_engine,
      from_engine,
      frames: HashMap::new(),
      captured: HashMap::new(),
      frame_versions: HashMap::new(),
      engine_disconnected: false,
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
      frames: HashMap::new(),
      captured: HashMap::new(),
      frame_versions: HashMap::new(),
      engine_disconnected: false,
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

  /// The latest rendered frame of a tab, if the engine has produced one.
  /// The UI renders this in the viewport; `None` until the first
  /// `FrameReady` arrives (the tab is still loading).
  pub fn frame(&self, id: browser_protocol::ViewId) -> Option<&browser_frames::Frame> {
    self.frames.get(&id)
  }

  /// How many times the engine has replaced a tab's displayed frame; zero
  /// while no frame exists. Consumers cache rendered output against this
  /// number (the UI viewport does) so polling with nothing new does not
  /// rebuild what is already on screen.
  pub fn frame_version(&self, id: browser_protocol::ViewId) -> u64 {
    self.frame_versions.get(&id).copied().unwrap_or(0)
  }

  /// Settings-UI data: every declared feature with its effective value.
  pub fn feature_rows(&self) -> Vec<FeatureRow> {
    self.state.config().rows()
  }

  /// The user's colour-scheme preference from the session config, so the UI
  /// maps it onto a palette ([`crate::theme::iced_theme`]) instead of
  /// hardcoding one.
  pub fn theme_preference(&self) -> ThemePreference {
    self.state.config().theme()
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

  /// Handle a driver request arriving over the automation seam (ADR-0006).
  ///
  /// Fail-closed: when `automation.enabled` is off every request is refused,
  /// even one naming a valid tab — the driver is not allowed to drive at all.
  /// When on, the request passes the same hostile-input validation the event
  /// path uses, then is served from the state the broker already holds.
  ///
  /// The answer goes to the request's own reply channel (ADR-0006), not to the
  /// return value, so "refused" and "nothing to report" are distinct outcomes
  /// rather than one `None`. Returns whether the request was *handled* — i.e.
  /// an answer was delivered — which is false only when the driver abandoned
  /// the request before it could be answered.
  pub fn handle_request(&mut self, request: browser_protocol::Request) -> bool {
    // Both gates are answered without serving: refuse on the request itself.
    if !browser_sandbox::automation_enabled(self.state.config()) {
      // A refused driver is a security-relevant event, logged sparsely
      // and never with the payload.
      log::warn!("dropped driver request: automation disabled");
      return self.refuse(request, browser_protocol::Reply::Refused);
    }
    // Hostile-input validation lives in `browser-sandbox` and is tested
    // there; reading the request by reference keeps its reply channel alive
    // to be moved out when the request is answered.
    let known = |id: browser_protocol::ViewId| self.state.has_tab(id);
    if !browser_sandbox::validate_request(&request, known) {
      return self.refuse(request, browser_protocol::Reply::Refused);
    }
    match request {
      browser_protocol::Request::CaptureFrame { id, reply } => self.capture_frame(id, reply),
    }
  }

  /// Serve a capture for a view the gate already admitted: describe the frame
  /// the engine last announced for it.
  ///
  /// The descriptor names the frame store entry rather than carrying pixels,
  /// so the same response works unchanged once the topology is a real process
  /// split (ADR-0006). The handle is taken out of the shell's read cache and
  /// given to the driver; note that a repaint replaces the store entry in
  /// place, so resolving it later yields the view's newest pixels rather
  /// than exactly the announced frame — per-frame identity is the zero-copy
  /// milestone's job. A view with no frame yet (still loading, or one whose
  /// frame the store no longer has because the view closed) answers
  /// `Reply::Unavailable` — accepted, but nothing to describe.
  fn capture_frame(&mut self, id: browser_protocol::ViewId, reply: ReplySender) -> bool {
    match self.captured.remove(&id) {
      Some(handle) if Self::descriptor_resolvable(&handle) => {
        log::debug!("served frame capture for view {id}");
        self.answer(reply, browser_protocol::Reply::Ok(handle))
      }
      // No descriptor, or one naming a store entry that no longer exists
      // (the view closed between this frame's announcement and the
      // capture): both answer "nothing to describe" rather than hand back
      // a descriptor the driver cannot open.
      Some(_) => {
        log::debug!("frame capture for view {id}: its frame was evicted before the capture");
        self.answer(reply, browser_protocol::Reply::Unavailable)
      }
      None => {
        log::debug!("frame capture for view {id}: no frame to describe");
        self.answer(reply, browser_protocol::Reply::Unavailable)
      }
    }
  }

  /// Whether a frame descriptor still names something the driver can open:
  /// a shared-memory name must resolve in the frame store; a GPU handle is
  /// an opaque descriptor with no store entry to contradict it.
  fn descriptor_resolvable(handle: &browser_protocol::FrameHandle) -> bool {
    match handle {
      browser_protocol::FrameHandle::SharedMemory { name, .. } => browser_frames::get(name).is_some(),
      browser_protocol::FrameHandle::GpuTexture { .. } => true,
    }
  }

  /// Refuse a request without serving it: take the reply channel from the
  /// request itself and answer on it.
  fn refuse(
    &self,
    request: browser_protocol::Request,
    outcome: browser_protocol::Reply<browser_protocol::FrameHandle>,
  ) -> bool {
    match request {
      browser_protocol::Request::CaptureFrame { reply, .. } => self.answer(reply, outcome),
    }
  }

  /// Deliver an outcome, reporting (rather than panicking or hanging) when the
  /// driver has abandoned the request. A failed send is not an error in our
  /// state: the answer simply went nowhere.
  fn answer(&self, reply: ReplySender, outcome: browser_protocol::Reply<browser_protocol::FrameHandle>) -> bool {
    match reply.send(outcome) {
      Ok(()) => true,
      Err(_disconnected) => {
        log::debug!("driver abandoned a request before it could be answered");
        false
      }
    }
  }

  /// Send a command to the engine, reporting delivery failure instead of
  /// dropping it silently. A dead engine (thread gone or panicked) must not
  /// freeze the UI without a trace: every send site funnels through here so
  /// the loss is visible in the log. Broker state still updates — the tab
  /// exists whether or not the engine can render it.
  fn send_command(&mut self, command: Command) {
    if let Err(err) = self.to_engine.send(command) {
      log::warn!("the engine is unreachable; dropped a command ({err})");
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
  /// sent) — same fail-closed validation as [`Shell::open_tab`].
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
  /// exists; the resulting `UrlChanged` event updates the address bar like
  /// any other navigation. Returns `false` for an unknown tab (nothing
  /// sent).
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

  /// Forward an input event (keyboard, pointer, scroll) to a tab's view.
  /// Unknown tabs are dropped silently: the UI only sends events for the
  /// view it is rendering, and a tab closed mid-gesture must not resurrect
  /// a command for it.
  pub fn send_input(&mut self, id: browser_protocol::ViewId, event: browser_protocol::InputEvent) {
    if !self.state.has_tab(id) {
      return;
    }
    self.send_command(Command::InputEvent { id, event });
  }

  /// Close a tab and notify the engine so it can tear down the view.
  pub fn close_tab(&mut self, id: browser_protocol::ViewId) {
    self.state.close_tab(id);
    // Drop the tab's frame, capture descriptor, and frame generation: the
    // view is gone and none of them may leak or outlive it.
    self.frames.remove(&id);
    self.captured.remove(&id);
    self.frame_versions.remove(&id);
    self.send_command(Command::CloseView { id });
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
          // *request* (ADR-0006); the user decides. An unbrokered session
          // records the grant directly — notify content over the same seam
          // so it observes the grant without a prompt.
          if self.state.request_permission(id, permission)
            && !self
              .state
              .config()
              .is_enabled(browser_config::keys::BROKERED_PERMISSIONS)
          {
            self.send_command(Command::GrantPermission { id, permission });
          }
        }
        browser_protocol::Event::FrameReady { id, handle } => {
          // Validation already ensured the view is known and the handle is
          // within size limits. Resolve the name against the frame store
          // first: a name that is not there (engine bug, or the view closed
          // in between) is dropped rather than trusted, and the descriptor
          // is remembered *only* if it resolved — a capture must never hand
          // back a descriptor naming a frame the driver cannot open, which
          // would be worse than reporting no frame at all.
          let resolved = match &handle {
            browser_protocol::FrameHandle::SharedMemory { name, .. } => match browser_frames::get(name) {
              Some(frame) => {
                self.frames.insert(id, frame);
                // Bump the generation: consumers (the UI viewport) cache
                // their rendered handle against it and rebuild only when it
                // changes. Only a stored pixel frame counts — a GPU handle
                // leaves the drawable pixels untouched.
                *self.frame_versions.entry(id).or_default() += 1;
                true
              }
              None => {
                log::warn!("FrameReady for view {id} names a frame absent from the store");
                false
              }
            },
            // A GPU handle is a descriptor for a later milestone (zero-copy
            // texture handoff); the shell cannot resolve it to pixels yet, so
            // it is capturable but cannot be drawn. There is no store entry to
            // resolve, so nothing can contradict it.
            browser_protocol::FrameHandle::GpuTexture { .. } => true,
          };
          if resolved {
            self.captured.insert(id, handle);
          }
        }
        browser_protocol::Event::LoadState { id, state } => {
          // The broker tracks no load state of its own yet (the UI shows a
          // frame or a placeholder instead). Log it so a run with logging on
          // shows whether the load reached the broker — the engine logs its
          // side of the same transition.
          log::debug!("view {id}: load state {state:?}");
        }
        _ => {}
      }
    }
    // `try_recv` above conflates empty with disconnected, and a dead engine
    // must not freeze the UI silently. Check once per pump call after the
    // queue has drained; the latch keeps the report from repeating on every
    // timer tick.
    if !self.engine_disconnected && matches!(self.from_engine.try_recv(), Err(TryRecvError::Disconnected)) {
      self.engine_disconnected = true;
      log::warn!("the engine event channel disconnected; the browser will stop updating");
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
    self.send_command(command);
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

  /// The far end a driver waits on (ADR-0006); test-only, so it lives here
  /// rather than beside [`ReplySender`], where a non-test build would flag
  /// it as dead code.
  type ReplyReceiver = crossbeam_channel::Receiver<browser_protocol::Reply<browser_protocol::FrameHandle>>;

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

  /// The settings screen reads the same table the enforcement path does:
  /// every declared feature appears exactly once, carrying its enforcement
  /// status. A row that lost its status would read as a live switch.
  #[test]
  fn every_declared_feature_reaches_the_ui_once() {
    let shell = Shell::new();
    let rows = shell.feature_rows();
    assert_eq!(rows.len(), browser_config::FEATURES.len());
    for feature in browser_config::FEATURES {
      let matching = rows.iter().filter(|r| r.key == feature.key).count();
      assert_eq!(matching, 1, "key {} appears {matching} times", feature.key);
    }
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
    let shell = Shell::with_config(config, None);
    assert_eq!(shell.spawn_mode(), SpawnMode::InProcess);
  }

  /// A webdriver port hosts the driver server, so `automation.enabled` must
  /// be declared on for the session; without a port the declared default
  /// (off) stands. Both branches: the report can never understate a running
  /// session, nor invent one where there is none.
  #[test]
  fn webdriver_port_declares_automation_on() {
    let automation_enabled = |shell: &Shell| {
      shell
        .feature_rows()
        .into_iter()
        .find(|r| r.key == browser_config::AUTOMATION_ENABLED_KEY)
        .expect("automation row")
        .enabled
    };
    assert!(!automation_enabled(&Shell::with_config(
      FeatureConfig::with_defaults(),
      None
    )));
    assert!(automation_enabled(&Shell::with_config(
      FeatureConfig::with_defaults(),
      Some(4444)
    )));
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

  /// The shell exposes the session's colour-scheme preference so the UI can
  /// render it: a hardcoded palette would ignore whatever the config holds.
  #[test]
  fn theme_preference_follows_session_config() {
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
    let mut state = BrowserState::default();
    // A fresh config ships System; a restored session keeps its choice.
    assert_eq!(state.config().theme(), ThemePreference::System);
    state.config_mut().set_theme(ThemePreference::Light);
    let shell = Shell::with_channels(state, shell_tx, events_rx);
    assert_eq!(shell.theme_preference(), ThemePreference::Light);
    drop(events_tx);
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

  /// Media session events accumulate into the tab's snapshot: metadata and
  /// playback state arrive as separate events and either can arrive first
  /// (the UI renders the snapshot; the shell only applies validated
  /// updates).
  #[test]
  fn media_events_accumulate_into_tab_state() {
    let id = 0;
    let (mut shell, _from_shell) = shell_with_events(vec![
      browser_protocol::Event::MediaPlaybackState {
        id,
        state: browser_protocol::PlaybackState::Paused,
      },
      browser_protocol::Event::MediaMetadata {
        id,
        title: "Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
      },
    ]);
    shell.pump_events();
    let tab = shell.state.tab(id).expect("tab");
    let media = tab.media.as_ref().expect("media snapshot");
    assert_eq!(media.title, "Song");
    assert_eq!(media.artist, "Artist");
    assert_eq!(media.album, "Album");
    assert_eq!(media.playback, browser_protocol::PlaybackState::Paused);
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

  /// Send a capture request and return the reply channel's receiver, so a
  /// test asserts on what the driver would actually observe.
  fn capture_request(id: browser_protocol::ViewId) -> (browser_protocol::Request, ReplyReceiver) {
    let (reply_tx, reply_rx) = crossbeam_channel::unbounded();
    (
      browser_protocol::Request::CaptureFrame { id, reply: reply_tx },
      reply_rx,
    )
  }

  /// With `automation.enabled` off (the default), driver requests are
  /// refused even for a valid tab: the gate is feature-level, not request-level.
  #[test]
  fn driver_requests_are_refused_when_automation_is_off() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request), "the answer must still be delivered");
    assert_eq!(
      reply_rx.recv().expect("a reply"),
      browser_protocol::Reply::Refused,
      "the gate off is a refusal, not an absence"
    );
  }

  /// With the toggle on, a valid request passes validation and is accepted.
  /// A capture for a view the engine has not painted yet is answered with
  /// `Unavailable` — distinct from a refusal: the driver was allowed to ask.
  #[test]
  fn an_unpainted_view_answers_unavailable_not_refused() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    assert_eq!(
      reply_rx.recv().expect("a reply"),
      browser_protocol::Reply::Unavailable,
      "nothing painted yet is not a refusal"
    );
  }

  /// Even with automation on, an unknown tab is rejected — the driver cannot
  /// capture a view the broker never created.
  #[test]
  fn driver_requests_for_unknown_views_are_rejected_when_enabled() {
    let (mut shell, _from_shell) = shell_with_events(vec![]);
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
    let (request, reply_rx) = capture_request(9_999);
    assert!(shell.handle_request(request));
    assert_eq!(reply_rx.recv().expect("a reply"), browser_protocol::Reply::Refused);
  }

  /// A capture is served from the frame the engine announced: the reply is a
  /// store descriptor, never pixels in-band (ADR-0006 zero-copy rule).
  #[test]
  fn capture_returns_the_frame_store_descriptor() {
    let name = "capture-descriptor".to_string();
    assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.clone(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    match reply_rx.recv().expect("a reply") {
      browser_protocol::Reply::Ok(browser_protocol::FrameHandle::SharedMemory { size, .. }) => {
        assert_eq!(size, 4)
      }
      other => panic!("expected a shared-memory descriptor, got {other:?}"),
    }
    browser_frames::remove(&name);
  }

  /// A capture is answered once: the descriptor is handed to the driver and
  /// consumed, so a repeat capture cannot report a frame that is no longer
  /// the current one.
  #[test]
  fn capture_is_answered_once_per_frame() {
    let name = "capture-once".to_string();
    assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.clone(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    assert!(matches!(
      reply_rx.recv().expect("first reply"),
      browser_protocol::Reply::Ok(_)
    ));

    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    assert_eq!(
      reply_rx.recv().expect("second reply"),
      browser_protocol::Reply::Unavailable,
      "a consumed capture must not be served twice"
    );
    browser_frames::remove(&name);
  }

  /// A driver that abandons its request must not break the broker: the send
  /// fails, and the shell reports that no answer was delivered rather than
  /// panicking or hanging.
  #[test]
  fn an_abandoned_request_is_reported_not_panicked() {
    let name = "capture-abandoned".to_string();
    assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.clone(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

    let (reply_tx, reply_rx) = crossbeam_channel::unbounded();
    let request = browser_protocol::Request::CaptureFrame { id: 0, reply: reply_tx };
    // Drop the receiving end before the broker answers.
    drop(reply_rx);
    assert!(
      !shell.handle_request(request),
      "a failed send is not a delivered answer"
    );
    browser_frames::remove(&name);
  }

  /// A descriptor whose store entry the engine has already evicted must not
  /// be served: the engine drops a view's previous frame on its next paint,
  /// which can land between the announcement and the capture, and handing
  /// back an unresolvable name would break the contract above.
  #[test]
  fn an_evicted_frame_is_not_served_as_a_capture() {
    let name = "capture-evicted".to_string();
    assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.clone(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

    // The engine paints again and evicts the announced frame before the
    // shell's next pump — exactly what `paint_views` does each iteration.
    browser_frames::remove(&name);

    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    assert_eq!(
      reply_rx.recv().expect("a reply"),
      browser_protocol::Reply::Unavailable,
      "an evicted frame must not be served as an unresolvable descriptor"
    );
  }

  /// A `FrameReady` naming a frame the store does not have must not make the
  /// view capturable: the descriptor would name a store entry the driver
  /// cannot open, which is worse than reporting no frame at all. The frame is
  /// left out of the store *and* the descriptor unrecorded.
  #[test]
  fn a_frame_absent_from_the_store_is_not_capturable() {
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: "never-stored-capture".to_string(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

    // Nothing painted: the honest answer is "nothing to describe", not a
    // descriptor for a frame that does not exist.
    let (request, reply_rx) = capture_request(0);
    assert!(shell.handle_request(request));
    assert_eq!(
      reply_rx.recv().expect("a reply"),
      browser_protocol::Reply::Unavailable,
      "an unresolvable frame must not be served as a capture"
    );
    assert!(shell.frame(0).is_none(), "the frame must not be rendered either");
  }

  /// Closing a tab must drop its capture descriptor along with its pixels.
  #[test]
  fn closing_a_tab_drops_its_capture() {
    let name = "capture-closed".to_string();
    assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.clone(),
        size: 4,
      },
    }]);
    shell.pump_events();
    shell.close_tab(0);
    assert!(shell.captured.is_empty(), "a closed tab must not keep a capture");
    browser_frames::remove(&name);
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

  /// A `FrameReady` for a known tab pulls the named frame out of the store
  /// into the shell's per-tab frame cache.
  #[test]
  fn frame_ready_stores_the_named_frame() {
    let name = "shell-test-frame";
    browser_frames::remove(name);
    assert!(browser_frames::put(name, 2, 1, vec![0x11u8; 8]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.to_string(),
        size: 8,
      },
    }]);
    shell.pump_events();
    let frame = shell.frame(0).expect("frame must be cached");
    assert_eq!(frame.width, 2);
    assert_eq!(frame.height, 1);
    assert_eq!(frame.pixels, vec![0x11u8; 8]);
    browser_frames::remove(name);
  }

  /// A `FrameReady` naming a frame absent from the store (engine bug, or
  /// the view closed before the shell got to it) is dropped, not trusted —
  /// the tab keeps whatever frame it had.
  #[test]
  fn frame_ready_with_missing_name_is_dropped() {
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: "absent-frame".to_string(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.frame(0).is_none(), "a missing frame must not be cached");
  }

  /// A `FrameReady` for an unknown tab is dropped by the validation gate
  /// before the frame is ever resolved.
  #[test]
  fn frame_ready_for_unknown_tab_is_dropped() {
    let name = "shell-test-unknown";
    browser_frames::remove(name);
    assert!(browser_frames::put(name, 1, 1, vec![0u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 9_999,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.to_string(),
        size: 4,
      },
    }]);
    shell.pump_events();
    // The frame is still in the store (the shell never claimed it) and the
    // shell holds nothing for the forged id.
    assert!(browser_frames::get(name).is_some());
    assert!(shell.frame(9_999).is_none());
    browser_frames::remove(name);
  }

  /// Closing a tab drops its cached frame: the view is gone and the shell
  /// must not keep rendering (or holding) pixels for it.
  #[test]
  fn closing_a_tab_drops_its_frame() {
    let name = "shell-test-close";
    browser_frames::remove(name);
    assert!(browser_frames::put(name, 1, 1, vec![0x22u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name.to_string(),
        size: 4,
      },
    }]);
    shell.pump_events();
    assert!(shell.frame(0).is_some());
    shell.close_tab(0);
    assert!(shell.frame(0).is_none(), "closed tab must not keep a frame");
    browser_frames::remove(name);
  }

  /// Each `FrameReady` that lands bumps the tab's frame generation (the UI
  /// caches its image handle against it); a frame that fails to resolve
  /// bumps nothing, and closing the tab resets the counter with everything
  /// else.
  #[test]
  fn each_frame_ready_bumps_the_frame_generation() {
    let name_a = "shell-test-gen-a";
    let name_b = "shell-test-gen-b";
    browser_frames::remove(name_a);
    browser_frames::remove(name_b);
    assert!(browser_frames::put(name_a, 1, 1, vec![0x44u8; 4]));
    assert!(browser_frames::put(name_b, 1, 1, vec![0x55u8; 4]));
    let (mut shell, _from_shell) = shell_with_events(vec![
      browser_protocol::Event::FrameReady {
        id: 0,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name: name_a.to_string(),
          size: 4,
        },
      },
      // An unresolvable frame must not bump the counter.
      browser_protocol::Event::FrameReady {
        id: 0,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name: "shell-test-gen-absent".to_string(),
          size: 4,
        },
      },
      browser_protocol::Event::FrameReady {
        id: 0,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name: name_b.to_string(),
          size: 4,
        },
      },
    ]);
    assert_eq!(shell.frame_version(0), 0, "no frame has landed yet");
    shell.pump_events();
    assert_eq!(shell.frame_version(0), 2, "only resolved frames bump");
    shell.close_tab(0);
    assert_eq!(shell.frame_version(0), 0, "closing must drop the generation");
    browser_frames::remove(name_a);
    browser_frames::remove(name_b);
  }

  /// A dead engine (its command receiver dropped) must not hang or break the
  /// broker: commands are dropped with a log, tab state still updates, and
  /// the shell keeps answering.
  #[test]
  fn the_broker_keeps_working_when_the_engine_is_gone() {
    // `_events_tx` (underscore binding, not `let _ =`) keeps the events
    // channel alive for the whole test.
    let (_events_tx, events_rx) = crossbeam_channel::unbounded();
    let (to_engine_tx, engine_side_rx) = crossbeam_channel::unbounded();
    drop(engine_side_rx); // the engine is gone: no one receives commands
    let state = BrowserState::default();
    let mut shell = Shell::with_channels(state, to_engine_tx, events_rx);
    let id = shell.open_tab("https://example.com").expect("navigable URL opens");
    assert!(shell.tab(id).is_some(), "the tab exists regardless of the engine");
    assert!(shell.navigate(id, "https://other.example"));
    assert!(shell.go_back(id));
    shell.close_tab(id);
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

  /// Input reaches the engine for known tabs only: an event for a tab that
  /// no longer exists is dropped silently, so a tab closed mid-gesture can
  /// never resurrect a command for it.
  #[test]
  fn input_events_reach_the_engine_only_for_known_tabs() {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    // The harness opens exactly one tab (id 0).
    let event = browser_protocol::InputEvent::PointerMoved { x: 1.0, y: 2.0 };
    shell.send_input(0, event.clone());
    match from_shell.try_recv() {
      Ok(Command::InputEvent { id, event: received }) => {
        assert_eq!(id, 0);
        match received {
          browser_protocol::InputEvent::PointerMoved { x, y } => assert_eq!((x, y), (1.0, 2.0)),
          other => panic!("unexpected event: {other:?}"),
        }
      }
      other => panic!("unexpected command: {other:?}"),
    }

    shell.send_input(9_999, event);
    assert!(from_shell.try_recv().is_err());
  }
}
