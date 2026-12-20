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
use std::thread::JoinHandle;

/// A driver request's reply channel (ADR-0006). Named here because
/// `Sender`/`Receiver` above already mean the engine's command/event
/// channels.
type ReplySender = crossbeam_channel::Sender<browser_protocol::Reply<browser_protocol::FrameHandle>>;

#[derive(Debug)]
pub struct Shell {
  state: BrowserState,
  /// Command endpoint to the engine worker. `None` once [`Shell::shutdown`]
  /// has signalled the worker: the closed channel *is* the shutdown signal
  /// (the worker ends its loop when the broker is gone), so no protocol
  /// variant is invented for a lifecycle event.
  to_engine: Option<Sender<Command>>,
  from_engine: Receiver<browser_protocol::Event>,
  /// The engine worker thread and its teardown sentinel, bundled so the
  /// two can never drift apart. Held so [`Shell::shutdown`] can wait for
  /// the worker's ack and join it — joining keeps the engine's
  /// rendering-resource teardown inside this still-alive process instead of
  /// racing process exit against it; a worker that never acks is abandoned
  /// loudly rather than hung on forever (see
  /// `browser_engine_servo::join_worker_bounded`). `None` for shells built
  /// over injected channels (tests), which own no worker.
  worker: Option<(JoinHandle<()>, Receiver<()>)>,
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
  /// Latest favicon per tab, same read-cache shape as `frames`: resolved
  /// from the process-wide frame store when a `FaviconChanged` arrives. A
  /// tab without one has no entry (there is no "empty icon" to store).
  favicons: HashMap<browser_protocol::ViewId, browser_frames::Frame>,
  /// Per-tab generation counter for favicons, bumped on every publish or
  /// clear so consumers cache against it exactly as they do frames — a
  /// clear bumps too, and rebuilds to "no icon".
  favicon_versions: HashMap<browser_protocol::ViewId, u64>,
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
    let (to_engine, from_engine, worker, stopped) = spawn(spawn_mode_for(state.config()), webdriver_port, confine);
    Self {
      state,
      to_engine: Some(to_engine),
      from_engine,
      worker: Some((worker, stopped)),
      frames: HashMap::new(),
      captured: HashMap::new(),
      frame_versions: HashMap::new(),
      favicons: HashMap::new(),
      favicon_versions: HashMap::new(),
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
      to_engine: Some(to_engine),
      from_engine,
      worker: None,
      frames: HashMap::new(),
      captured: HashMap::new(),
      frame_versions: HashMap::new(),
      favicons: HashMap::new(),
      favicon_versions: HashMap::new(),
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

  /// The latest favicon of a tab, if the engine has published one. `None`
  /// until the first `FaviconChanged` with pixels arrives, and again after
  /// a clear (the page no longer has an icon).
  pub fn favicon(&self, id: browser_protocol::ViewId) -> Option<&browser_frames::Frame> {
    self.favicons.get(&id)
  }

  /// How many times the engine has replaced or cleared a tab's favicon;
  /// zero while neither has happened. Consumers cache against it exactly
  /// as they do [`Shell::frame_version`].
  pub fn favicon_version(&self, id: browser_protocol::ViewId) -> u64 {
    self.favicon_versions.get(&id).copied().unwrap_or(0)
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
  /// already running; the caller should surface that — see
  /// [`browser_config::takes_effect_at_launch`].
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
  /// exists whether or not the engine can render it. After
  /// [`Shell::shutdown`] there is no engine to reach: the command is
  /// dropped by design, quietly.
  fn send_command(&mut self, command: Command) {
    let Some(to_engine) = self.to_engine.as_ref() else {
      return;
    };
    if let Err(err) = to_engine.send(command) {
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

  /// Arm or disarm the tab's one-shot http retry from address-bar scheme
  /// inference (browser-core's `address` module): a bare-host input loads
  /// https first and its http sibling is parked here until that load
  /// fails. Nothing goes on the wire — [`Shell::pump_events`] sends the
  /// retry as an ordinary navigation when the failure arrives, gated at
  /// fire time by `network.https_only`. Returns `false` for an unknown tab.
  pub fn set_scheme_fallback(&mut self, id: browser_protocol::ViewId, url: Option<String>) -> bool {
    self.state.set_scheme_fallback(id, url)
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

  /// Ask the engine to re-load the selected tab's current document. Like
  /// the history steps this is a pure command — what is "current" belongs
  /// to the engine's session, not the broker's. Returns `false` for an
  /// unknown tab (nothing sent).
  pub fn reload(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.send_command(Command::Reload { id });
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
    // Drop the tab's frame, capture descriptor, frame generation, favicon,
    // and favicon generation: the view is gone and none of them may leak
    // or outlive it.
    self.frames.remove(&id);
    self.captured.remove(&id);
    self.frame_versions.remove(&id);
    self.favicons.remove(&id);
    self.favicon_versions.remove(&id);
    self.send_command(Command::CloseView { id });
  }

  /// End the engine session deterministically: signal the worker loop to
  /// stop, wait (bounded) for its teardown acknowledgement, then join.
  ///
  /// The signal is the command sender dropping — the worker ends its loop
  /// when the channel closes ("the broker is gone") — so no lifecycle
  /// variant is invented in the protocol. Joining matters as much as
  /// signalling: the engine's rendering resources (Servo's views,
  /// surfman's EGL handles) are released on the worker thread, and waiting
  /// here keeps that release inside the still-alive process instead of
  /// racing process exit against it — a race that surfaces as assertion
  /// panics in the graphics cleanup path.
  ///
  /// The wait is bounded (`browser_engine_servo::TEARDOWN_DEADLINE`): a
  /// worker that never acks — an engine wedged in teardown that cannot be
  /// cleaned up by waiting — is abandoned with a loud diagnostic instead of
  /// hung on forever. Exiting while it is stuck terminates loudly, which
  /// beats an unbounded silent hang.
  ///
  /// Idempotent: a second call finds nothing left to signal or join. The
  /// [`Drop`] impl runs this when the shell goes away, so window mode needs
  /// no explicit call — the iced runtime drops the app state as its run
  /// loop unwinds, before the process exits.
  pub fn shutdown(&mut self) {
    // Signal first: closing the channel wakes the worker's select even when
    // it is blocked there, so the join cannot wait on a live loop.
    self.to_engine = None;
    if let Some((worker, stopped)) = self.worker.take() {
      browser_engine_servo::join_worker_bounded(worker, stopped);
    }
  }

  /// Drain events ready this tick; a real shell composites on vsync instead.
  pub fn pump_events(&mut self) {
    // Crossbeam's `try_recv` is std-shaped: `Ok(ev)` when ready, `Err(_)`
    // when empty or disconnected. Buffered messages are always delivered
    // before `Disconnected`, so the error kind is captured here rather than
    // re-polled after the loop: a second `try_recv` could consume an event
    // that arrived in the gap and drop it on the floor, and one-shot events
    // like `PermissionRequested` would never surface.
    let mut disconnected = false;
    loop {
      let ev = match self.from_engine.try_recv() {
        Ok(ev) => ev,
        Err(TryRecvError::Empty) => break,
        Err(TryRecvError::Disconnected) => {
          disconnected = true;
          break;
        }
      };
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
        browser_protocol::Event::AuthenticationRequested { id, url, for_proxy } => {
          // Validation already ensured the view is known. Content can only
          // *request* credentials — unlike permissions there is no
          // unbrokered path (auto-filling secrets would be a security hole)
          // — and the windowed shell has no credential prompt UI yet, so
          // the request is recorded on the tab; the engine holds every
          // request under its (view, url, proxy) key and cancels them
          // fail-closed if the tab closes before an answer. The url is
          // page-controlled and never logged.
          if !self.state.request_authentication(id, url, for_proxy) {
            log::debug!("dropped an authentication request for unknown view {id}");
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
                // The name is the internal `frame-{view_id}` handle from the
                // adapter, not page content, so logging it leaks nothing and
                // tells an operator which view's frame vanished.
                log::warn!("FrameReady for view {id} names a frame absent from the store ({name})");
                // Companion diagnostic (debug level): what the store does
                // hold. An empty listing says nothing was ever stored (or
                // all was evicted); a non-empty one says the name simply is
                // not among them. Both are internal `frame-*` names.
                log::debug!("frame store holds [{}]", browser_frames::stored_names().join(", "));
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
        browser_protocol::Event::FaviconChanged { id, handle } => {
          // Same resolve-then-cache discipline as `FrameReady`: validation
          // already ensured the view is known and any handle within bounds,
          // so a name not in the store is an engine bug and is dropped
          // rather than trusted. A clear bumps the generation too:
          // consumers cache against it, and they must rebuild to "no icon".
          match handle {
            Some(browser_protocol::FrameHandle::SharedMemory { name, .. }) => {
              if let Some(frame) = browser_frames::get(&name) {
                self.favicons.insert(id, frame);
                *self.favicon_versions.entry(id).or_default() += 1;
              } else {
                // The name is the internal `favicon-{view_id}` handle from
                // the adapter, not page content, so logging it leaks nothing
                // and tells an operator which view's icon vanished.
                log::warn!("FaviconChanged for view {id} names a favicon absent from the store ({name})");
              }
            }
            // A GPU handle cannot be resolved to pixels yet, so there is
            // nothing to cache and no generation to bump.
            Some(browser_protocol::FrameHandle::GpuTexture { .. }) => {}
            None => {
              self.favicons.remove(&id);
              *self.favicon_versions.entry(id).or_default() += 1;
            }
          }
        }
        browser_protocol::Event::LoadState { id, state } => {
          // Policy lives in browser-core (ADR-0012 phase 1): the wire state
          // is mapped to a load outcome recorded on the tab, so the broker —
          // not just the log — knows how each load ended. Logged too, so a
          // run with logging on shows whether the load reached the broker;
          // the engine logs its side of the same transition.
          log::debug!("view {id}: load state {state:?}");
          self.state.apply_load_state(id, state);
          // Address-bar scheme inference: a bare-host input armed an http
          // sibling on the tab before loading https. If that load failed,
          // send the sibling now — it is itself an ordinary navigation, so
          // a failed retry simply ends with no fallback left to fire
          // (taking is destructive). `network.https_only` suppresses the
          // retry inside `take_http_fallback`, at fire time. (`LoadState`
          // is `Copy`, so it is still readable after being applied above.)
          if matches!(state, browser_protocol::LoadState::Failed)
            && let Some(url) = self.state.take_http_fallback(id)
          {
            log::info!("view {id}: https load failed; retrying over http");
            self.send_command(Command::Navigate { id, url });
          }
        }
        browser_protocol::Event::Crashed { id } => {
          // Contained by design (the tab survives in broker state; the
          // session keeps running), but never silent: log which view died,
          // and record the crash on the tab (ADR-0012 phase 1), so broker
          // state — not just the log — says which views are dead. The
          // viewport keeps the last frame until the user closes or reopens
          // the tab; rendering is a separate concern from the recorded
          // outcome.
          log::warn!("view {id} crashed");
          self.state.mark_crashed(id);
        }
        // Only `ImeUpdate` is left: the windowed UI has no IME composition
        // surface yet, so it is validated and dropped.
        _ => {}
      }
    }
    // A dead engine must not freeze the UI silently; the latch keeps the
    // report from repeating on every timer tick.
    if !self.engine_disconnected && disconnected {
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

/// Dropping the shell ends the engine session ([`Shell::shutdown`]): the
/// worker's teardown is awaited inside this process — bounded, and abandoned
/// loudly if it wedges — instead of racing against, or hanging, its exit.
/// The windowed runtime drops the app state as its run loop unwinds, so
/// closing the window shuts the engine down deterministically without any
/// explicit lifecycle wiring in the UI.
impl Drop for Shell {
  fn drop(&mut self) {
    self.shutdown();
  }
}

impl Default for Shell {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
