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

/// New tabs start with no history steps — the safe rest state the
/// back/forward controls disable on; availability arrives from the engine
/// via `Event::HistoryState`.
#[test]
fn new_tabs_start_without_history_steps() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  let tab = state.tab(id).expect("tab exists");
  assert!(!tab.can_go_back);
  assert!(!tab.can_go_forward);
}

/// New tabs start with no status text and windowed — the rest states the
/// status line and fullscreen handling render on; both signals arrive from
/// the engine via `Event::StatusTextChanged` and `Event::FullscreenChanged`.
#[test]
fn new_tabs_start_without_status_text_and_windowed() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  let tab = state.tab(id).expect("tab exists");
  assert!(tab.status_text.is_empty());
  assert!(!tab.fullscreen);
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

/// The unbrokered downgrade changes how grants are recorded, not the
/// grant contract: re-granting an already-held permission reports `false`
/// in both modes, and no duplicate ever accumulates.
#[test]
fn unbrokered_grants_keep_the_return_contract() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());

  assert!(state.config().is_enabled(BROKERED_PERMISSIONS_KEY));
  assert!(state.grant_permission(a, Permission::Camera));
  assert!(!state.grant_permission(a, Permission::Camera));

  state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
  // Already held from the brokered path: still `false`, no duplicate.
  assert!(!state.grant_permission(a, Permission::Camera));
  assert_eq!(
    state.held_permissions(a).copied().collect::<Vec<_>>(),
    vec![Permission::Camera]
  );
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

/// Toggling brokering off mid-session must not leave a stale pending
/// entry behind: the unbrokered grant supersedes it, so a later decision
/// on the old prompt is stale and sends no revoke for a held grant.
#[test]
fn unbrokered_requests_clear_stale_pending_entries() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());

  // Recorded while brokering was on: the request waits as pending.
  assert!(state.request_permission(a, Permission::Camera));
  assert_eq!(state.pending_permissions(a).count(), 1);

  // The toggle is live; a repeat request now grants directly.
  state.config_mut().set(BROKERED_PERMISSIONS_KEY, false);
  assert!(state.request_permission(a, Permission::Camera));
  assert!(state.has_permission(a, &Permission::Camera));
  assert_eq!(state.pending_permissions(a).count(), 0);

  // The stale prompt is dead: deciding on it changes nothing.
  assert!(!state.resolve_permission(a, Permission::Camera, false));
  assert!(state.has_permission(a, &Permission::Camera));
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
  // Already held: the uniform contract reports `false`, no duplicate.
  assert!(!state.grant_permission(a, Permission::Microphone));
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

/// A tab is born loading: it is created with a URL to load, and the
/// engine has not reported an outcome yet (ADR-0012 phase 1).
#[test]
fn new_tabs_start_loading() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert_eq!(state.tab(a).expect("tab").load, LoadOutcome::Loading);
}

/// Wire load states map to policy outcomes in the broker: progress
/// chatter keeps the tab loading; complete and failed end the load.
#[test]
fn load_states_map_to_outcomes() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());

  assert!(state.apply_load_state(a, LoadState::Started));
  assert_eq!(state.tab(a).expect("tab").load, LoadOutcome::Loading);
  assert!(state.apply_load_state(a, LoadState::Progress(0.5)));
  assert_eq!(state.tab(a).expect("tab").load, LoadOutcome::Loading);
  assert!(state.apply_load_state(a, LoadState::Complete));
  assert_eq!(state.tab(a).expect("tab").load, LoadOutcome::Ready);
  assert!(state.apply_load_state(a, LoadState::Failed));
  assert_eq!(state.tab(a).expect("tab").load, LoadOutcome::Failed);
}

/// A crash is recorded on the tab while the tab itself survives: the
/// session keeps running and the user decides what to do next.
#[test]
fn crash_is_recorded_and_the_tab_survives() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert!(state.mark_crashed(a));
  let tab = state.tab(a).expect("the tab survives the crash");
  assert_eq!(tab.load, LoadOutcome::Crashed);
  assert_eq!(tab.url, "https://a.example");
}

/// Events for tabs the broker never issued are refused structurally: no
/// outcome is invented and no tab appears.
#[test]
fn load_events_for_unknown_tabs_are_refused() {
  let mut state = BrowserState::default();
  assert!(!state.apply_load_state(404, LoadState::Complete));
  assert!(!state.mark_crashed(404));
  assert!(!state.has_tab(404));
}

/// The *grant* transition on a requested permission supersedes the prompt
/// (ADR-0012 phase 2): a held capability must not also sit in the decision
/// queue, so the pending record goes away with the grant.
#[test]
fn direct_grant_supersedes_a_pending_request() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert!(state.request_permission(a, Permission::Camera));
  assert_eq!(state.pending_permissions(a).count(), 1);

  assert!(state.grant_permission(a, Permission::Camera));
  assert!(state.has_permission(a, &Permission::Camera));
  assert_eq!(
    state.pending_permissions(a).count(),
    0,
    "no stale prompt for a held grant"
  );
}

/// A decision on an already-granted permission is stale: the request was
/// superseded by the grant, so there is nothing live to decide and the
/// grant survives the no-op.
#[test]
fn deciding_on_a_granted_permission_is_stale() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert!(state.grant_permission(a, Permission::Camera));

  assert!(!state.resolve_permission(a, Permission::Camera, false));
  assert!(state.has_permission(a, &Permission::Camera));
}

/// Denial leaves no trace (ADR-0012's deliberate non-decision): a denied
/// permission can be requested again, and the repeat prompts anew.
#[test]
fn denial_is_trace_free_and_can_be_requested_again() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert!(state.request_permission(a, Permission::Camera));
  assert!(state.resolve_permission(a, Permission::Camera, false));
  assert!(!state.has_permission(a, &Permission::Camera));

  assert!(state.request_permission(a, Permission::Camera));
  assert_eq!(
    state.pending_permissions(a).copied().collect::<Vec<_>>(),
    vec![Permission::Camera],
    "the repeat request prompts again"
  );
}

/// `tab_ids` is the shell's window into open tabs: every allocated view
/// appears exactly once, and closing a tab removes it.
#[test]
fn tab_ids_track_open_tabs() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());

  let mut ids = state.tab_ids().copied().collect::<Vec<_>>();
  ids.sort_unstable();
  assert_eq!(ids, vec![a, b]);

  state.close_tab(a);
  let mut ids = state.tab_ids().copied().collect::<Vec<_>>();
  ids.sort_unstable();
  assert_eq!(ids, vec![b]);
}

/// A fresh tab has nothing to show yet: no title and no media session.
/// (Its initial load outcome is pinned by `new_tabs_start_loading`.)
#[test]
fn new_tabs_start_blank_and_without_media() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let tab = state.tab(a).expect("tab present");
  assert_eq!(tab.title, "");
  assert!(tab.media.is_none());
}

/// Media session state starts as the W3C "none": every field empty until
/// content reports otherwise.
#[test]
fn media_state_defaults_to_the_w3c_none() {
  let media = MediaState::default();
  assert_eq!(media.title, "");
  assert_eq!(media.artist, "");
  assert_eq!(media.album, "");
  assert_eq!(media.playback, PlaybackState::None);
}

/// A fresh tab has no console output yet: the ring starts empty.
#[test]
fn new_tabs_start_without_console_output() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  assert!(state.tab(a).expect("tab present").console.is_empty());
}

/// Console messages record in arrival order on their own tab: two tabs
/// never see each other's output, and the ring outlives navigations — the
/// browser-console "preserve log" semantics, pinned deliberately.
#[test]
fn console_messages_record_in_order_and_stay_per_tab() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());

  assert!(state.apply_console_message(a, ConsoleLevel::Log, "a first".into()));
  assert!(state.apply_console_message(b, ConsoleLevel::Error, "b boom".into()));
  assert!(state.apply_console_message(a, ConsoleLevel::Warn, "a second".into()));

  let a_tab = state.tab(a).expect("tab present");
  assert_eq!(
    a_tab.console.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
    vec!["a first", "a second"]
  );
  assert_eq!(a_tab.console[0].level, ConsoleLevel::Log);
  assert_eq!(a_tab.console[1].level, ConsoleLevel::Warn);

  let b_tab = state.tab(b).expect("tab present");
  assert_eq!(b_tab.console.len(), 1);
  assert_eq!(b_tab.console[0].text, "b boom");

  // Navigations do not clear the ring: the tab's output outlives its pages.
  state.apply_load_state(a, LoadState::Started);
  assert_eq!(state.tab(a).expect("tab present").console.len(), 2);
}

/// The ring is bounded by count: filling exactly [`MAX_CONSOLE_MESSAGES`]
/// keeps every entry (the cap is inclusive), one more evicts the oldest —
/// a page printing in a loop cannot grow broker memory without limit.
#[test]
fn console_ring_evicts_oldest_past_the_cap() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());

  // Fill to exactly the cap: nothing is evicted yet.
  for i in 0..MAX_CONSOLE_MESSAGES {
    assert!(state.apply_console_message(id, ConsoleLevel::Log, format!("msg {i}")));
  }
  let tab = state.tab(id).expect("tab present");
  assert_eq!(tab.console.len(), MAX_CONSOLE_MESSAGES);
  assert_eq!(tab.console.front().expect("ring non-empty").text, "msg 0");

  // One past the cap: the oldest entry is evicted and the length holds.
  assert!(state.apply_console_message(id, ConsoleLevel::Log, "one more".into()));
  let tab = state.tab(id).expect("tab present");
  assert_eq!(tab.console.len(), MAX_CONSOLE_MESSAGES);
  assert_eq!(tab.console.front().expect("ring non-empty").text, "msg 1");
  assert_eq!(tab.console.back().expect("ring non-empty").text, "one more");
}

/// Console messages for a tab the broker never issued are a structural
/// rejection (a closed tab, or a caller that skipped validation): nothing
/// is recorded, like every other apply method.
#[test]
fn console_messages_for_unknown_tabs_are_dropped() {
  let mut state = BrowserState::default();
  assert!(!state.apply_console_message(9_999, ConsoleLevel::Error, "orphan".into()));
}

/// The two read views are disjoint filters over one record set: a pending
/// request is not held, and a grant is not pending.
#[test]
fn held_permissions_exclude_pending_requests() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  state.grant_permission(a, Permission::Camera);
  state.request_permission(a, Permission::Microphone);

  assert_eq!(
    state.held_permissions(a).copied().collect::<Vec<_>>(),
    vec![Permission::Camera]
  );
  assert_eq!(
    state.pending_permissions(a).copied().collect::<Vec<_>>(),
    vec![Permission::Microphone]
  );
}

/// The fallback round-trips through set and take, and taking is
/// destructive: a pending fallback fires at most once. Setting again
/// replaces — the newest address wins.
#[test]
fn scheme_fallback_round_trips_and_is_consumed_once() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://google.com/".into());

  assert_eq!(state.take_http_fallback(id), None, "a fresh tab has no fallback");
  assert!(state.set_scheme_fallback(id, Some("http://old.example/".into())));
  assert!(state.set_scheme_fallback(id, Some("http://new.example/".into())));
  assert_eq!(state.take_http_fallback(id).as_deref(), Some("http://new.example/"));
  assert_eq!(state.take_http_fallback(id), None, "taking consumes the fallback");
}

/// `network.https_only` is checked when the fallback fires, not when it
/// is armed: enabling the feature mid-session suppresses a fallback that
/// was already pending, and the suppressed value is dropped rather than
/// kept for later.
#[test]
fn https_only_suppresses_the_fallback_at_fire_time() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://google.com/".into());
  state.set_scheme_fallback(id, Some("http://google.com/".into()));

  state.config_mut().set(browser_config::keys::HTTPS_ONLY, true);
  assert_eq!(state.take_http_fallback(id), None);
  assert!(
    state.tab(id).expect("tab").scheme_fallback.is_none(),
    "the suppressed fallback is dropped"
  );
}

/// Setting `None` clears a pending fallback: navigating somewhere else
/// must not leave the previous address's retry armed.
#[test]
fn clearing_the_fallback_disarms_it() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://google.com/".into());
  state.set_scheme_fallback(id, Some("http://google.com/".into()));
  assert!(state.set_scheme_fallback(id, None));
  assert_eq!(state.take_http_fallback(id), None);
}

/// Fallback state is tab-scoped like everything else: unknown tabs are
/// refused, and closing a tab drops its pending fallback with it.
#[test]
fn fallback_state_is_tab_scoped() {
  let mut state = BrowserState::default();
  assert!(!state.set_scheme_fallback(404, Some("http://example.com/".into())));
  assert_eq!(state.take_http_fallback(404), None);

  let id = state.new_tab("https://google.com/".into());
  state.set_scheme_fallback(id, Some("http://google.com/".into()));
  state.close_tab(id);
  assert_eq!(state.take_http_fallback(id), None);
}

/// An authentication request becomes pending without being answered: the
/// prompt renders from this state, and unknown tabs are refused like every
/// other content-originated record.
#[test]
fn authentication_requests_become_pending_without_answering() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert!(state.request_authentication(id, "https://a.example/secret".into(), false));

  let pending: Vec<_> = state.pending_authentications(id).collect();
  assert_eq!(pending.len(), 1);
  assert_eq!(pending[0].url, "https://a.example/secret");
  assert!(!pending[0].for_proxy);

  assert!(!state.request_authentication(404, "https://x.example/".into(), false));
}

/// Repeats of the same (url, proxy) key do not re-prompt, while distinct
/// keys coexist in arrival order — shells number the prompts from the
/// position, so the order is part of the contract.
#[test]
fn repeated_auth_requests_do_not_duplicate_and_distinct_keys_coexist() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert!(state.request_authentication(id, "https://a.example/secret".into(), false));
  assert!(state.request_authentication(id, "https://a.example/secret".into(), false));
  assert_eq!(state.pending_authentications(id).count(), 1);

  // Same url behind the proxy, and a different url: both are live prompts.
  assert!(state.request_authentication(id, "https://a.example/secret".into(), true));
  assert!(state.request_authentication(id, "https://b.example/other".into(), false));
  let pending: Vec<_> = state.pending_authentications(id).collect();
  assert_eq!(pending.len(), 3);
  assert!(!pending[0].for_proxy);
  assert!(pending[1].for_proxy);
  assert_eq!(pending[2].url, "https://b.example/other");
}

/// Answering removes the record — there is no post-answer state — and a
/// stale answer (wrong key) reports `false` without touching anything.
#[test]
fn resolving_an_authentication_removes_it_and_stale_answers_are_false() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.request_authentication(id, "https://a.example/secret".into(), false);
  state.request_authentication(id, "https://a.example/secret".into(), true);

  // The proxy flag is part of the key: answering one does not answer the
  // other.
  assert!(state.resolve_authentication(id, "https://a.example/secret", true));
  assert_eq!(state.pending_authentications(id).count(), 1);
  // A second answer for the same key is stale.
  assert!(!state.resolve_authentication(id, "https://a.example/secret", true));
  // Answering the last one empties the tab's entry.
  assert!(state.resolve_authentication(id, "https://a.example/secret", false));
  assert_eq!(state.pending_authentications(id).count(), 0);
  // Nothing was ever pending for an unknown tab, or a stale url.
  assert!(!state.resolve_authentication(404, "https://a.example/secret", false));
  assert!(!state.resolve_authentication(id, "https://nowhere.example/", false));
}

/// Closing a tab drops its pending authentications with it — the same
/// cleanup permissions get, for the same reason: an answer to a dead tab's
/// prompt is stale.
#[test]
fn closing_a_tab_drops_its_pending_authentications() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.request_authentication(id, "https://a.example/secret".into(), false);
  state.close_tab(id);
  assert_eq!(state.pending_authentications(id).count(), 0);
}

/// A new tab holds no dialogs: the prompt queue starts empty.
#[test]
fn new_tabs_start_without_dialogs() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert_eq!(state.pending_dialogs(id).count(), 0);
}

/// Dialog records are appended in arrival order and never deduped — unlike
/// authentications, every invocation is its own dialog even with identical
/// text — and held state is tab-scoped.
#[test]
fn dialogs_record_in_arrival_order_and_stay_per_tab() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());

  assert!(state.request_dialog(a, 1, DialogKind::Alert, "same".into(), String::new()));
  // Identical message, different invocation: a second live record.
  assert!(state.request_dialog(a, 2, DialogKind::Confirm, "same".into(), String::new()));
  assert!(state.request_dialog(b, 1, DialogKind::Prompt, "b".into(), "pre".into()));

  let a_pending: Vec<_> = state.pending_dialogs(a).collect();
  assert_eq!(a_pending.len(), 2);
  assert_eq!(a_pending[0].dialog_id, 1);
  assert_eq!(a_pending[0].kind, DialogKind::Alert);
  assert_eq!(a_pending[1].dialog_id, 2);
  assert_eq!(a_pending[1].kind, DialogKind::Confirm);

  let b_pending: Vec<_> = state.pending_dialogs(b).collect();
  assert_eq!(b_pending.len(), 1);
  assert_eq!(b_pending[0].message, "b");
  assert_eq!(b_pending[0].default_value, "pre");
}

/// Content cannot mint held dialogs by naming a view it was not given.
#[test]
fn dialog_requests_for_unknown_tabs_are_refused() {
  let mut state = BrowserState::default();
  assert!(!state.request_dialog(404, 1, DialogKind::Alert, "orphan".into(), String::new()));
  assert_eq!(state.pending_dialogs(404).count(), 0);
}

/// Resolving returns the record and removes it — there is no post-answer
/// state — while a stale id or unknown view reports `None` without
/// touching anything.
#[test]
fn resolving_a_dialog_removes_it_and_stale_ids_are_none() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.request_dialog(id, 1, DialogKind::Alert, "one".into(), String::new());
  state.request_dialog(id, 2, DialogKind::Prompt, "two".into(), "pre".into());

  let resolved = state.resolve_dialog(id, 2).expect("live dialog");
  assert_eq!(resolved.dialog_id, 2);
  assert_eq!(resolved.kind, DialogKind::Prompt);
  assert_eq!(resolved.default_value, "pre");
  // Only the answered one is gone; the other survives.
  let remaining: Vec<_> = state.pending_dialogs(id).collect();
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].dialog_id, 1);

  // A second answer for the same id is stale.
  assert!(state.resolve_dialog(id, 2).is_none());
  // Answering the last one empties the tab's entry.
  assert!(state.resolve_dialog(id, 1).is_some());
  assert_eq!(state.pending_dialogs(id).count(), 0);
  // Nothing was ever held for an unknown view.
  assert!(state.resolve_dialog(404, 1).is_none());
}

/// Dialogs resolve per tab: answering one tab's dialog does not touch
/// another tab's, even at the same id.
#[test]
fn resolving_one_tabs_dialog_does_not_touch_another() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());
  state.request_dialog(a, 1, DialogKind::Alert, "a".into(), String::new());
  state.request_dialog(b, 1, DialogKind::Alert, "b".into(), String::new());

  assert!(state.resolve_dialog(a, 1).is_some());
  assert_eq!(state.pending_dialogs(a).count(), 0);
  assert_eq!(state.pending_dialogs(b).count(), 1);
}

/// Closing a tab drops its held dialogs with it — the same cleanup
/// permissions and authentications get: a decision for a dead tab's dialog
/// is stale.
#[test]
fn closing_a_tab_drops_its_pending_dialogs() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.request_dialog(id, 1, DialogKind::Alert, "one".into(), String::new());
  state.close_tab(id);
  assert_eq!(state.pending_dialogs(id).count(), 0);
}

/// A new tab holds no menu: the menu slot starts empty.
#[test]
fn new_tabs_start_without_menus() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert!(state.menu(id).is_none());
}

/// A menu is recorded per tab, and a second open supersedes the first —
/// Servo replaces an open menu with the newest one, so keeping both would
/// let a stale menu's answer act on a control the engine no longer holds.
#[test]
fn menus_are_per_tab_and_newest_wins() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());

  assert!(state.open_menu(a, 1, vec![ContextMenuItem::Separator]));
  assert!(state.open_menu(b, 1, vec![ContextMenuItem::Separator]));
  assert_eq!(state.menu(a).expect("a holds a menu").menu_id, 1);
  assert_eq!(state.menu(b).expect("b holds a menu").menu_id, 1);

  // A second open on the same tab supersedes the first.
  assert!(state.open_menu(a, 2, vec![ContextMenuItem::Separator]));
  assert_eq!(state.menu(a).expect("a holds a menu").menu_id, 2);
}

/// Content cannot mint held menus by naming a view it was not given.
#[test]
fn menu_opens_for_unknown_tabs_are_refused() {
  let mut state = BrowserState::default();
  assert!(!state.open_menu(404, 1, vec![ContextMenuItem::Separator]));
  assert!(state.menu(404).is_none());
}

/// Resolving returns the record and removes it — there is no post-menu
/// state — while a stale id or unknown view reports `None` without touching
/// anything. A resolve by a superseded menu's id misses: only the menu the
/// broker still holds can be answered.
#[test]
fn resolving_a_menu_removes_it_and_stale_ids_are_none() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.open_menu(id, 1, vec![ContextMenuItem::Separator]);

  // A superseded menu's id no longer resolves.
  assert!(state.open_menu(id, 2, vec![ContextMenuItem::Separator]));
  assert!(state.resolve_menu(id, 1).is_none());
  assert!(state.menu(id).is_some());

  let resolved = state.resolve_menu(id, 2).expect("live menu");
  assert_eq!(resolved.menu_id, 2);
  assert!(state.menu(id).is_none());
  // A second resolve for the same id is stale.
  assert!(state.resolve_menu(id, 2).is_none());
  // Nothing was ever held for an unknown view.
  assert!(state.resolve_menu(404, 1).is_none());
}

/// Menus resolve per tab: answering one tab's menu does not touch another
/// tab's, even at the same id.
#[test]
fn resolving_one_tabs_menu_does_not_touch_another() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());
  state.open_menu(a, 1, vec![ContextMenuItem::Separator]);
  state.open_menu(b, 1, vec![ContextMenuItem::Separator]);

  assert!(state.resolve_menu(a, 1).is_some());
  assert!(state.menu(a).is_none());
  assert!(state.menu(b).is_some());
}

/// Closing a tab drops its held menu with it — the same cleanup dialogs and
/// authentications get: an answer for a dead tab's menu is stale.
#[test]
fn closing_a_tab_drops_its_menu() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  state.open_menu(id, 1, vec![ContextMenuItem::Separator]);
  state.close_tab(id);
  assert!(state.menu(id).is_none());
}

/// A new tab has no focused editable element: the input method is offered
/// only after the engine reports focus.
#[test]
fn new_tabs_start_without_ime_focus() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert!(!state.ime_focused(id));
}

/// The focus record is a per-tab boolean that flips both ways: the engine
/// announces transitions (shown → focused, hidden → blurred), and repeats of
/// the same state are harmless.
#[test]
fn ime_focus_flips_both_ways_and_repeat_is_harmless() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());

  assert!(state.set_ime_focused(id, true));
  assert!(state.ime_focused(id));
  // Repeats of the same state are accepted and change nothing.
  assert!(state.set_ime_focused(id, true));
  assert!(state.ime_focused(id));

  assert!(state.set_ime_focused(id, false));
  assert!(!state.ime_focused(id));
  assert!(state.set_ime_focused(id, false));
  assert!(!state.ime_focused(id));
}

/// Focus is tab-scoped: one tab's editable element does not offer the input
/// method for another.
#[test]
fn ime_focus_is_scoped_per_tab() {
  let mut state = BrowserState::default();
  let a = state.new_tab("https://a.example".into());
  let b = state.new_tab("https://b.example".into());

  assert!(state.set_ime_focused(a, true));
  assert!(state.ime_focused(a));
  assert!(!state.ime_focused(b));
}

/// Content cannot mint focus state by naming a view it was not given — the
/// same structural rejection the held-state methods apply.
#[test]
fn ime_focus_for_unknown_tabs_is_refused() {
  let mut state = BrowserState::default();
  assert!(!state.set_ime_focused(404, true));
  assert!(!state.set_ime_focused(404, false));
  assert!(!state.ime_focused(404));
}

/// Closing a tab drops its focus record: a dead view has no input method to
/// offer, and the record must not outlive the tab.
#[test]
fn closing_a_tab_drops_its_ime_focus() {
  let mut state = BrowserState::default();
  let id = state.new_tab("https://a.example".into());
  assert!(state.set_ime_focused(id, true));
  state.close_tab(id);
  assert!(!state.ime_focused(id));
}
