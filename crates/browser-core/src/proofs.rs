//! Deductive specs for the permission record state machine (ADR-0013).
//!
//! What is verified here is the broker's whole permission control plane:
//! the two primitives every transition is built from —
//! [`PermissionModel::record_state`] (the first-match scan answering "what
//! state does this tab hold for this permission") and
//! [`PermissionModel::set_state`] (update in place or append, preserving one
//! record per permission) — plus [`PermissionModel::remove_record`] (denial
//! leaves no trace) and the three composing transitions
//! [`PermissionModel::grant_permission`], [`PermissionModel::request_permission`],
//! and [`PermissionModel::resolve_permission`]. Their `requires`/`ensures`
//! restate the behavior tests in `src/tests.rs` as proof obligations: a
//! record is found at most once, absence means not-requested, a transition
//! never duplicates or displaces sibling records, an unknown view can never
//! mint state, and denial erases the record entirely.
//!
//! Why mirrored types instead of the real ones: Verus only models types
//! declared inside its `verus!` blocks, and Rust's orphan rule forbids
//! implementing vstd's `PartialEqSpecImpl` (which spec-level `==` needs) for
//! foreign types like `browser_protocol::Permission`. The FSM is therefore
//! mirrored as [`PermissionSpec`] / [`PermissionStateSpec`], and the `From`
//! bridges below tie each mirror to the real enum with exhaustive matches:
//! adding or renaming a variant breaks compilation of this module — and so
//! of the verification build — until the specs follow. The whole module is
//! gated behind `cfg(verus_only)`, so that drift check runs in the
//! verification pipeline (CI), never in an ordinary build.
//!
//! Deliberately out of scope: tab lifecycle (`new_tab`/`close_tab`),
//! `alloc_view_id`'s never-recycle property (a trace property rather than a
//! per-call one), and the sandbox validators. `log_grant` is observability,
//! not state, so the transition mirrors omit it — emitting the diagnostic
//! line cannot affect recorded state. Production `remove_record` strips
//! records with
//! `Vec::retain` (unspecced); the mirror rebuilds the list from the records
//! that are not matches, then drops or replaces the entry — same outcome,
//! different mechanism. Preserving dedup on a surviving list is not
//! claimed: it needs a source-index correspondence between kept and scanned
//! records, and production's filter preserves it by construction.
//!
//! Run from the repository root: `cargo verus verify -p browser-core
//! --features proofs`. The Verus release is pinned in
//! `.github/workflows/ci.yml`; the `vstd` dependency pairs with it.

use browser_protocol::{Permission, ViewId};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use vstd::prelude::*;
use vstd::std_specs::cmp::PartialEqSpecImpl;
use vstd::std_specs::hash::{EntrySpecFns, OccupiedEntrySpecFns, VacantEntrySpecFns, hash_map_wf};

// Drift-checked bridges between the real enums and their Verus mirrors.
// Plain Rust (outside `verus!`), so they compile under any rustc that sees
// this module; the exhaustive matches are the drift check described above.

impl From<Permission> for PermissionSpec {
  fn from(permission: Permission) -> Self {
    match permission {
      Permission::Geolocation => PermissionSpec::Geolocation,
      Permission::ClipboardRead => PermissionSpec::ClipboardRead,
      Permission::Camera => PermissionSpec::Camera,
      Permission::Microphone => PermissionSpec::Microphone,
      Permission::Notifications => PermissionSpec::Notifications,
    }
  }
}

impl From<PermissionSpec> for Permission {
  fn from(permission: PermissionSpec) -> Self {
    match permission {
      PermissionSpec::Geolocation => Permission::Geolocation,
      PermissionSpec::ClipboardRead => Permission::ClipboardRead,
      PermissionSpec::Camera => Permission::Camera,
      PermissionSpec::Microphone => Permission::Microphone,
      PermissionSpec::Notifications => Permission::Notifications,
    }
  }
}

impl From<super::PermissionState> for PermissionStateSpec {
  fn from(state: super::PermissionState) -> Self {
    match state {
      super::PermissionState::Requested => PermissionStateSpec::Requested,
      super::PermissionState::Granted => PermissionStateSpec::Granted,
    }
  }
}

impl From<PermissionStateSpec> for super::PermissionState {
  fn from(state: PermissionStateSpec) -> Self {
    match state {
      PermissionStateSpec::Requested => super::PermissionState::Requested,
      PermissionStateSpec::Granted => super::PermissionState::Granted,
    }
  }
}

verus! {

// Mirror of `browser_protocol::Permission`; see the module docs for why the
// mirror exists and how drift is caught.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionSpec {
  Geolocation,
  ClipboardRead,
  Camera,
  Microphone,
  Notifications,
}

// Mirror of `browser_core::PermissionState` (the parent module's private enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStateSpec {
  Requested,
  Granted,
}

impl PartialEqSpecImpl for PermissionSpec {
  open spec fn obeys_eq_spec() -> bool { true }
  open spec fn eq_spec(&self, other: &PermissionSpec) -> bool { *self == *other }
}

impl PartialEqSpecImpl for PermissionStateSpec {
  open spec fn obeys_eq_spec() -> bool { true }
  open spec fn eq_spec(&self, other: &PermissionStateSpec) -> bool { *self == *other }
}

// Mirror of `browser_core::PermissionRecord`; same derives as the real type
// (no `PartialEq` — dedup compares the permission field directly).
#[derive(Debug, Clone, Copy)]
pub struct PermissionRecordSpec {
  pub permission: PermissionSpec,
  pub state: PermissionStateSpec,
}

// Dedup invariant (caller-maintained, as in browser-core): at most one
// record per permission. Stated over the Seq view of a tab's records.
#[verifier::inline]
pub open spec fn dedup(records: Seq<PermissionRecordSpec>) -> bool {
  forall|k1: int, k2: int|
    (0 <= k1 < records.len() && 0 <= k2 < records.len() && k1 != k2)
      ==> #[trigger] records[k1].permission != #[trigger] records[k2].permission
}

// Whether the tab's record list holds any record for `permission`. Under
// dedup there is at most one, which is what `record_state` answers about.
#[verifier::inline]
pub open spec fn seq_has_record(
  records: Seq<PermissionRecordSpec>,
  permission: PermissionSpec,
) -> bool {
  exists|k: int| 0 <= k < records.len() && #[trigger] records[k].permission == permission
}

// Whether stripping `permission` from the tab's records would leave nothing:
// the list was empty to begin with, or held its single record — the one
// being removed. Under dedup a matching record is unique.
#[verifier::inline]
pub open spec fn removal_empties(
  permissions: HashMap<ViewId, Vec<PermissionRecordSpec>>,
  id: ViewId,
  permission: PermissionSpec,
) -> bool {
  permissions@.dom().contains(id)
    && ((permissions@[id]).view().len() == 0
        || ((permissions@[id]).view().len() == 1
            && (permissions@[id]).view()[0].permission == permission))
}

// The verified model of the permission-relevant slice of `BrowserState`:
// the view table (which tabs exist — the transitions only test membership),
// the brokering toggle, and one record list per view id, exactly as the
// broker keeps it.
pub struct PermissionModel {
  pub views: HashMap<ViewId, ()>,
  pub brokered: bool,
  pub permissions: HashMap<ViewId, Vec<PermissionRecordSpec>>,
}

impl PermissionModel {
  // Mirrors `BrowserState::record_state`: the first record for `permission`
  // in the tab's list, if any. Read-only, so dedup is a precondition only —
  // carrying it as a loop invariant exhausts the SMT resource limit.
  pub fn record_state(&self, id: ViewId, permission: PermissionSpec) -> (result: Option<PermissionStateSpec>)
    requires
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      // No list, no answer.
      !self.permissions@.dom().contains(id) ==> result.is_none(),
      // A listed tab answers exactly when it holds a record for the
      // permission: none if and only if no record matches, and any answer
      // carries that record's state. Under dedup a matching record is
      // unique, so "first match" collapses to "the match" — the minimality
      // of the found index is derivable and stays out of the obligation.
      // The gated existential must be parenthesized as its own conjunct:
      // `==>` binds weaker than `&&`, so without them the biconditional
      // lands in the antecedent and the exists becomes unprovable there.
      self.permissions@.dom().contains(id)
        ==> ((result.is_none()
                <==> (forall|k: int|
                        0 <= k < (self.permissions@[id]).view().len()
                          ==> #[trigger] (self.permissions@[id]).view()[k].permission != permission))
            && ((!result.is_none())
                  ==> (exists|k: int|
                          0 <= k < (self.permissions@[id]).view().len()
                            && #[trigger] (self.permissions@[id]).view()[k].permission == permission
                            && result == Some((self.permissions@[id]).view()[k].state)))),
  {
    match self.permissions.get(&id) {
      Some(records) => {
        // Surface get-spec facts once at arm entry; they are reliable here but
        // degrade inside loop bodies, so the scan below avoids map-index terms.
        assert(self.permissions@.contains_key(id));
        assert(*records == self.permissions@[id]);
        assert(records@ == (self.permissions@[id]).view());
        // Scan for the first matching record; single exit at function end
        // (mid-loop returns break postcondition discharge).
        let mut i: usize = 0;
        let mut found = false;
        let mut found_at: usize = 0;
        while i < records.len() && !found
          invariant
            i <= records.len(),
            records@ == (self.permissions@[id]).view(),
            found ==> found_at < records.len(),
            found ==> (records@[found_at as int]).permission == permission,
            found ==> (forall|k: int|
                        0 <= k < found_at
                          ==> #[trigger] records@[k].permission != permission),
            !found ==> (forall|k: int|
                        0 <= k < i
                          ==> #[trigger] records@[k].permission != permission),
          decreases records.len() - i
        {
          if records[i].permission == permission {
            found = true;
            found_at = i;
          }
          i = i + 1;
        }
        if found {
          // Bridge the scan facts back to the map view at the single exit.
          assert((self.permissions@[id]).view()[found_at as int].permission == permission);
          assert(records[found_at as int].state == (self.permissions@[id]).view()[found_at as int].state);
          return Some(records[found_at].state);
        }
        None
      }
      None => None,
    }
  }

  // Mirrors `BrowserState::set_state`: update in place or append; sibling
  // records untouched. Case-split entry API shape. Unlike record_state, the
  // dedup invariant IS carried through the scan loop: the postcondition
  // requires dedup to be preserved.
  pub fn set_state(&mut self, id: ViewId, permission: PermissionSpec, state: PermissionStateSpec)
    requires
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      final(self).permissions@.dom() == old(self).permissions@.dom().insert(id),
      // fresh-tab case: exactly one record holding the new state
      !old(self).permissions@.dom().contains(id)
        ==> ((final(self).permissions@[id]).view().len() == 1
            && (final(self).permissions@[id]).view()[0].permission == permission
            && (final(self).permissions@[id]).view()[0].state == state),
      // existing-tab case: dedup preserved and the record holds `state`
      old(self).permissions@.dom().contains(id)
        ==> (dedup((final(self).permissions@[id]).view())
            && (exists|k: int| #![auto]
                    0 <= k < (final(self).permissions@[id]).view().len()
                    && (final(self).permissions@[id]).view()[k].permission == permission
                    && (final(self).permissions@[id]).view()[k].state == state)
            && (final(self).permissions@[id]).view().len()
                    <= old(self).permissions@[id].view().len() + 1),
      // In-place update: an existing record keeps its slot, so the list
      // neither grows nor shrinks.
      old(self).permissions@.dom().contains(id)
        && seq_has_record((old(self).permissions@[id]).view(), permission)
        ==> (final(self).permissions@[id]).view().len()
              == (old(self).permissions@[id]).view().len(),
      // This transition touches only the record lists: the view table and
      // the brokering toggle are untouched. Stated explicitly because a
      // `&mut self` call masks the receiver — facts about fields the
      // contract does not mention do not survive it at the call site, so
      // callers could otherwise not rely on them across the boundary.
      final(self).views@ == old(self).views@,
      final(self).brokered == old(self).brokered,
  {
    let entry = self.permissions.entry(id);
    match entry {
      Entry::Occupied(mut occ) => {
        let records = occ.get_mut();
        let ghost orig_len: int = records.len() as int;
        // Scan for a record with `permission`; single exit at function end.
        // i always increments (termination); found_at remembers the match.
        let mut i: usize = 0;
        let mut found = false;
        let mut found_at: usize = 0;
        while i < records.len() && !found
          invariant
            i <= records.len(),
            records.len() as int == orig_len,
            dedup(records@),
            found ==> found_at < records.len(),
            found ==> (records[found_at as int]).permission == permission,
            !found ==> forall|k: int| 0 <= k < i ==> #[trigger] records[k].permission != permission,
          decreases records.len() - i
        {
          if records[i].permission == permission {
            found_at = i;
            found = true;
          }
          i = i + 1;
        }
        if found {
          assert(records[found_at as int].permission == permission);
          records[found_at].state = state;
          // Mutation facts via vec_index_mut + field framing:
          assert((final(records)@)[found_at as int].state == state);
          assert((final(records)@)[found_at as int].permission == permission);
          assert((final(records)@).len() == orig_len);
        } else {
          assert(i == records.len());
          // Push path (recipe): state index-at-push-position facts explicitly.
          let ghost k: int = records.len() as int;
          records.push(PermissionRecordSpec { permission, state });
          assert(k == orig_len);
          assert(k < final(records).len());
          assert(final(records)[k].permission == permission);
          assert(final(records)[k].state == state);
        }
      }
      Entry::Vacant(vac) => {
        vac.insert(vec![PermissionRecordSpec { permission, state }]);
      }
    }
  }

  // Mirrors `BrowserState::remove_record`: strip the record for `permission`
  // from the tab's list and drop the entry when nothing remains — denial
  // leaves no trace, so the permission can be requested again. Production
  // strips with `Vec::retain` (unspecced); the mirror rebuilds the list,
  // keeping every record that is not a match, then either removes the entry
  // or replaces it with the rebuilt list — same outcome, different
  // mechanism.
  pub fn remove_record(&mut self, id: ViewId, permission: PermissionSpec)
    requires
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      // The entry disappears exactly when it existed and nothing remains.
      removal_empties(old(self).permissions, id, permission)
        ==> !final(self).permissions@.dom().contains(id),
      old(self).permissions@.dom().contains(id)
        && !removal_empties(old(self).permissions, id, permission)
        ==> final(self).permissions@.dom().contains(id),
      // No trace of the permission survives on the tab.
      old(self).permissions@.dom().contains(id)
        ==> (final(self).permissions@.dom().contains(id)
            ==> !seq_has_record((final(self).permissions@[id]).view(), permission)),
      // Untouched-state clauses, as in `set_state`: the receiver mask of a
      // `&mut self` call spares only what the contract states.
      final(self).views@ == old(self).views@,
      final(self).brokered == old(self).brokered,
  {
    let mut emptied = false;
    match self.permissions.entry(id) {
      Entry::Occupied(mut occ) => {
        let records = occ.get_mut();
        // No reads of `self.permissions` inside this arm: the entry's
        // mutable borrow stays live through `records`, and any spec read of
        // the map would conflict with it. As in `set_state`, every fact
        // stays local to `records`; the get/entry broadcast lemmas tie the
        // list back to the old map view on their own.
        let ghost orig_len: int = records.len() as int;
        assert(dedup(records@));
        // Scan and rebuild: every record that is not a match is kept, so
        // the kept list holds no trace of `permission` by construction.
        let mut kept: Vec<PermissionRecordSpec> = Vec::new();
        let mut i: usize = 0;
        while i < records.len()
          invariant
            i <= records.len(),
            records.len() as int == orig_len,
            kept.len() <= i,
            forall|k: int|
              0 <= k < kept.len() ==> #[trigger] kept@[k].permission != permission,
            // Nothing kept means everything scanned so far matched.
            (forall|k: int|
                0 <= k < i ==> #[trigger] records@[k].permission == permission)
              ==> kept.len() == 0,
            // Anything unmatched so far was kept.
            (exists|k: int|
                0 <= k < i && #[trigger] records@[k].permission != permission)
              ==> kept.len() >= 1,
          decreases records.len() - i
        {
          if records[i].permission != permission {
            kept.push(records[i]);
          }
          i = i + 1;
        }
        assert(i == records.len());
        // Under dedup a list of two or more cannot be all-match — distinct
        // indices hold distinct permissions — so at least one record
        // survives the scan whenever there were two or more. The argument
        // needs dedup instantiated at records 0 and 1 against the scan's
        // universal; E-matching alone deadlocks between the two, so the
        // instantiations are guided step by step.
        assert(orig_len >= 2
                  ==> (forall|k: int|
                        0 <= k < orig_len
                          ==> #[trigger] records@[k].permission == permission)
                        ==> (records@[0].permission == permission
                            && records@[1].permission == permission));
        assert(orig_len >= 2
                  ==> !(records@[0].permission == permission
                        && records@[1].permission == permission));
        assert(orig_len >= 2
                  ==> exists|k: int|
                        0 <= k < orig_len
                          && #[trigger] records@[k].permission != permission);
        // An emptied list drops the entry entirely (denial leaves no trace);
        // otherwise the entry survives with the filtered list.
        if kept.len() == 0 {
          emptied = true;
        }
        *records = kept;
      }
      Entry::Vacant(_) => {}
    }
    if emptied {
      self.permissions.remove(&id);
    }
  }

  // Mirrors `BrowserState::grant_permission`: not requested → granted, or
  // requested → granted (superseding the pending prompt). An unknown view
  // can never mint a grant; an already-held permission changes nothing.
  // `log_grant` is observability, not state, and stays out of the mirror.
  pub fn grant_permission(&mut self, id: ViewId, permission: PermissionSpec) -> (result: bool)
    requires
      hash_map_wf(&self.views),
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      // Unknown view: rejected; nothing changes anywhere.
      !old(self).views@.contains_key(id)
        ==> !result && final(self).permissions@ == old(self).permissions@,
      // Grant already held: rejected; nothing changes.
      old(self).views@.contains_key(id)
        && old(self).permissions@.dom().contains(id)
        && (exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
        ==> !result && final(self).permissions@ == old(self).permissions@,
      // Known view with no record list yet: a fresh grant is recorded.
      old(self).views@.contains_key(id)
        && !old(self).permissions@.dom().contains(id)
        ==> result
          && final(self).views@ == old(self).views@
          && final(self).brokered == old(self).brokered
          && (final(self).permissions@[id]).view().len() == 1
          && (final(self).permissions@[id]).view()[0].permission == permission
          && (final(self).permissions@[id]).view()[0].state == PermissionStateSpec::Granted,
      // Known view with an existing list and no grant held: the grant is
      // recorded — superseding a pending request — siblings untouched.
      old(self).views@.contains_key(id)
        && old(self).permissions@.dom().contains(id)
        && !(exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
        ==> result
          && final(self).views@ == old(self).views@
          && final(self).brokered == old(self).brokered
          && dedup((final(self).permissions@[id]).view())
          && (exists|k: int|
                  0 <= k < (final(self).permissions@[id]).view().len()
                    && #[trigger] (final(self).permissions@[id]).view()[k].permission == permission
                    && (final(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
          && (final(self).permissions@[id]).view().len()
                <= old(self).permissions@[id].view().len() + 1,
  {
    if !self.views.contains_key(&id) {
      false
    } else {
      // Bind the answer once: a named result instantiates `record_state`'s
      // contract a single time for every branch below.
      let state = self.record_state(id, permission);
      if state == Some(PermissionStateSpec::Granted) {
        false
      } else {
        self.set_state(id, permission, PermissionStateSpec::Granted);
        true
      }
    }
  }

  // Mirrors `BrowserState::request_permission`: brokered sessions take the
  // request transition until the user decides; an unbrokered session — the
  // declared downgrade — records the grant directly, superseding any stale
  // request. The unconditional warning log stays out of the mirror.
  pub fn request_permission(&mut self, id: ViewId, permission: PermissionSpec) -> (result: bool)
    requires
      hash_map_wf(&self.views),
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      // Unknown view: rejected; nothing changes anywhere.
      !old(self).views@.contains_key(id)
        ==> !result && final(self).permissions@ == old(self).permissions@,
      // Unbrokered: the request is recorded as a grant directly, whether or
      // not one was already held.
      old(self).views@.contains_key(id) && !old(self).brokered
        ==> result
          && final(self).views@ == old(self).views@
          && final(self).brokered == old(self).brokered
          && (!old(self).permissions@.dom().contains(id)
              ==> ((final(self).permissions@[id]).view().len() == 1
                    && (final(self).permissions@[id]).view()[0].permission == permission
                    && (final(self).permissions@[id]).view()[0].state == PermissionStateSpec::Granted))
          && (old(self).permissions@.dom().contains(id)
              ==> (dedup((final(self).permissions@[id]).view())
                    && (exists|k: int|
                            0 <= k < (final(self).permissions@[id]).view().len()
                              && #[trigger] (final(self).permissions@[id]).view()[k].permission == permission
                              && (final(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
                    && (final(self).permissions@[id]).view().len()
                          <= old(self).permissions@[id].view().len() + 1)),
      // Brokered, grant already held: accepted without a prompt; unchanged.
      old(self).views@.contains_key(id)
        && old(self).brokered
        && old(self).permissions@.dom().contains(id)
        && (exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
        ==> result && final(self).permissions@ == old(self).permissions@,
      // Brokered, no grant held: the request is recorded, pending a decision.
      old(self).views@.contains_key(id)
        && old(self).brokered
        && !(old(self).permissions@.dom().contains(id)
              && (exists|k: int|
                      0 <= k < (old(self).permissions@[id]).view().len()
                        && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                        && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted))
        ==> result
          && final(self).views@ == old(self).views@
          && final(self).brokered == old(self).brokered
          && (!old(self).permissions@.dom().contains(id)
              ==> ((final(self).permissions@[id]).view().len() == 1
                    && (final(self).permissions@[id]).view()[0].permission == permission
                    && (final(self).permissions@[id]).view()[0].state == PermissionStateSpec::Requested))
          && (old(self).permissions@.dom().contains(id)
              ==> (dedup((final(self).permissions@[id]).view())
                    && (exists|k: int|
                            0 <= k < (final(self).permissions@[id]).view().len()
                              && #[trigger] (final(self).permissions@[id]).view()[k].permission == permission
                              && (final(self).permissions@[id]).view()[k].state == PermissionStateSpec::Requested)
                    && (final(self).permissions@[id]).view().len()
                          <= old(self).permissions@[id].view().len() + 1)),
  {
    if !self.views.contains_key(&id) {
      false
    } else {
      // Bind the answer once (as in `grant_permission`).
      let state = self.record_state(id, permission);
      if !self.brokered {
        if state != Some(PermissionStateSpec::Granted) {
          self.set_state(id, permission, PermissionStateSpec::Granted);
        }
        true
      } else if state == Some(PermissionStateSpec::Granted) {
        true
      } else {
        self.set_state(id, permission, PermissionStateSpec::Requested);
        true
      }
    }
  }

  // Mirrors `BrowserState::resolve_permission`: the user decides a live
  // request. `allow` takes requested → granted through the brokered record
  // path; denial removes the record entirely (no trace), so the permission
  // can be requested again. Nothing else is decidable: an unrequested,
  // already-granted, or unknown-view pair rejects without touching state.
  pub fn resolve_permission(&mut self, id: ViewId, permission: PermissionSpec, allow: bool)
    -> (result: bool)
    requires
      hash_map_wf(&self.permissions),
      self.permissions@.dom().contains(id) ==> dedup((self.permissions@[id]).view()),
    ensures
      // Nothing live to decide: rejected; nothing changes anywhere.
      !(old(self).permissions@.dom().contains(id)
        && (exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Requested))
        ==> !result && final(self).permissions@ == old(self).permissions@,
      // Live request, allowed: the grant is recorded in place, superseding
      // the pending prompt; siblings untouched.
      old(self).permissions@.dom().contains(id)
        && (exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Requested)
        && allow
        ==> result
          && final(self).views@ == old(self).views@
          && final(self).brokered == old(self).brokered
          && dedup((final(self).permissions@[id]).view())
          && (exists|k: int|
                  0 <= k < (final(self).permissions@[id]).view().len()
                    && #[trigger] (final(self).permissions@[id]).view()[k].permission == permission
                    && (final(self).permissions@[id]).view()[k].state == PermissionStateSpec::Granted)
          && (final(self).permissions@[id]).view().len()
                == old(self).permissions@[id].view().len(),
      // Live request, denied: denial leaves no trace — the record is gone,
      // and an emptied entry is dropped, so the permission can be requested
      // again.
      old(self).permissions@.dom().contains(id)
        && (exists|k: int|
                0 <= k < (old(self).permissions@[id]).view().len()
                  && #[trigger] (old(self).permissions@[id]).view()[k].permission == permission
                  && (old(self).permissions@[id]).view()[k].state == PermissionStateSpec::Requested)
        && !allow
        ==> result
          && (removal_empties(old(self).permissions, id, permission)
              ==> !final(self).permissions@.dom().contains(id))
          && (!removal_empties(old(self).permissions, id, permission)
              ==> final(self).permissions@.dom().contains(id))
          && (final(self).permissions@.dom().contains(id)
              ==> !seq_has_record((final(self).permissions@[id]).view(), permission)),
  {
    // Bind the answer once (as in `grant_permission`).
    let state = self.record_state(id, permission);
    if state != Some(PermissionStateSpec::Requested) {
      false
    } else if allow {
      self.set_state(id, permission, PermissionStateSpec::Granted);
      true
    } else {
      self.remove_record(id, permission);
      true
    }
  }
}

} // verus!
