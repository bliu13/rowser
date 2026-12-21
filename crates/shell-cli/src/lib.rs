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
use std::thread::JoinHandle;

/// The console counterpart of the iced shell's `Shell`: broker state plus
/// the engine seam, without the frame store, capture descriptors, or driver
/// request handling a windowed shell needs.
#[derive(Debug)]
pub struct ConsoleShell {
  state: BrowserState,
  /// Command endpoint to the engine worker. `None` once
  /// [`ConsoleShell::shutdown`] has signalled the worker: the closed channel
  /// *is* the shutdown signal (the worker ends its loop when the broker is
  /// gone), so no protocol variant is invented for a lifecycle event.
  to_engine: Option<Sender<Command>>,
  from_engine: Receiver<browser_protocol::Event>,
  /// The engine worker thread and its teardown sentinel, bundled so the
  /// two can never drift apart. Held so [`ConsoleShell::shutdown`] can wait
  /// for the worker's ack and join it — joining keeps the engine's
  /// rendering-resource teardown inside this still-alive process instead of
  /// racing process exit against it; a worker that never acks is abandoned
  /// loudly rather than hung on forever (see
  /// `browser_engine_servo::join_worker_bounded`). `None` for shells built
  /// over injected channels (tests), which own no worker.
  worker: Option<(JoinHandle<()>, Receiver<()>)>,
  /// Whether the engine event channel has been seen disconnected. The pump
  /// runs once per command; without this latch a dead engine would be
  /// reported on every prompt instead of once.
  engine_disconnected: bool,
  /// Whether a command send has failed since the last drain (see
  /// [`ConsoleShell::take_command_drops`]). Cleared by the drain, so each
  /// dropped command is reported exactly once.
  commands_dropped: bool,
  /// Content-process crashes reported by the engine since the last drain,
  /// in arrival order (see [`ConsoleShell::take_crashed_tabs`]). Cleared by
  /// the drain, so each report reaches stdout exactly once.
  crashed_tabs: Vec<browser_protocol::ViewId>,
  /// Console messages reported by content since the last drain, in arrival
  /// order (see [`ConsoleShell::take_console_messages`]). The broker's
  /// per-tab ring records them too; this buffer is the binary's stdout
  /// surface, cleared by the drain so each message reaches stdout exactly
  /// once.
  console_pending: Vec<(browser_protocol::ViewId, browser_core::ConsoleEntry)>,
  /// Dialogs reported by content since the last drain, in arrival order as
  /// `(view, kind)` (see [`ConsoleShell::take_dialog_reports`]). A dialog
  /// blocks the page's script until it is answered, so its arrival must not
  /// be silent; cleared by the drain so each report reaches stdout exactly
  /// once. Only the kind rides this buffer — never the dialog's text.
  dialog_reports: Vec<(browser_protocol::ViewId, browser_protocol::DialogKind)>,
  /// Notifications reported by content since the last drain, in arrival
  /// order as `(view, notification id, title, body)` (see
  /// [`ConsoleShell::take_notifications`]). A notification is the page's
  /// message to the user, so its title and body ride this buffer to stdout
  /// exactly like console text; cleared by the drain so each notice reaches
  /// stdout exactly once.
  notification_pending: Vec<(browser_protocol::ViewId, u64, String, String)>,
  /// Context menus opened by content since the last drain, in arrival order
  /// as `(view, menu id, item count)` (see [`ConsoleShell::take_menu_reports`]).
  /// A menu asks for a selection or a dismissal, so its arrival must not be
  /// silent; cleared by the drain so each report reaches stdout exactly once.
  /// Only ids and the count ride this buffer — never the menu's labels.
  menu_reports: Vec<(browser_protocol::ViewId, u64, u64)>,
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
    let (to_engine, from_engine, worker, stopped) = spawn(spawn_mode_for(state.config()), None, confine);
    Self {
      state,
      to_engine: Some(to_engine),
      from_engine,
      worker: Some((worker, stopped)),
      engine_disconnected: false,
      commands_dropped: false,
      crashed_tabs: Vec::new(),
      console_pending: Vec::new(),
      dialog_reports: Vec::new(),
      notification_pending: Vec::new(),
      menu_reports: Vec::new(),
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
      to_engine: Some(to_engine),
      from_engine,
      worker: None,
      engine_disconnected: false,
      commands_dropped: false,
      crashed_tabs: Vec::new(),
      console_pending: Vec::new(),
      dialog_reports: Vec::new(),
      notification_pending: Vec::new(),
      menu_reports: Vec::new(),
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

  /// Ask the engine to re-load the tab's current document. Like the history
  /// steps this is a pure command — what is "current" belongs to the engine's
  /// session, not the broker's. Returns `false` for an unknown tab (nothing
  /// sent).
  pub fn reload(&mut self, id: browser_protocol::ViewId) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.send_command(Command::Reload { id });
    true
  }

  /// Set the tab's page zoom to an absolute factor. The broker keeps no
  /// zoom state of its own — the engine owns what is applied — so this is a
  /// pure command. Returns `false` for an unknown tab or a factor that fails
  /// the seam's zoom rule (nothing sent): same fail-closed validation as
  /// [`ConsoleShell::navigate`], and the engine re-checks on receipt.
  pub fn set_page_zoom(&mut self, id: browser_protocol::ViewId, zoom: f32) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    if !browser_protocol::is_valid_page_zoom(zoom) {
      log::warn!("refused an invalid page zoom for tab {id}");
      return false;
    }
    self.send_command(Command::SetPageZoom { id, zoom });
    true
  }

  /// Direct a media-session action (play/pause/track controls …) at a tab.
  /// Fire-and-forget like every command here: whether the content acts on
  /// it is the page's decision, and the broker tracks no media state of its
  /// own beyond what the engine reports. Returns `false` for an unknown tab
  /// (nothing sent).
  pub fn notify_media_action(&mut self, id: browser_protocol::ViewId, action: browser_protocol::MediaAction) -> bool {
    if !self.state.has_tab(id) {
      return false;
    }
    self.send_command(Command::MediaAction { id, action });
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
  /// unlike the iced shell there is no polling timer — one prompt, one pump.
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
        browser_protocol::Event::StatusTextChanged { id, text } => {
          // Validation already ensured the view is known and the text is
          // bounded. The console's status surface is the `tabs` listing;
          // the text may carry anything the page put there, so it rides
          // stdout where the user asked for it, never a log line.
          if let Some(tab) = self.state.tab_mut(id) {
            tab.status_text = text;
          }
        }
        browser_protocol::Event::FullscreenChanged { id, fullscreen } => {
          // A console has no window to make fullscreen, but the transition
          // is still recorded in broker state so every shell keeps the same
          // view of it.
          if let Some(tab) = self.state.tab_mut(id) {
            tab.fullscreen = fullscreen;
          }
        }
        browser_protocol::Event::ConsoleMessage { id, level, text } => {
          // Validation already ensured the view is known and the text is
          // bounded. The broker's ring records the message for state
          // readers; this binary has no logging backend, so the stdout
          // buffer drained by `take_console_messages` is the console
          // surface. The text may carry anything the page printed,
          // including secrets: it rides stdout where the user asked for
          // console output, and never a log line.
          if self.state.apply_console_message(id, level, text.clone()) {
            self
              .console_pending
              .push((id, browser_core::ConsoleEntry { level, text }));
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
        browser_protocol::Event::LoadState { id, state } => {
          // The mapping to a load outcome is policy and lives in
          // browser-core (ADR-0012 phase 1). The console has no load UI,
          // but broker state — and anything reading it — should still know
          // how each load ended.
          self.state.apply_load_state(id, state);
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
        browser_protocol::Event::AuthenticationRequested { id, url, for_proxy } => {
          // Validation already ensured the view is known. Content can only
          // *request* credentials — unlike permissions there is no
          // unbrokered path (auto-filling secrets would be a security hole)
          // — so the user decides via `auth`/`cancel`. The url is
          // page-controlled and never logged.
          if !self.state.request_authentication(id, url, for_proxy) {
            log::debug!("dropped an authentication request for unknown view {id}");
          }
        }
        browser_protocol::Event::DialogRequested {
          id,
          dialog_id,
          kind,
          message,
          default_value,
        } => {
          // Validation already ensured the view is known. Content can only
          // *request* a dialog; the user decides via `dialog`. The page's
          // script stays blocked until the engine answers, so forgetting a
          // request here would strand it — unknown-view drops are a
          // validation concern, not a silent path. Message and default value
          // are content-supplied text and never logged.
          if self.state.request_dialog(id, dialog_id, kind, message, default_value) {
            // Surface the arrival for binaries with no logging backend: the
            // page's script stays blocked until the dialog is answered,
            // which would otherwise read as a frozen tab. Kind only — the
            // dialog's text never rides this buffer.
            self.dialog_reports.push((id, kind));
          } else {
            log::debug!("dropped a dialog request for unknown view {id}");
          }
        }
        browser_protocol::Event::DialogDismissed { id, dialog_id } => {
          // The engine withdrew the dialog itself: its drop semantics
          // already resolved it (alert → acknowledged, confirm/prompt →
          // cancelled), so nothing rides back over the seam. Forget any UI
          // the shell raised for it; a late decision for this id finds
          // nothing held and changes nothing.
          if self.state.resolve_dialog(id, dialog_id).is_none() {
            log::debug!("dropped a dismissal notice for unknown view {id}");
          }
        }
        browser_protocol::Event::ContextMenuOpened { id, menu_id, items } => {
          // Validation already ensured the view is known and both bounds hold.
          // The console has no menu surface beyond stdout: the items are the
          // engine's list for the user, so they render under `pending <id>` —
          // and never ride a log line (labels are engine-authored text).
          let item_count = items.len() as u64;
          if self.state.open_menu(id, menu_id, items) {
            // Surface the arrival: a menu asks for a selection or a dismissal,
            // so silence would leave it invisible. Ids and count only — labels
            // belong to the listing, not to this line.
            self.menu_reports.push((id, menu_id, item_count));
          } else {
            log::debug!("dropped a context-menu open for unknown view {id}");
          }
        }
        browser_protocol::Event::ContextMenuDismissed { id, menu_id } => {
          // The engine withdrew the menu itself: its drop semantics already
          // resolved it ("no selection"), so nothing rides back over the seam.
          // Forget any record the shell raised for it; a late answer for this
          // id finds nothing held and changes nothing.
          if self.state.resolve_menu(id, menu_id).is_none() {
            log::debug!("dropped a menu-dismissal notice for unknown view {id}");
          }
        }
        browser_protocol::Event::NotificationRequested {
          id,
          notification_id,
          title,
          body,
        } => {
          // Validation already ensured the view is known and both strings
          // are bounded. The console has no notification surface beyond
          // stdout: the title and body are the page's message to the user,
          // so they ride the drain like console text — and never a log
          // line (same rule).
          self.notification_pending.push((id, notification_id, title, body));
        }
        browser_protocol::Event::Crashed { id } => {
          // A content-process crash is contained by design (the tab survives
          // in broker state; the session keeps running), but it must not be
          // silent. This crate's binary installs no logging backend, so the
          // crash is also recorded for the REPL to report on stdout (see
          // [`ConsoleShell::take_crashed_tabs`]); the log line serves any
          // consumer that does install one. The tab's load outcome records
          // the crash too (ADR-0012 phase 1); the tab stays listed until the
          // user closes or reopens it.
          log::warn!("view {id} crashed");
          self.crashed_tabs.push(id);
          self.state.mark_crashed(id);
        }
        browser_protocol::Event::ImeContext { id, focused } => {
          // A headless console has no input-method surface to offer, but
          // the transition is still recorded in broker state so every shell
          // keeps the same view of it; the log line serves any consumer
          // that installs a logging backend.
          log::debug!(
            "view {id}: editable element {}",
            if focused { "focused" } else { "blurred" }
          );
          self.state.set_ime_focused(id, focused);
        }
        // Everything else is validated (hostile payloads still dropped
        // above) and then ignored: `FrameReady` and friends describe
        // rendering a console cannot display. The tab list and URLs are the
        // console's whole view of a page.
        _ => {}
      }
    }
    // A dead engine must not go unnoticed — especially here, where the
    // logging backend is absent and a log line would be silent anyway. The
    // latch keeps the report from repeating on every prompt.
    if !self.engine_disconnected && disconnected {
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

  /// Whether any command send has failed since the last call to this
  /// method. The console binary installs no logging backend, so
  /// `send_command`'s warning would go nowhere there: the binary drains
  /// this after each prompt and reports the drop on stdout instead.
  pub fn take_command_drops(&mut self) -> bool {
    std::mem::take(&mut self.commands_dropped)
  }

  /// Drain the engine-reported content-process crashes seen since the last
  /// call to this method, in arrival order. The console binary installs no
  /// logging backend, so `pump_events`' warning would go nowhere there: the
  /// binary drains this after each prompt and reports each crash on stdout
  /// instead. The broker records the crash as the tab's load outcome
  /// (ADR-0012 phase 1); the tab itself survives until the user acts on it.
  pub fn take_crashed_tabs(&mut self) -> Vec<browser_protocol::ViewId> {
    std::mem::take(&mut self.crashed_tabs)
  }

  /// Drain the content console messages seen since the last call to this
  /// method, in arrival order. The console binary installs no logging
  /// backend, so stdout is where page output surfaces: the binary drains
  /// this after each prompt and reports each message there. The broker's
  /// per-tab ring records the same messages for state readers; this buffer
  /// is cleared by the drain, so each report reaches stdout exactly once.
  pub fn take_console_messages(&mut self) -> Vec<(browser_protocol::ViewId, browser_core::ConsoleEntry)> {
    std::mem::take(&mut self.console_pending)
  }

  /// Drain the dialog arrival reports seen since the last call to this
  /// method, in arrival order as `(view, kind)`. The console binary installs
  /// no logging backend, so stdout is where a page raising a dialog must
  /// surface — the page's script blocks until it is answered, and silence
  /// would read as a frozen tab. Cleared by the drain, so each report
  /// reaches stdout exactly once.
  pub fn take_dialog_reports(&mut self) -> Vec<(browser_protocol::ViewId, browser_protocol::DialogKind)> {
    std::mem::take(&mut self.dialog_reports)
  }

  /// Drain the content notifications seen since the last call to this
  /// method, in arrival order as `(view, notification id, title, body)`. The
  /// console binary installs no logging backend, so stdout is where a page's
  /// message to the user surfaces. Cleared by the drain, so each notice
  /// reaches stdout exactly once.
  pub fn take_notifications(&mut self) -> Vec<(browser_protocol::ViewId, u64, String, String)> {
    std::mem::take(&mut self.notification_pending)
  }

  /// Drain the context-menu arrival reports seen since the last call to this
  /// method, in arrival order as `(view, menu id, item count)`. The console
  /// binary
  /// installs no logging backend, so stdout is where a page opening a menu
  /// must surface — it asks for a selection or a dismissal, and silence would
  /// leave it invisible. Cleared by the drain, so each report reaches stdout
  /// exactly once.
  pub fn take_menu_reports(&mut self) -> Vec<(browser_protocol::ViewId, u64, u64)> {
    std::mem::take(&mut self.menu_reports)
  }

  /// The context menu a tab holds open, for the REPL to list and answer.
  /// Labels are engine-authored text (page titles and URLs among them): they
  /// render on stdout where the user decides, and never reach a log line.
  pub fn pending_menu(&self, id: browser_protocol::ViewId) -> Option<browser_core::PendingMenu> {
    self.state.menu(id).cloned()
  }

  /// The user answered a tab's held context menu — an action selection or a
  /// dismissal. Stale ids (nothing held under it) change nothing and return
  /// `false`. An answer that passes rides to the engine over the same seam:
  /// a selection as `Command::ContextMenuAction`, a dismissal as
  /// `Command::ContextMenuDismissed`; only the menu id is ever logged.
  pub fn resolve_menu(
    &mut self,
    id: browser_protocol::ViewId,
    menu_id: u64,
    action: Option<browser_protocol::ContextMenuAction>,
  ) -> bool {
    if self.state.resolve_menu(id, menu_id).is_none() {
      return false;
    }
    let command = match action {
      Some(action) => Command::ContextMenuAction { id, menu_id, action },
      None => Command::ContextMenuDismissed { id, menu_id },
    };
    self.send_command(command);
    true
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

  /// Authentication requests awaiting an answer for a tab, in arrival
  /// order as `(url, for_proxy)`. The REPL numbers the prompts from this.
  pub fn pending_authentications(&self, id: browser_protocol::ViewId) -> Vec<(String, bool)> {
    self
      .state
      .pending_authentications(id)
      .map(|record| (record.url.clone(), record.for_proxy))
      .collect()
  }

  /// The user answered a pending authentication request for a tab: supply
  /// credentials, or cancel with `None`. Returns `false` for a stale answer
  /// (nothing pending), which changes nothing. The decision rides to content
  /// over the same seam: `SupplyCredentials` for an answer,
  /// `CancelAuthentication` otherwise. Neither payload nor url is logged.
  pub fn resolve_authentication(
    &mut self,
    id: browser_protocol::ViewId,
    url: String,
    for_proxy: bool,
    credentials: Option<(String, String)>,
  ) -> bool {
    if !self.state.resolve_authentication(id, &url, for_proxy) {
      return false;
    }
    let command = match credentials {
      Some((username, password)) => Command::SupplyCredentials {
        id,
        url,
        for_proxy,
        username,
        password,
      },
      None => Command::CancelAuthentication { id, url, for_proxy },
    };
    self.send_command(command);
    true
  }

  /// JavaScript dialogs awaiting a decision for a tab, in arrival order.
  /// The REPL numbers the prompts from this. Message and default value are
  /// content-supplied text: they render on stdout where the user asked to
  /// see them, and never reach a log line.
  pub fn pending_dialogs(&self, id: browser_protocol::ViewId) -> Vec<browser_core::PendingDialog> {
    self.state.pending_dialogs(id).cloned().collect()
  }

  /// The user decided a held dialog for a tab: `accepted` is their
  /// Ok/Cancel choice and `text` the prompt entry. Refused (returning
  /// `false`, changing nothing) when the text exceeds the seam's bound —
  /// refused rather than clamped — when the kind cannot express the
  /// decision (cancelling an alert, accepting a prompt without text), or
  /// when nothing is held under the id. A refusal leaves the dialog held so
  /// the caller can correct itself; popping state first would leave shell
  /// and engine disagreeing about what is still pending. A decision that
  /// passes rides to the engine over the same seam as
  /// `Command::DialogDecision`; only the dialog id is ever logged.
  pub fn resolve_dialog(
    &mut self,
    id: browser_protocol::ViewId,
    dialog_id: u64,
    accepted: bool,
    text: Option<String>,
  ) -> bool {
    if let Some(text) = &text
      && !browser_protocol::is_valid_prompt_text(text)
    {
      log::debug!("refused an oversized dialog answer");
      return false;
    }
    // Peek the kind before resolving: validity is judged against what is
    // held, never against what the caller meant to answer.
    let Some(kind) = self
      .state
      .pending_dialogs(id)
      .find(|pending| pending.dialog_id == dialog_id)
      .map(|pending| pending.kind)
    else {
      return false;
    };
    if !browser_protocol::is_valid_dialog_decision(kind, accepted, text.as_deref()) {
      log::debug!("refused a decision its dialog kind cannot express");
      return false;
    }
    // The record was just found and the decision is valid, so resolution
    // cannot miss; the resolved record has no further use here.
    let _ = self.state.resolve_dialog(id, dialog_id);
    self.send_command(Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    });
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

  /// Send a command to the engine, reporting delivery failure instead of
  /// dropping it silently. A dead engine (thread gone or panicked) must not
  /// freeze the session without a trace: every send site funnels through
  /// here so the loss is visible — to the log, and to
  /// [`ConsoleShell::take_command_drops`] for binaries that install no
  /// logging backend. Broker state still updates — the tab exists whether
  /// or not the engine can render it. After [`ConsoleShell::shutdown`]
  /// there is no engine to reach: the command is dropped by design, and a
  /// deliberate end-of-session drop is not a fault to report.
  fn send_command(&mut self, command: Command) {
    let Some(to_engine) = self.to_engine.as_ref() else {
      return;
    };
    if let Err(err) = to_engine.send(command) {
      log::warn!("the engine is unreachable; dropped a command ({err})");
      self.commands_dropped = true;
    }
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
  /// [`Drop`] impl runs this when the shell goes away; the console binary
  /// owns the shell for the whole REPL session, so leaving the prompt (or
  /// its input going away) ends the session without explicit wiring.
  pub fn shutdown(&mut self) {
    // Signal first: closing the channel wakes the worker's select even when
    // it is blocked there, so the join cannot wait on a live loop.
    self.to_engine = None;
    if let Some((worker, stopped)) = self.worker.take() {
      browser_engine_servo::join_worker_bounded(worker, stopped);
    }
  }
}

/// Dropping the shell ends the engine session ([`ConsoleShell::shutdown`]):
/// the worker's teardown is awaited inside this process — bounded, and
/// abandoned loudly if it wedges — instead of racing against, or hanging,
/// its exit.
impl Drop for ConsoleShell {
  fn drop(&mut self) {
    self.shutdown();
  }
}

impl Default for ConsoleShell {
  fn default() -> Self {
    Self::new()
  }
}

/// Format one content console message for stdout: `[tab <id>] console.<level>: <text>`,
/// with the level spelled as the `console.*` method name that produced it
/// (`log`, `debug`, …). The text is page output the user asked to see — it
/// may span lines, and that is fine on stdout; what must never happen is
/// the same text riding a log line, where a logging backend could file it
/// away. Kept here (not in the binary) so its exact shape is testable.
pub fn format_console_message(id: browser_protocol::ViewId, entry: &browser_core::ConsoleEntry) -> String {
  let level = match entry.level {
    browser_protocol::ConsoleLevel::Log => "log",
    browser_protocol::ConsoleLevel::Debug => "debug",
    browser_protocol::ConsoleLevel::Info => "info",
    browser_protocol::ConsoleLevel::Warn => "warn",
    browser_protocol::ConsoleLevel::Error => "error",
    browser_protocol::ConsoleLevel::Trace => "trace",
    browser_protocol::ConsoleLevel::Dir => "dir",
    browser_protocol::ConsoleLevel::Table => "table",
  };
  format!("[tab {id}] console.{level}: {}", entry.text)
}

/// Format one dialog arrival report for stdout: `[tab <id>] content raised
/// a {kind} dialog; ...`, with the kind spelled as the DOM method that
/// raised it. Only the kind and view id ride this surface — the dialog's
/// message is content-supplied text that belongs to the `pending` listing
/// (and its answer), never to an unsolicited notification line. Kept here
/// (not in the binary) so its exact shape is testable.
pub fn format_dialog_report(id: browser_protocol::ViewId, kind: browser_protocol::DialogKind) -> String {
  let kind = match kind {
    browser_protocol::DialogKind::Alert => "alert",
    browser_protocol::DialogKind::Confirm => "confirm",
    browser_protocol::DialogKind::Prompt => "prompt",
  };
  format!("[tab {id}] content raised a {kind} dialog; the page is blocked until it is answered (see `pending {id}`)")
}

/// Format one content notification for stdout: `[tab <id>] notification
/// <notification_id>: <title> — <body>`. The title and body are the page's
/// message to the user — content the user asked to see, like console text —
/// so they ride stdout here and never a log line. Kept here (not in the
/// binary) so its exact shape is testable.
pub fn format_notification(id: browser_protocol::ViewId, notification_id: u64, title: &str, body: &str) -> String {
  format!("[tab {id}] notification {notification_id}: {title} — {body}")
}

/// Format one context-menu arrival report for stdout: `[tab <id>] content
/// opened context menu {menu_id} ({items} items); ...`. The ids and the count
/// ride this line and the labels never do — they belong to `pending <id>`
/// (and `menu <id>`), where the user reads them and decides. Kept here (not
/// in the binary) so its exact shape is testable.
pub fn format_menu_report(id: browser_protocol::ViewId, menu_id: u64, items: u64) -> String {
  format!(
    "[tab {id}] content opened context menu {menu_id} ({items} items); answer with `menu {id} <action>` or dismiss it (see `pending {id}`)"
  )
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
