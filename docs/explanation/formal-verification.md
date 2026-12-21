# Explanation: formal verification

What rowser proves about its own code, why the stack is tiered the way it
is, and where the proof boundary sits. The decisions live in
[ADR-0011](../decisions/0011-verification.md) (the tiered stack),
[ADR-0012](../decisions/0012-state-machines.md) (the state machines proofs
need as prerequisites), and
[ADR-0013](../decisions/0013-deductive-proofs.md) (which prover, at what
cost). This document explains how the pieces fit together; the ADRs record
why each choice was made.

## What is verifiable, and what is not

Verification covers the shell's **control plane**: the safe-Rust code that
decides what happens to untrusted input and how tab state changes; ADR-0013
analyzes the verifiable scope. Everything past the engine seam is out of
scope, and no tool surveyed changes that: Servo itself leans on
upstream `unsafe`, SpiderMonkey is C++, WebRender binds to GPU drivers,
and every prover axiomatizes the FFI boundary into them. The process model
([ADR-0001](../decisions/0001-process-model.md)) is the compensating
control — content is separated from the broker by topology and validation,
not by proof.

Inside the boundary, four surfaces carry the weight:

- `browser-sandbox` — hostile-input validation for every event arriving
  from content (payload ceilings, known-view checks). A bug here is a
  security bug: these gates are the broker's only defense against a
  compromised content process.
- `browser-protocol` — the wire types and codecs everything exchanges;
  fixed-width fields, round-trip-pinned variants.
- `shell-cli` — the console's capped line reader (`read_line_capped`, its
  cap derived from `browser_sandbox::LIMITS.max_string` so an oversized
  paste cannot buffer unbounded input before parsing).
- `browser-core` — the lifecycle state machines ADR-0012 defines: tab
  load outcomes and permission requests. View-id allocation is
  deliberately not one of them (an ADR-0012 non-goal): its never-recycle
  guarantee is a capability invariant on ADR-0011's proof target list,
  outside the verified scope ADR-0013's pilot defines.

## The tiered stack

Four tiers, each searching differently, so no single tool's blind spot
becomes the project's blind spot (ADR-0011):

| Tier | Tool | What it searches for |
| :----- | :----- | :--------------------- |
| 1 | `proptest` (planned) — a stable dev-dependency, no toolchain change | Generated inputs bounded by the same ceilings as the hand-written tests: LIMITS-edge sweeps generalized from samples, wire-codec round-trips over every variant |
| 2 | Kani (planned) — bounded model checking | Absence of panics, overflows, and out-of-bounds slicing for every input that passes validation, proved over exactly the domain the gates enforce (scope parameters pinned to the LIMITS ceilings) |
| 3 | Coverage-guided fuzzing ([ADR-0003](../decisions/0003-fuzzing-deferred.md)) | Unbounded exploration of the deserialization + validation boundary, nightly-only — deferred until the engine-level harness exists |
| 4 | Verus — unbounded deductive proofs (ADR-0013) | Invariants that sampling and bounded checking cannot express without scope parameters: the FSM transition rules and capability-style guarantees |

```mermaid
graph TB
    subgraph plane["Verified boundary: safe-Rust control plane"]
        core["browser-core state machines (ADR-0012): load outcomes, permission requests"]
        sandbox["browser-sandbox hostile-input validators"]
        reader["shell-cli capped reader"]
        codec["browser-protocol wire codecs"]
    end
    subgraph tiers["Verification tiers (ADRs 0011 + 0013)"]
        t1["Tier 1: proptest (planned) — generated inputs under the ceilings"]
        t2["Tier 2: Kani (planned) — bounded model checking, scope pinned to the ceilings"]
        t3["Tier 3: fuzzing — deferred until an engine harness exists (ADR-0003)"]
        t4["Tier 4: Verus — unbounded deductive proofs; permission-FSM primitives verified in CI (ADR-0013)"]
    end
    outside["Out of scope: Servo, SpiderMonkey, WebRender, the FFI boundary — every tool axiomatizes them"]

    core --> t1
    core --> t4
    sandbox --> t1
    sandbox --> t2
    sandbox -. "conditional: needs Verus slice support" .-> t4
    reader --> t2
    codec --> t1
    codec --> t3
```

The tier assignments are not evenly spread on purpose. When the Kani
harnesses land, they will target the two surfaces where bounded checking is
exactly the right tool — the validators and the capped reader, whose hostile
domain is naturally bounded by the ceilings the gates enforce. Verus goes
where the invariants are temporal and unbounded — an FSM transition that
must hold for every possible trace, a view id that must never come back —
because no scope parameter can express "for all time".

## What the tiers target

The invariant list is recorded in ADR-0011 so harnesses have a target, and
extended by ADR-0013 with the security core:

- Validators reject every oversized or malformed input; the LIMITS
  ceilings hold for all accepted inputs.
- The capped reader never reads past its cap and never mis-slices at
  UTF-8 boundaries.
- Codec round-trips preserve every wire variant.
- `alloc_view_id` never recycles an id — no event is ever applied to a
  dead view, and permission decisions are meaningful only for live
  requests (the capability invariants ADR-0013 names as the shell's
  security core).

## Why this ordering, and why these tools

**Sampling before bounding before proving.** Property tests are cheap on
stable and catch regressions daily; model checking proves absence within
bounds but only for the scope it is given; deductive proofs are strongest
and most expensive. Each tier covers the tier above's blind spot: a bug
needing input beyond a Kani scope parameter slips through bounded checking
— which is exactly why fuzzing and proofs exist alongside it.

**Kani directly, not an automation layer on top.** AXIOM (harness
generation, coverage driving) is an automation layer over Kani, not a
competing engine; the surface here is small enough that hand-written
harnesses stay auditable, and AXIOM can layer on later without replacing
anything if harness count outgrows hand-maintenance (revisit trigger:
~10 harnesses or CI time).

**Rattle stays deferred.** Anthropic's Rust-like dependently-typed
prover is a research preview — "not maintained", calls into C are axioms,
which is precisely the Servo boundary this shell lives on. The deferral
recorded in ADR-0011 stands until maintenance resumes.

**Miri and Loom buy little here.** `unsafe` is forbidden workspace-wide
(ADR-0002), so there is no unsafe code for Miri to catch, and the channel
layer is crossbeam, heavily tested upstream.

**Aeneas/hax have nothing to extract.** Extraction to theorem provers
targets cryptographic or interpreter soundness; rowser has neither
in-house. Creusot offers inline contracts but with less momentum than
Verus; neither displaces it today.

**Anneal is the watchlist entry, not the stack.** Kernel-checked proof
receipts are the strongest auditability story in the field, but Anneal is
alpha by its own words, and its bridged MIR profile is scalar-only —
slice-centric validators like rowser's fall in the unbridged half. ADR-0013
records the triggers that would make it worth re-evaluating: exiting
alpha, bridging slices/arrays/raw pointers, or shipping inline Rust spec
syntax.

## Current state and toolchain shape

Tier 4 is wired into the build, one slice at a time. `browser-core` carries
its Verus specs in `src/proofs.rs`, gated behind `cfg(verus_only)` so no
ordinary build ever compiles them; a `proofs` feature pulls in vstd, and a
pinned Verus release verifies the crate in its own CI job.

The verified surface is the permission control plane in full: the two
primitives every transition is built from — `record_state` (the first-match
scan) and `set_state` (update in place or append) — plus `remove_record`
(denial leaves no trace) and the three composing transitions. Each
obligation restates ADR-0012's transition tables: a record is found at most
once, absence means not-requested, no transition duplicates or displaces
sibling records, an unknown view can never mint state, and denial erases
the record entirely.

```mermaid
graph TD
    grant["grant_permission"] --> rs["record_state — verified first-match scan"]
    request["request_permission"] --> rs
    resolve["resolve_permission"] --> rs
    grant --> ss["set_state — update in place or append"]
    request --> ss
    resolve --> ss
    resolve --> rr["remove_record — denial leaves no trace"]
```

Three contract-shape decisions keep the obligations provable and
consumable:

- `record_state`'s ensures states none-ness as a biconditional plus a gated
  existential. First-match minimality is not an obligation: under the dedup
  invariant a matching record is unique, so minimality is derivable.
- `remove_record`'s mirror rebuilds the list from the non-matching records
  instead of using `Vec::retain`, which vstd does not spec. Preserving
  dedup on a surviving list is not claimed: production's filter preserves
  it by construction, and the mirror would need a source-index
  correspondence to claim it too.
- Every mutating primitive states in its `ensures` that it leaves the view
  table and brokering toggle untouched. A `&mut self` call masks the
  receiver, so facts about fields the contract does not mention do not
  survive to the caller; stating them keeps each transition's footprint
  explicit in the contract itself.

Not yet proven: the tab lifecycle, `alloc_view_id`'s never-recycle property
(a trace property rather than a per-call one), the sandbox validators
(conditional on Verus slice support, per ADR-0013), and the broker's held-
request maps (dialogs, context menus, authentications): those are
single-slot record/resolve shapes with no cross-record invariant to state,
so the permission FSM — the one place a wrong transition silently mis-
authorises content — stays the verified surface until another earns a spec.

The pilot settled the crate's iterator question along the way: vstd specs
collections at the index level, so the proofs mirror the FSM with explicit
scans while the production code keeps its iterator chains. Production code
is untouched and its tests keep running on stable; the mirrors are tied to
the real enums by exhaustive `From` bridges, so variant drift breaks the
verification build until the specs follow. Specs live beside the code they
pin — ADR-0013 records why mirroring beat a shared verified-core crate.

Toolchain shape follows the pattern ADR-0011 set for Kani and ADR-0003 for
fuzzing: verified code builds under a **pinned toolchain in a separate CI
job**; the shipped build stays stable-only, untouched by every tier. Verus
releases are date-stamped rather than semver, so the pin is exact. Running
the proofs locally is a how-to:
[run-formal-proofs.md](../how-to/run-formal-proofs.md).

## Related

- [`safety-model.md`](safety-model.md) — why the control plane is where
  verification pays off: fail-closed validation and auditability as
  security properties.
- [`architecture.md`](architecture.md) — the crate boundaries the tiers
  map onto.
