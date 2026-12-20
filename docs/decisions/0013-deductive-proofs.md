# 13. Deductive verification with Verus; Anneal on watchlist

**Status:** accepted

## Context

ADR-0011 deferred Verus-class provers behind two conditions: the control
plane's lifecycles becoming explicit state machines (ADR-0012 has now
decided that), and capability-style invariants turning security-critical
(the view-id never-recycle guarantee and the permission semantics are the
shell's security core, so they are). The deferral is spent; the question
is which prover, at what cost.

A survey of the field, checked against each project's own documentation:

- **Verus** (verus-lang, MIT): unbounded deductive proofs of
  Rust functions via `requires`/`ensures`/invariants with SMT backends,
  weekly date-stamped releases with prebuilt binaries for every supported
  platform, and production users — open-iov-rs verifies its vGPU driver
  with Verus plus Kani. Its README carries the honest caveat: under active
  development, features may be missing, documentation incomplete, help via
  Zulip.
- **Anneal** (Google, Lean 4 kernel receipts): the strongest auditability story — proofs check down to the Lean
  kernel behind a small reviewed TCB — but alpha by its own words: "not
  yet a trustworthy oracle for program correctness", specs live out-of-line
  in Lean modules, and the bridged MIR profile is scalar-only (Profile v1);
  slices, arrays, and raw pointers are Profile v2, "not yet universally
  bridged". rowser's slice-centric validators fall in the unbridged half.
- **Rattle** (Anthropic): unchanged since ADR-0011 — a research preview,
  "not maintained"; its deferral stands.
- **Creusot / Aeneas**: Creusot offers inline contracts over Why3 backends
  but with less momentum; Aeneas extraction targets cryptographic or
  interpreter soundness rowser does not have in-house. Neither displaces
  Verus today.

No option is a complete solution, and this record says so plainly: Servo
itself and the FFI boundary are unverifiable from here (upstream `unsafe`,
SpiderMonkey C++, WebRender) and every tool surveyed axiomatizes them;
verification covers only the safe-Rust control plane.

## Decision

Adopt **Verus** as the fourth tier of ADR-0011's stack, amending that ADR:
deductive proofs for the invariants that sampling (proptest) and bounded
model checking (Kani) cannot express without scope parameters.

Scope and sequencing:

1. **Pilot on ADR-0012 phases 1-2**: the tab-lifecycle and permission FSMs
    in `browser-core` get `requires`/`ensures`/invariant specs derived from
    the behavior tests that already pin them (ADR-0012's transition tables
    become proof obligations directly). The pilot also
    settles Verus's support for the crate's iterator usage — the one known
    risk area — before any broader commitment.
2. **Second target, conditionally**: the `browser-sandbox` validators, once
    slice support is confirmed in the pilot. They are slice/byte-centric;
    if Verus handles them poorly they stay Kani/proptest territory.
3. **Tiers 1-3 unchanged**: proptest and Kani keep covering the capped
    reader, the wire codecs, and the LIMITS-edge sweeps — proof effort is
    highest where bounded checking already suffices.

Toolchain and build shape follow the pattern ADR-0011 already set for Kani
and ADR-0003 for fuzzing: verified code builds under Verus's pinned
toolchain in a separate CI job; the release tag is pinned exactly (they are
date-stamped, not semver); the shipped build stays stable-only per
ADR-0002.

The pilot settled how verified logic is shared with the main build: specs
live in-crate, beside the code they pin — `browser-core/src/proofs.rs`,
gated behind `cfg(verus_only)` so no ordinary build compiles it, with vstd
an optional dependency behind the crate's `proofs` feature. A duplicated
verified-core crate was rejected: it forks the FSM's logic and lets the
two copies drift. Verus models only types declared inside its `verus!`
blocks, and the orphan rule forbids implementing vstd's spec-equality
trait for foreign types like `browser_protocol::Permission`, so the pilot
mirrors the FSM as spec-side enums; exhaustive `From` bridges in both
directions tie each mirror to the real enum, so adding or renaming a
variant breaks the verification build until the specs follow.

The pilot's other open question — iterator support — resolved the same
way: vstd specs collections at the index level, so the mirrors scan
explicitly while the production code keeps its iterator chains. The
behavior tests stay on the stable toolchain; Verus verifies the mirror
against specs derived from them, not the shipped code itself.

Since the pilot, the verified surface grew to the whole permission control
plane: `record_state` and `set_state`, `remove_record`, and the three
composing transitions — grant, request, resolve — each obligation derived
from the transition tables ADR-0012 records. Three decisions shaped the
contracts along the way:

- `remove_record` is verified through a mirror that rebuilds the record
  list from the non-matching entries instead of `Vec::retain`, which vstd
  does not spec. Preserving dedup on a surviving list is out of scope:
  production's filter preserves it by construction.
- First-match minimality stays out of `record_state`'s ensures: under the
  dedup invariant a matching record is unique, so minimality is derivable
  and not worth an obligation.
- Every mutating primitive states in its `ensures` that it leaves the view
  table and brokering toggle untouched. A `&mut self` call masks the
  receiver, and facts about fields the contract does not mention do not
  survive to the caller — stating them keeps each transition's footprint
  explicit in the contract itself.

**Anneal goes on the watchlist**, not in the stack: it is the direction
with the most promise (kernel-checked receipts), but adopting an alpha
oracle whose bridged profile excludes rowser's highest-value targets would
buy risk, not assurance.

## Consequences

**Positive:** the security-critical invariants — no event applied to a dead
view, permission decisions meaningful only for live requests, view ids
never recycled — get unbounded deductive guarantees instead of sampled or
bounded ones. Specs are reviewable artifacts derived from existing tests
and run in CI like any test. Weekly release pinning keeps the toolchain
trackable, and the pilot confines the risk to browser-core's lifecycle
FSMs first.

**Negative:** a second toolchain and CI job to maintain; specs are a second
codebase that drifts unless kept beside the code and exercised in CI;
Verus is under active development, so pinned releases may still carry
missing features (Zulip is the support channel); iterator and slice support
are unproven for rowser's patterns until the pilot says otherwise; phase-1
proofs are weeks of work, not days.

## Reconsideration triggers

- **Anneal**: exits alpha with a trustworthy correctness oracle, bridges
  Profile v2 (slices, arrays, raw pointers), or ships inline Rust spec
  syntax — then evaluate it as a replacement or extension of the proof
  tier; its kernel-checked receipts are the strongest auditability story
  in the field.
- **Verus**: a stable release cadence lands, or the pilot shows spec
  friction too high for the remaining pool — then narrow Verus to the FSMs
  and hand the rest back to Kani/proptest.
- **Rattle**: per ADR-0011, unchanged.
