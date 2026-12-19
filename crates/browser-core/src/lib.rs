//! UI-agnostic browser state and policy. Zero dependencies on UI crates or
//! engine internals. All security decisions live here (or are enforced by
//! the sandbox layer); shells only present and forward.

use browser_config::{FeatureConfig, keys};
use browser_protocol::{Permission, PlaybackState, ViewId};
use std::collections::HashMap;

/// Machine key of the brokered-permissions toggle, referenced from the
/// centralized key table in `browser-config` so it cannot drift from the
/// declaration.
const BROKERED_PERMISSIONS_KEY: &str = keys::BROKERED_PERMISSIONS;

#[derive(Debug, Default)]
pub struct BrowserState {
  tabs: HashMap<ViewId, Tab>,
  next_view_id: ViewId,
  /// Per-tab permission grants. Empty means denied; only the broker sets these.
  permissions: HashMap<ViewId, Vec<Permission>>,
  /// Per-tab permission requests awaiting the user's decision. Content can
  /// only request; the broker records the outcome (ADR-0006).
  pending: HashMap<ViewId, Vec<Permission>>,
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
  /// Media session state reported by the tab's content, if any: `None`
  /// until the page sets `navigator.mediaSession` state or a media element
  /// reports a title. See [`MediaState`].
  pub media: Option<MediaState>,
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
        media: None,
      },
    );
    id
  }

  pub fn close_tab(&mut self, id: ViewId) {
    self.tabs.remove(&id);
    self.permissions.remove(&id);
    self.pending.remove(&id);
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

  /// Permission broker: content can only *request*; the shell asks the user;
  /// only the broker records the grant, then notifies content.
  ///
  /// Returns `false` for an unknown tab or a permission already held; the
  /// tab itself is not created on demand, so content cannot mint grants
  /// by naming a view id it has not been given.
  ///
  /// When `permissions.brokered` is off, grants are recorded directly without
  /// the brokered path. Disabling it is a deliberate security downgrade, not
  /// a compatibility fix.
  pub fn grant_permission(&mut self, id: ViewId, permission: Permission) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    if !self.config.is_enabled(BROKERED_PERMISSIONS_KEY) {
      // Unbrokered: record the grant so callers still observe it, but
      // flag the degraded posture. Log it: a silent downgrade of a
      // security boundary must be visible in diagnostics. Dedupe like the
      // brokered path below: a repeated request must not accumulate
      // duplicate grants.
      log::warn!("granting {permission:?} to tab {id} without brokering (permissions.brokered is off)");
      let grants = self.permissions.entry(id).or_default();
      if !grants.contains(&permission) {
        grants.push(permission);
      }
      return true;
    }
    let grants = self.permissions.entry(id).or_default();
    if grants.contains(&permission) {
      return false;
    }
    // Permission grants are sparse, security-relevant state transitions —
    // worth one line each. Never log the requesting content's identity or
    // any page data; the tab id and permission kind are enough.
    log::info!("granting {permission:?} to tab {id}");
    grants.push(permission);
    true
  }

  pub fn has_permission(&self, id: ViewId, permission: &Permission) -> bool {
    self.permissions.get(&id).is_some_and(|g| g.contains(permission))
  }

  /// The grants a tab holds, in arrival order. Shells and diagnostics read
  /// this; only the broker writes it.
  pub fn held_permissions(&self, id: ViewId) -> impl Iterator<Item = &Permission> {
    match self.permissions.get(&id) {
      Some(grants) => grants.iter(),
      None => [].iter(),
    }
  }

  /// Content has requested a permission. Brokered sessions record the
  /// request as pending until the user decides (ADR-0006: neither content
  /// nor a driver ever grants itself); unbrokered sessions — the declared
  /// downgrade — record the grant directly, matching `grant_permission`.
  ///
  /// Returns `false` for an unknown tab: content cannot mint pending state
  /// by naming a view id it was not given. A request that is already
  /// pending or already granted is accepted without a second prompt.
  pub fn request_permission(&mut self, id: ViewId, permission: Permission) -> bool {
    if !self.tabs.contains_key(&id) {
      return false;
    }
    if !self.config.is_enabled(BROKERED_PERMISSIONS_KEY) {
      // Dedupe like the brokered path below: a repeated request must not
      // accumulate duplicate grants.
      log::warn!("granting {permission:?} to tab {id} without brokering (permissions.brokered is off)");
      let grants = self.permissions.entry(id).or_default();
      if !grants.contains(&permission) {
        grants.push(permission);
      }
      return true;
    }
    if self
      .permissions
      .get(&id)
      .is_some_and(|grants| grants.contains(&permission))
    {
      return true; // already held: nothing to ask
    }
    let pending = self.pending.entry(id).or_default();
    if !pending.contains(&permission) {
      pending.push(permission);
    }
    true
  }

  /// Permissions requested for a tab but not yet decided, in arrival
  /// order. Shells render the user prompt from this.
  pub fn pending_permissions(&self, id: ViewId) -> impl Iterator<Item = &Permission> {
    match self.pending.get(&id) {
      Some(pending) => pending.iter(),
      None => [].iter(),
    }
  }

  /// The user decided a pending request. `allow` records the grant through
  /// the brokered path; denial only clears the request. Returns `false`
  /// when nothing was pending (stale prompt, already decided, or an
  /// unknown view) — a decision is only meaningful for a live request.
  pub fn resolve_permission(&mut self, id: ViewId, permission: Permission, allow: bool) -> bool {
    let Some(pending) = self.pending.get_mut(&id) else {
      return false;
    };
    if !pending.contains(&permission) {
      return false;
    }
    pending.retain(|p| *p != permission);
    if pending.is_empty() {
      self.pending.remove(&id);
    }
    if allow {
      self.grant_permission(id, permission);
    }
    true
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;
  use browser_config::FeatureConfig;

  #[test]
  fn grants_are_idempotent_and_scoped_per_tab() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    let b = state.new_tab("https://b.example".into());
    assert!(state.grant_permission(a, Permission::Geolocation));
    assert!(!state.grant_permission(a, Permission::Geolocation));
    assert!(!state.has_permission(b, &Permission::Geolocation));
  }

  #[test]
  fn cannot_grant_to_an_unknown_tab() {
    let mut state = BrowserState::default();
    assert!(!state.grant_permission(404, Permission::Camera));
    assert!(!state.has_permission(404, &Permission::Camera));
  }

  #[test]
  fn closing_a_tab_revokes_its_grants() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.grant_permission(a, Permission::Microphone);
    state.close_tab(a);
    assert!(!state.has_tab(a));
    assert!(!state.has_permission(a, &Permission::Microphone));
  }

  #[test]
  fn distinct_permissions_coexist_on_one_tab() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    assert!(state.grant_permission(a, Permission::Camera));
    assert!(state.grant_permission(a, Permission::Microphone));
    assert!(state.has_permission(a, &Permission::Camera));
    assert!(state.has_permission(a, &Permission::Microphone));
  }

  /// Brokered grants are idempotent; the unbrokered path is not, which is
  /// exactly the regression a user opts into when they disable it.
  #[test]
  fn disabling_brokered_permissions_allows_duplicate_grants() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());

    assert!(state.config().is_enabled(BROKERED_PERMISSIONS_KEY));
    assert!(state.grant_permission(a, Permission::Camera));
    assert!(!state.grant_permission(a, Permission::Camera));

    state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
    assert!(state.grant_permission(a, Permission::Camera));
  }

  /// Even with brokering off, an unknown tab must not become grantable.
  #[test]
  fn disabling_brokered_permissions_does_not_create_tabs() {
    let mut state = BrowserState::default();
    state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
    assert!(!state.grant_permission(404, Permission::Camera));
  }

  #[test]
  fn new_constructs_an_empty_state() {
    let state = BrowserState::new();
    assert!(!state.has_tab(0));
    assert_eq!(state.config(), &FeatureConfig::with_defaults());
  }

  #[test]
  fn tab_mut_edits_in_place_and_reports_unknown_ids() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());

    {
      let tab = state.tab_mut(a).expect("tab present");
      tab.title = "A".into();
      tab.url = "https://a.example/final".into();
    }
    let tab = state.tab(a).expect("tab present");
    assert_eq!(tab.title, "A");
    assert_eq!(tab.url, "https://a.example/final");
    assert!(state.tab_mut(999).is_none());
  }

  /// The exhaustion path fails loudly rather than wrapping into a reused id.
  #[test]
  #[should_panic(expected = "ViewId space exhausted")]
  fn id_exhaustion_panics_instead_of_wrapping() {
    alloc_view_id(ViewId::MAX);
  }

  /// Ids must never be reused: a recycled id would let a new tab inherit
  /// another tab's permissions.
  #[test]
  fn view_ids_are_never_reused() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    let b = state.new_tab("https://b.example".into());
    assert_ne!(a, b);

    state.close_tab(a);
    let c = state.new_tab("https://c.example".into());
    assert_ne!(c, a, "id {a} was recycled");
    assert_ne!(c, b);
  }

  #[test]
  fn closing_an_unknown_tab_is_a_no_op() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.close_tab(999);
    assert!(state.has_tab(a));
  }

  #[test]
  fn has_permission_is_false_for_tabs_without_grants() {
    let state = BrowserState::default();
    assert!(!state.has_permission(0, &Permission::Camera));
  }

  /// A request is not a grant: brokered sessions hold it pending until
  /// the user decides (ADR-0006).
  #[test]
  fn requests_become_pending_without_granting() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    assert!(state.request_permission(a, Permission::Camera));
    assert!(!state.has_permission(a, &Permission::Camera));
    assert_eq!(
      state.pending_permissions(a).copied().collect::<Vec<_>>(),
      vec![Permission::Camera]
    );
  }

  #[test]
  fn repeated_requests_do_not_duplicate_pending() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    assert!(state.request_permission(a, Permission::Camera));
    assert!(state.request_permission(a, Permission::Camera));
    assert_eq!(state.pending_permissions(a).count(), 1);
  }

  #[test]
  fn requests_for_unknown_tabs_are_refused() {
    let mut state = BrowserState::default();
    assert!(!state.request_permission(404, Permission::Camera));
  }

  #[test]
  fn requests_are_skipped_when_already_granted() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    assert!(state.grant_permission(a, Permission::Camera));
    assert!(state.request_permission(a, Permission::Camera));
    assert_eq!(state.pending_permissions(a).count(), 0, "no prompt for a held grant");
  }

  /// Both branches of `permissions.brokered`: brokered requests wait for
  /// the user; unbrokered (the declared downgrade) grants directly.
  #[test]
  fn unbrokered_requests_grant_directly() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
    assert!(state.request_permission(a, Permission::Camera));
    assert!(state.has_permission(a, &Permission::Camera));
    assert_eq!(state.pending_permissions(a).count(), 0);
  }

  /// The unbrokered shortcuts must dedupe like the brokered paths (held-
  /// grant skip, pending check): a page spamming the same request must not
  /// accumulate duplicate grants.
  #[test]
  fn repeated_unbrokered_requests_do_not_duplicate_grants() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
    assert!(state.request_permission(a, Permission::Camera));
    assert!(state.request_permission(a, Permission::Camera));
    assert!(state.grant_permission(a, Permission::Microphone));
    assert!(state.grant_permission(a, Permission::Microphone));
    assert_eq!(
      state.held_permissions(a).copied().collect::<Vec<_>>(),
      vec![Permission::Camera, Permission::Microphone]
    );
  }

  #[test]
  fn resolving_allow_grants_and_clears_pending() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.request_permission(a, Permission::Camera);
    assert!(state.resolve_permission(a, Permission::Camera, true));
    assert!(state.has_permission(a, &Permission::Camera));
    assert_eq!(state.pending_permissions(a).count(), 0);
  }

  #[test]
  fn resolving_deny_clears_pending_without_granting() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.request_permission(a, Permission::Camera);
    assert!(state.resolve_permission(a, Permission::Camera, false));
    assert!(!state.has_permission(a, &Permission::Camera));
    assert_eq!(state.pending_permissions(a).count(), 0);
  }

  #[test]
  fn resolving_without_a_pending_request_is_false() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    assert!(!state.resolve_permission(a, Permission::Camera, true));
    assert!(!state.resolve_permission(404, Permission::Camera, true));
    assert!(!state.has_permission(a, &Permission::Camera));
  }

  #[test]
  fn multiple_pending_requests_resolve_independently() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.request_permission(a, Permission::Camera);
    state.request_permission(a, Permission::Microphone);
    assert!(state.resolve_permission(a, Permission::Camera, true));
    assert_eq!(
      state.pending_permissions(a).copied().collect::<Vec<_>>(),
      vec![Permission::Microphone]
    );
  }

  #[test]
  fn closing_a_tab_drops_its_pending_requests() {
    let mut state = BrowserState::default();
    let a = state.new_tab("https://a.example".into());
    state.request_permission(a, Permission::Camera);
    state.close_tab(a);
    assert_eq!(state.pending_permissions(a).count(), 0);
  }
}
