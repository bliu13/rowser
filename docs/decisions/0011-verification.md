# 11. Verification strategy: property tests first, bounded proofs second

**Status:** accepted (phased)

**Amended by [ADR-0013](0013-deductive-proofs.md):** Verus adopted as the
fourth tier; the FSM and capability-style conditions named in the triggers
below are met.

## Context

`browser-sandbox` validates hostile input (event payload sizes, view ids),
`browser-protocol` fixes the wire types, and `shell-cli` reads capped lines:
three surfaces where a bug is a security bug. Explicit tests pin the LIMITS
edges, but hand-written edge tests sample the boundary — they do not sweep
it, and coverage is not proof of absence. The project therefore decided to
pursue formal verification of the shell's control plane. Servo itself and
the FFI boundary into it stay out of scope: upstream `unsafe` makes them
unverifiable from here, and the process model (ADR-0001) already keeps
content separated from the broker.

The landscape was surveyed before deciding:

- **Rattle** (Anthropic): a Rust-like dependently-typed
  language with `requires`/`ensures` contracts in AnTT, fully defined MIR
  semantics, and a verified x86-64 Linux backend — end-to-end proofs down to
  executable bytes, built for AI-assisted proving. Impressive, but a research
  preview: "not maintained and not accepting contributions", "should not be
  used for deployment or verification of untrusted or malicious code", known
  holes in AnTT and Rattle, x86-64 Linux only with no glibc, Bazel-monorepo
  assumptions with no package registry. Incremental adoption from an existing
  Rust crate graph is the project's own open question, and calls into C are
  axioms — exactly the Servo boundary this shell lives on. Wrong fit today;
  revisit trigger below.
- **Verus / Creusot / FLUX** (unbounded proving, spec-in-Rust or refinement
  types): strongest guarantees, steepest maintenance — specs are a second
  codebase that drifts from the implementation. rowser's tab/permission
  lifecycle is not yet an explicit state machine (states are enums without
  enforced transitions), which is the prerequisite for such proofs anyway.
- **Aeneas / hax** (extraction to Rocq/Lean): for cryptographic or
  interpreter soundness; rowser has neither in-house.
- **AXIOM**: an automation layer over Kani (harness generation, coverage
  driving), not a competing engine.
- **Miri / Loom**: low marginal value — `unsafe` is forbidden workspace-wide
  (ADR-0002) and crossbeam-channel is heavily tested upstream.

## Decision

Adopt a tiered stack in which each tier searches differently, so no single
tool's blind spot becomes the project's blind spot:

1. **Property-based tests first** (`proptest` as a stable dev-dependency —
    no toolchain change, ADR-0002 intact): generalize the hand-written
    LIMITS-edge tests and the wire-codec round-trips into generated inputs
    bounded by the same ceilings.
2. **Bounded model checking** (Kani): harnesses for the `browser-sandbox`
    validators and the `shell-cli` capped reader, with scope parameters pinned
    to the LIMITS ceilings, so "no panic, overflow, or out-of-bounds for every
    input that passes validation" is proved over exactly the domain the gates
    enforce. A harness *is* the property; failures are reproducible
    counterexamples. Runs as a separate CI job on the Kani toolchain — shipped
    code stays stable-only, the same shape ADR-0003 prescribes for fuzzing.
3. **Coverage-guided fuzzing** per ADR-0003 when the engine-level harness
    exists: nightly-only job over the deserialization + validation boundary,
    seeded from the wire vectors and anything proptest accumulates.

Kani directly rather than AXIOM: the surface is small enough that
hand-written harnesses stay auditable, and AXIOM layers on later without
replacing anything if harness count outgrows hand-maintenance. Harness
placement follows each crate's existing test layout, decided with the first
harness.

The invariants worth proving, recorded so harnesses have a target list:
validators reject every oversized or malformed input (the LIMITS ceilings
hold for all accepted inputs); the capped reader never reads past its cap
and never mis-slices at UTF-8 boundaries; codec round-trips preserve every
wire variant; `alloc_view_id` never recycles an id (the capability-leak
invariant in `browser-core`).

## Consequences

**Positive:** the three search strategies compose — proptest samples cheaply
on stable, Kani proves absence within bounds, fuzzing explores unbounded
space with coverage guidance. Every artifact stays reviewable: a property
case, a harness, a fuzz target. The shipped build is untouched by all three
(each runs as a dev-dep or in its own CI job).

**Negative:** three tool surfaces to maintain; the Kani CI job adds a
toolchain pin to track; proofs are bounded by construction — a bug needing
input beyond a scope parameter slips through, which is exactly why tiers 1
and 3 exist; harnesses can drift from the code they verify, so they live
beside it and run in CI like any test.

## Reconsideration triggers

- **Rattle**: maintenance resumes, production-use guidance lands, or an
  incremental Rust-adoption path ships — then evaluate it for a greenfield
  control-plane core (its AI-assisted proving direction suits this project).
- **Verus-class provers**: the tab/permission lifecycle becomes an explicit
  FSM and capability-style invariants turn security-critical.
- **AXIOM**: Kani harnesses grow past ~10, or their CI time becomes a problem.
