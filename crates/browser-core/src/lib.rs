//! UI-agnostic browser state and policy. Zero dependencies on UI crates or
//! engine internals. All security decisions live here (or are enforced by
//! the sandbox layer); shells only present and forward.

use browser_config::{FeatureConfig, keys};
use browser_protocol::{ConsoleLevel, ContextMenuItem, DialogKind, LoadState, Permission, PlaybackState, ViewId};
use std::collections::{HashMap, HashSet, VecDeque};

pub mod address;

/// Machine key of the brokered-permissions toggle, referenced from the
/// centralized key table in `browser-config` so it cannot drift from the
/// declaration.
const BROKERED_PERMISSIONS_KEY: &str = keys::BROKERED_PERMISSIONS;

#[derive(Debug, Default)]
pub struct BrowserState {
  tabs: HashMap<ViewId, Tab>,
  next_view_id: ViewId,
  /// One explicit state per (tab, permission) — ADR-0012 phase 2 replaced
  /// the separate grants/pending collections with this single record set.
  /// Absence of a record means *not requested*: either never asked or
  /// denied away (denial leaves no trace). Only the broker writes these;
  /// shells read through `held_permissions` / `pending_permissions`.
  permissions: HashMap<ViewId, Vec<PermissionRecord>>,
  /// Authentication requests awaiting an answer, keyed by tab like
  /// permissions. Unlike permissions this collection has no unbrokered
  /// path: credentials are secrets and auto-filling them without asking
  /// would be a security hole, so `permissions.brokered` deliberately
  /// does not affect it.
  authentications: HashMap<ViewId, Vec<PendingAuthentication>>,
  /// JavaScript dialogs a tab holds awaiting an answer, keyed by tab like
  /// permissions and authentications. Unlike either there is no dedup key:
  /// every `alert`/`confirm`/`prompt` call is its own record, correlated by
  /// the engine-assigned dialog id. The adapter bounds how many it holds per
  /// view, so this collection cannot grow without limit.
  dialogs: HashMap<ViewId, Vec<PendingDialog>>,
  /// The context menu a tab holds open, if any. At most one per tab: Servo
  /// replaces an open menu with the newest one, so a second `open` for the
  /// same tab supersedes the first (the engine withdraws the old control and
  /// reports the replacement). Correlated by the engine-assigned menu id.
  menus: HashMap<ViewId, PendingMenu>,
  /// Tabs whose content has a focused editable element (engine-reported
  /// through the input-method control seam): shells use this to decide
  /// whether to offer the OS input method for a view. A set, not per-tab
  /// state — there is nothing to correlate beyond the tab id.
  ime_focused: HashSet<ViewId>,
  config: FeatureConfig,
}

/// Allocate the next view id, failing loudly if the id space is exhausted.
///
/// Plain `+= 1` would wrap silently in release builds, recycling an id that
/// may still be in use — and a recycled id would inherit another tab's
/// permissions. Debug builds panic with an unhelpful "overflow" message.
/// `checked_add` makes the invariant explicit and the failure legible.
/// Unreachable in practice (2^64 ids), but the never-reuse guarantee must
/// not depend on the profile.
fn alloc_view_id(current: ViewId) -> ViewId {
  match current.checked_add(1) {
    Some(next) => next,
    None => panic!("ViewId space exhausted: cannot allocate another tab id"),
  }
}

#[derive(Debug)]
pub struct Tab {
  pub id: ViewId,
  pub url: String,
  pub title: String,
  /// The load outcome recorded from validated engine events (ADR-0012
  /// phase 1). Shells render this instead of inferring health from frame
  /// presence, and a crashed tab is visible in broker state, not just in
  /// logs. See [`LoadOutcome`].
  pub load: LoadOutcome,
  /// Media session state reported by the tab's content, if any: `None`
  /// until the page sets `navigator.mediaSession` state or a media element
  /// reports a title. See [`MediaState`].
  pub media: Option<MediaState>,
  /// Console messages reported by the tab's content, oldest first, capped
  /// at [`MAX_CONSOLE_MESSAGES`] (the oldest entry is evicted past the
  /// cap). Records in arrival order across navigations — like a browser
  /// console with "preserve log" on, the tab's output outlives its pages —
  /// and bounded so a page printing in a loop cannot grow broker memory.
  /// The text is content-supplied and may carry secrets: present it only
  /// where the user asked for console output, never in logs. See
  /// [`ConsoleEntry`] and [`BrowserState::apply_console_message`].
  pub console: VecDeque<ConsoleEntry>,
  /// Pending http retry from address-bar scheme inference: set when a
  /// bare-host navigation (which loads https first) starts, consumed when
  /// that load fails — see [`BrowserState::take_http_fallback`]. Dropped
  /// with the tab; the resolution itself lives in [`crate::address`].
  pub scheme_fallback: Option<String>,
  /// Session-history step availability for back/forward controls, as
  /// reported by the engine via `Event::HistoryState`. New tabs start with
  /// both false — no steps until the history says otherwise.
  pub can_go_back: bool,
  pub can_go_forward: bool,
  /// The view's status text (`window.status`, link hover), as reported by
  /// the engine via `Event::StatusTextChanged`. Empty means the page set
  /// no status text. Content-supplied: present it only where the user
  /// asked, never in logs.
  pub status_text: String,
  /// Whether the view is fullscreen, as reported by the engine via
  /// `Event::FullscreenChanged`. False is the rest state; new tabs start
  /// windowed.
  pub fullscreen: bool,
}

/// The load outcome a tab has reached, as recorded in broker state
/// (ADR-0012 phase 1). This is the policy-level result shells present;
/// the protocol's [`LoadState`] is the wire event it is derived from.
/// The mapping lives here because it is policy: shells forward validated
/// events, they do not interpret them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadOutcome {
  /// The load has started or is progressing; no outcome yet. A new tab
  /// starts here: it is created with a URL to load, and the engine's
  /// first event reports what happened.
  Loading,
  /// The load completed; the page is ready.
  Ready,
  /// The engine reported the load failed.
  Failed,
  /// The view's content crashed. The tab survives in broker state — the
  /// session keeps running, and the user decides whether to close or
  /// reopen it.
  Crashed,
}

/// The media session state a tab's content last reported, accumulated from
/// the protocol's media events (`Event::MediaMetadata`,
/// `Event::MediaPlaybackState`). Metadata and playback state arrive as
/// separate events and either can arrive first, so the fields fill
/// independently. Shells present this; the broker only applies validated
/// updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaState {
  pub title: String,
  pub artist: String,
  pub album: String,
  /// [`PlaybackState::None`] (the W3C "none": the page does not say) until
  /// content reports otherwise.
  pub playback: PlaybackState,
}

impl Default for MediaState {
  fn default() -> Self {
    Self {
      title: String::new(),
      artist: String::new(),
      album: String::new(),
      playback: PlaybackState::None,
    }
  }
}

/// How many console messages one tab keeps before the oldest is evicted.
/// Bounded like the engine's event queue (ADR-0005) but per tab and much
/// larger: a busy page should keep a useful recent history, while a hostile
/// or buggy print loop cannot grow broker memory without limit. The cap is
/// entries, not bytes — the per-message size ceiling is the sandbox's
/// `max_string`, enforced before messages ever reach this ring.
pub const MAX_CONSOLE_MESSAGES: usize = 256;

/// One console message recorded from a tab's content (`console.log` and
/// friends). Shells present the broker's ring where a console surface is
/// wanted; the text is content-supplied and may carry anything the page
/// printed, so it must never be logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleEntry {
  pub level: ConsoleLevel,
  pub text: String,
}

/// The lifecycle state of one permission on one tab (ADR-0012 phase 2).
/// There is no `NotRequested` variant: a permission with no record in the
/// broker was never requested — or its request was denied, and denial
/// leaves no trace — which is the same state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionState {
  /// Content asked; the decision awaits the user (the prompt renders from
  /// this state).
  Requested,
  /// The grant is recorded: either the user's `allow` decision or an
  /// unbrokered session's direct record (the declared downgrade).
  Granted,
}

/// One tab's record for one permission. Records live in creation order —
/// a plain `Vec`, not a map — because both read views (grants and pending
/// prompts) render in that order, and a tab holds at most one record per
/// `Permission` variant.
#[derive(Debug, Clone, Copy)]
struct PermissionRecord {
  permission: Permission,
  state: PermissionState,
}

/// One authentication request a tab holds: credentials are awaited at this
/// url (or its proxy), pending the user's answer. Unlike permission records
/// there is no post-answer state — once the request is answered (credentials
/// supplied) or cancelled, the record is gone; a fresh request for the same
/// key arrives as a new event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAuthentication {
  pub url: String,
  pub for_proxy: bool,
}

/// One JavaScript dialog a tab holds awaiting the user's decision: an
/// `alert`, `confirm`, or `prompt` raised by content. The engine holds the
/// dialog itself until answered; this record lets the shell present it and
/// resolve it, correlated by the engine-assigned `dialog_id` (meaningful
/// only alongside its view id). The message and default value are
/// content-supplied text and may carry anything the page put there — never
/// log them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDialog {
  pub dialog_id: u64,
  pub kind: DialogKind,
  pub message: String,
  pub default_value: String,
}

/// One context menu a tab holds open: the engine's item list, awaiting the
/// user's selection (or a dismissal). At most one per tab — Servo replaces
/// an open menu with the newest — correlated by the engine-assigned
/// `menu_id` (meaningful only alongside its view id). Labels are
/// engine-authored text (page titles and URLs among them) and may carry
/// anything: present them in the menu UI, never in logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMenu {
  pub menu_id: u64,
  pub items: Vec<ContextMenuItem>,
}

impl BrowserState {
  pub fn new() -> Self {
    Self::default()
  }

  /// The feature configuration in effect for this session.
  pub fn config(&self) -> &FeatureConfig {
    &self.config
  }

  /// Mutable config handle, for the settings UI to apply user changes.
  pub fn config_mut(&mut self) -> &mut FeatureConfig {
    &mut self.config
  }

  pub fn new_tab(&mut self, url: String) -> ViewId {
    let id = self.next_view_id;
    self.next_view_id = alloc_view_id(self.next_view_id);
    self.tabs.insert(
      id,
      Tab {
        id,
        url,
        title: String::new(),
        load: LoadOutcome::Loading,
        media: None,
        console: VecDeque::new(),
        scheme_fallback: None,
        can_go_back: false,
        can_go_forward: false,
        status_text: String::new(),
        fullscreen: false,
      },
    );
    id
  }

  pub fn close_tab(&mut self, id: ViewId) {
    self.tabs.remove(&id);
    self.permissions.remove(&id);
    self.authentications.remove(&id);
    self.dialogs.remove(&id);
    self.menus.remove(&id);
    self.ime_focused.remove(&id);
  }

  /// Read-only tab lookup. Shells render from this; they never mutate
  /// authoritative state.
  pub fn tab(&self, id: ViewId) -> Option<&Tab> {
    self.tabs.get(&id)
  }

  /// Every known view id, unordered. Shells that render a tab bar sort or
  /// present these; the broker owns ordering semantics, not the shell.
  pub fn tab_ids(&self) -> impl Iterator<Item = &ViewId> {
    self.tabs.keys()
  }

  /// Mutable tab handle, for the broker to apply validated engine events.
  pub fn tab_mut(&mut self, id: ViewId) -> Option<&mut Tab> {
    self.tabs.get_mut(&id)
  }

  /// Whether the broker knows about this view. Used to reject events from
  /// content that reference a tab it was never given.
  pub fn has_tab(&self, id: ViewId) -> bool {
    self.tabs.contains_key(&id)
  }

  /// Record the outcome of a validated load-state event (ADR-0012 phase
  /// 1). The wire state maps to an outcome here, in the policy crate:
  /// `Started` and `Progress` mean loading, `Complete` means ready,
  /// `Failed` means failed.
  ///
  /// Returns `false` for an unknown tab: engine events are only ever
  /// applied to views this broker issued. Validation usually drops
  /// unknown-view events before the shells get here, so `false` is a
  /// structural rejection — a tab closed in between, or a caller that
  /// skipped validation — and the caller simply ignores it.
  pub fn apply_load_state(&mut self, id: ViewId, state: LoadState) -> bool {
    let Some(tab) = self.tabs.get_mut(&id) else {
      return false;
    };
    tab.load = match state {
      LoadState::Started | LoadState::Progress(_) => LoadOutcome::Loading,
      LoadState::Complete => LoadOutcome::Ready,
      LoadState::Failed => LoadOutcome::Failed,
    };
    true
  }

  /// Record that a tab's content crashed (ADR-0012 phase 1): the outcome
  /// becomes [`LoadOutcome::Crashed`], but the tab itself survives — the
  /// session keeps running and the user decides what to do next. Returns
  /// `false` for an unknown tab, like [`BrowserState::apply_load_state`].
  pub fn mark_crashed(&mut self, id: ViewId) -> bool {
    let Some(tab) = self.tabs.get_mut(&id) else {
      return false;
    };
    tab.load = LoadOutcome::Crashed;
    true
  }

  /// Record a validated console message on a tab's bounded ring
  /// ([`Tab::console`]). The ring evicts the oldest entry past
  /// [`MAX_CONSOLE_MESSAGES`], so a page printing in a loop keeps a useful
  /// recent history without growing broker memory. The text arrives
  /// already validated (bounded by the sandbox ceiling); this only bounds
  /// the count.
  ///
  /// Returns `false` for an unknown tab: like the other apply methods, this
  /// is a structural rejection — a tab closed in between, or a caller that
  /// skipped validation — and the message is simply dropped.
  pub fn apply_console_message(&mut self, id: ViewId, level: ConsoleLevel, text: String) -> bool {
    let Some(tab) = self.tabs.get_mut(&id) else {
      return false;
    };
    if tab.console.len() >= MAX_CONSOLE_MESSAGES {
      tab.console.pop_front();
    }
    tab.console.push_back(ConsoleEntry { level, text });
    true
  }

  /// Record or clear a tab's pending http fallback (address-bar scheme
  /// inference). `Some(url)` arms the one-shot retry for the load the tab
  /// is starting; `None` clears any pending fallback — callers set this
  /// after every successful navigation so a retry inferred for one
  /// address can never fire for a later one. Returns `false` for an
  /// unknown tab.
  pub fn set_scheme_fallback(&mut self, id: ViewId, url: Option<String>) -> bool {
    let Some(tab) = self.tabs.get_mut(&id) else {
      return false;
    };
    tab.scheme_fallback = url;
    true
  }

  /// Consume a tab's pending http fallback so the caller can retry the
  /// failed load over http. Taking is destructive: a fallback fires at
  /// most once per navigation, so a failed retry cannot loop.
  /// `network.https_only` is checked here, at fire time — enabling it
  /// mid-session suppresses fallbacks armed before the toggle, and the
  /// suppressed value is dropped rather than returned. Returns `None`
  /// when nothing is pending or the feature is on.
  pub fn take_http_fallback(&mut self, id: ViewId) -> Option<String> {
    let pending = self.tabs.get_mut(&id)?.scheme_fallback.take()?;
    if self.config.is_enabled(keys::HTTPS_ONLY) {
      log::debug!("tab {id}: dropping pending http fallback (network.https_only is on)");
      return None;
    }
    Some(pending)
  }

  /// Permission broker: content can only *request*; the shell asks the user;
  /// only the broker records the grant, then notifies content.
  ///
  /// Every (tab, permission) pair is one explicit state machine
  /// (ADR-0012 phase 2): not requested (no record) → requested → granted.
  /// This method is the *grant* transition: not requested → granted
  /// records a new grant; requested → granted supersedes the pending
  /// prompt — a held capability must not also sit in the decision queue.
  ///
  /// Returns `false` for an unknown tab or a permission already held, in
  /// either mode — the return value reports whether a new grant was
  /// recorded. The tab itself is not created on demand, so content cannot
  /// mint grants by naming a view id it has not been given.
  ///
  /// The `permissions.brokered` toggle does not change this transition —
  /// grants are recorded identically in either mode; it only changes log
  /// verbosity (`log_grant` warns on downgrade). Disabling brokering is a
  /// deliberate security downgrade, not a compatibility fix.
  pub fn grant_permission(&mut self, id: ViewId, permission: Permission) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    // One contract for both modes: a repeated grant of an already-held
    // permission changes nothing and reports `false` even with brokering
    // off, so callers never have to know which mode recorded the grant.
    if self.record_state(id, permission) == Some(PermissionState::Granted) {
      return false;
    }
    self.log_grant(id, permission);
    self.set_state(id, permission, PermissionState::Granted);
    true
  }

  pub fn has_permission(&self, id: ViewId, permission: &Permission) -> bool {
    self.record_state(id, *permission) == Some(PermissionState::Granted)
  }

  /// The grants a tab holds, in the order the tab's permission records were
  /// created (request or grant). Shells and diagnostics read this; only the
  /// broker writes it.
  pub fn held_permissions(&self, id: ViewId) -> impl Iterator<Item = &Permission> {
    // `Option::into_iter().flatten()` yields the records or nothing — one
    // iterator type for both cases, unlike a match over two iterator kinds.
    self
      .permissions
      .get(&id)
      .into_iter()
      .flatten()
      .filter(|record| record.state == PermissionState::Granted)
      .map(|record| &record.permission)
  }

  /// Content has requested a permission. Brokered sessions take the
  /// *request* transition — not requested → requested — until the user
  /// decides (ADR-0006: neither content nor a driver ever grants itself);
  /// unbrokered sessions — the declared downgrade — take the grant
  /// transition directly, matching `grant_permission`. An unbrokered grant
  /// also supersedes a request recorded before the toggle, so a decision
  /// on that stale prompt reports as stale instead of touching a
  /// capability already held.
  ///
  /// Returns `false` for an unknown tab: content cannot mint request state
  /// by naming a view id it was not given. A request that is already
  /// requested or already granted is accepted without a second prompt.
  pub fn request_permission(&mut self, id: ViewId, permission: Permission) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    if !self.config.is_enabled(BROKERED_PERMISSIONS_KEY) {
      // The declared downgrade records the grant directly. The warning is
      // unconditional — a silent downgrade of a security boundary must stay
      // visible in diagnostics — and the grant supersedes any request
      // recorded before the toggle: brokering may have been on when it
      // arrived, and leaving that record would let a decision on the stale
      // prompt revoke (or re-grant) state that is no longer pending.
      self.log_grant(id, permission);
      if self.record_state(id, permission) != Some(PermissionState::Granted) {
        self.set_state(id, permission, PermissionState::Granted);
      }
      return true;
    }
    // Already held: nothing to ask — no prompt for a granted capability.
    if self.record_state(id, permission) == Some(PermissionState::Granted) {
      return true;
    }
    // Not requested → requested prompts; an already-requested record is
    // overwritten in place, so a repeat request never re-prompts nor
    // accumulates duplicates.
    self.set_state(id, permission, PermissionState::Requested);
    true
  }

  /// Permissions requested for a tab but not yet decided, in arrival
  /// order. Shells render the user prompt from this.
  pub fn pending_permissions(&self, id: ViewId) -> impl Iterator<Item = &Permission> {
    self
      .permissions
      .get(&id)
      .into_iter()
      .flatten()
      .filter(|record| record.state == PermissionState::Requested)
      .map(|record| &record.permission)
  }

  /// The user decided a requested permission: the *decision* transitions.
  /// `allow` takes requested → granted through the brokered record path;
  /// denial removes the record entirely — denial leaves no trace
  /// (ADR-0012), so the permission can be requested again and re-prompts.
  /// Returns `false` when nothing was live to decide (never requested,
  /// already granted, or an unknown view) — a decision is only meaningful
  /// for a live request.
  pub fn resolve_permission(&mut self, id: ViewId, permission: Permission, allow: bool) -> bool {
    if self.record_state(id, permission) != Some(PermissionState::Requested) {
      return false;
    }
    if allow {
      self.log_grant(id, permission);
      self.set_state(id, permission, PermissionState::Granted);
    } else {
      self.remove_record(id, permission);
    }
    true
  }

  /// The lifecycle state of one (tab, permission) pair: `None` when the
  /// tab has no record — never requested, or denied away (denial leaves no
  /// trace).
  fn record_state(&self, id: ViewId, permission: Permission) -> Option<PermissionState> {
    self
      .permissions
      .get(&id)
      .and_then(|records| records.iter().find(|record| record.permission == permission))
      .map(|record| record.state)
  }

  /// Set the (tab, permission) record's state, creating the record when the
  /// tab has none yet and keeping its place when it exists. Callers have
  /// established the tab exists and checked the transition's
  /// preconditions.
  fn set_state(&mut self, id: ViewId, permission: Permission, state: PermissionState) {
    let records = self.permissions.entry(id).or_default();
    match records.iter_mut().find(|record| record.permission == permission) {
      Some(record) => record.state = state,
      None => records.push(PermissionRecord { permission, state }),
    }
  }

  /// Remove one permission's record from a tab, dropping the tab's entry
  /// entirely when no records remain.
  fn remove_record(&mut self, id: ViewId, permission: Permission) {
    let empty = match self.permissions.get_mut(&id) {
      Some(records) => {
        records.retain(|record| record.permission != permission);
        records.is_empty()
      }
      None => false,
    };
    if empty {
      self.permissions.remove(&id);
    }
  }

  /// Log a grant being recorded, flagging the degraded posture when
  /// brokering is off. Never log the requesting content's identity or any
  /// page data; the tab id and permission kind are enough — grants are
  /// sparse, security-relevant state transitions, worth one line each.
  fn log_grant(&self, id: ViewId, permission: Permission) {
    if !self.config.is_enabled(BROKERED_PERMISSIONS_KEY) {
      // A silent downgrade of a security boundary must be visible.
      log::warn!("granting {permission:?} to tab {id} without brokering (permissions.brokered is off)");
    } else {
      log::info!("granting {permission:?} to tab {id}");
    }
  }

  /// Content needs credentials for HTTP authentication. Unlike permissions
  /// this always brokers: `permissions.brokered` is deliberately absent —
  /// auto-filling credentials without asking would be a security hole, so
  /// there is no unbrokered path for secrets. Returns `false` for an
  /// unknown tab (content cannot mint request state by naming a view id it
  /// was not given); a repeat request for the same (url, proxy) pair is
  /// accepted without a second prompt — one answer responds to every held
  /// request under that key.
  pub fn request_authentication(&mut self, id: ViewId, url: String, for_proxy: bool) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    let pending = self.authentications.entry(id).or_default();
    if !pending
      .iter()
      .any(|record| record.url == url && record.for_proxy == for_proxy)
    {
      pending.push(PendingAuthentication { url, for_proxy });
    }
    true
  }

  /// Authentication requests awaiting an answer for a tab, in arrival
  /// order. Shells number the prompts from this (position + 1); each
  /// record's url is what [`Self::resolve_authentication`] answers with.
  pub fn pending_authentications(&self, id: ViewId) -> impl Iterator<Item = &PendingAuthentication> {
    self.authentications.get(&id).into_iter().flatten()
  }

  /// The user answered a held authentication request: supplying credentials
  /// or cancelling both remove the record — there is no post-answer state.
  /// Returns `false` when nothing was live to answer (stale url, wrong
  /// proxy flag, or an unknown view) — an answer is only meaningful for a
  /// live request.
  pub fn resolve_authentication(&mut self, id: ViewId, url: &str, for_proxy: bool) -> bool {
    let removed = match self.authentications.get_mut(&id) {
      Some(records) => {
        let count = records.len();
        records.retain(|pending| pending.url != url || pending.for_proxy != for_proxy);
        records.len() != count
      }
      None => false,
    };
    if removed {
      // Drop the tab's entry when nothing is pending any more; the borrow
      // above has ended, so removing here is sound.
      let empty = self.authentications.get(&id).is_some_and(|records| records.is_empty());
      if empty {
        self.authentications.remove(&id);
      }
    }
    removed
  }

  /// Record a held JavaScript dialog from a validated engine event. Every
  /// call is its own record — there is no dedup key, because each
  /// `alert`/`confirm`/`prompt` invocation is a distinct dialog with its own
  /// engine-assigned id. Returns `false` for an unknown tab (content cannot
  /// mint held state by naming a view id it was not given); the caller has
  /// already passed sandbox validation, so the payload sizes are bounded.
  pub fn request_dialog(
    &mut self,
    id: ViewId,
    dialog_id: u64,
    kind: DialogKind,
    message: String,
    default_value: String,
  ) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    self.dialogs.entry(id).or_default().push(PendingDialog {
      dialog_id,
      kind,
      message,
      default_value,
    });
    true
  }

  /// JavaScript dialogs awaiting a decision for a tab, in arrival order.
  /// Shells render a prompt per record and answer with the same
  /// `dialog_id`.
  pub fn pending_dialogs(&self, id: ViewId) -> impl Iterator<Item = &PendingDialog> {
    self.dialogs.get(&id).into_iter().flatten()
  }

  /// The user answered (or withdrew) a held dialog: both remove the record —
  /// there is no post-answer state. Returns the resolved record so the
  /// caller can tell what was live, or `None` when nothing was held (stale
  /// id, dismissed dialog, or unknown view) — a decision is only meaningful
  /// for a dialog this broker still holds.
  pub fn resolve_dialog(&mut self, id: ViewId, dialog_id: u64) -> Option<PendingDialog> {
    let resolved = {
      let records = self.dialogs.get_mut(&id)?;
      let index = records.iter().position(|pending| pending.dialog_id == dialog_id)?;
      records.remove(index)
    };
    // Drop the tab's entry when nothing is pending any more; the borrow
    // above ended with its block, so removing here is sound.
    let empty = self.dialogs.get(&id).is_some_and(Vec::is_empty);
    if empty {
      self.dialogs.remove(&id);
    }
    Some(resolved)
  }

  /// Record the context menu a tab holds open, from a validated engine
  /// event. A second open for the same tab supersedes the first — Servo
  /// replaces an open menu with the newest one, so keeping both would let a
  /// stale menu's answer act on a control the engine no longer holds.
  /// Returns `false` for an unknown tab (content cannot mint held state by
  /// naming a view id it was not given); validation has already bounded the
  /// item count and label sizes.
  pub fn open_menu(&mut self, id: ViewId, menu_id: u64, items: Vec<ContextMenuItem>) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    self.menus.insert(id, PendingMenu { menu_id, items });
    true
  }

  /// The context menu a tab holds open, for the shell to draw.
  pub fn menu(&self, id: ViewId) -> Option<&PendingMenu> {
    self.menus.get(&id)
  }

  /// Resolve the tab's held menu — by the user's selection or a dismissal:
  /// either removes the record (there is no post-menu state). Returns the
  /// resolved menu so the caller can tell what was live, or `None` when
  /// nothing matched (stale id, dismissed menu, or unknown view) — an
  /// answer is only meaningful for a menu this broker still holds.
  pub fn resolve_menu(&mut self, id: ViewId, menu_id: u64) -> Option<PendingMenu> {
    let held = self.menus.get(&id)?;
    if held.menu_id != menu_id {
      return None;
    }
    self.menus.remove(&id)
  }

  /// Record whether a tab's content has a focused editable element: the
  /// engine announces the transition when Servo shows or hides the input-
  /// method control for the view. Shells read [`BrowserState::ime_focused`]
  /// to decide whether to offer the OS input method for the selected view.
  /// Returns `false` for an unknown tab (content cannot mint focus state by
  /// naming a view id it was not given — the same structural rejection as
  /// [`BrowserState::request_dialog`]); validation usually drops
  /// unknown-view events before the shells get here.
  pub fn set_ime_focused(&mut self, id: ViewId, focused: bool) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    if focused {
      self.ime_focused.insert(id);
    } else {
      self.ime_focused.remove(&id);
    }
    true
  }

  /// Whether a tab's content has a focused editable element.
  pub fn ime_focused(&self, id: ViewId) -> bool {
    self.ime_focused.contains(&id)
  }
}

// ADR-0013 deductive proofs for the permission FSM. Compiled only by
// `cargo verus verify`, which sets cfg(verus_only); rustfmt::skip because
// the spec syntax (@, ==>) breaks rustfmt's lexer.
#[cfg(verus_only)]
#[rustfmt::skip]
mod proofs;

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
