# 2. Safe, stable Rust only — no nightly, no unsafe

**Status:** accepted

## Context

The workspace target is a browser whose untrusted-content attack surface is
delegated to Servo (itself a Rust engine). Two constraints were set:
safe/stable Rust only, and containment via industry-standard kernel
mechanisms rather than hand-rolled memory safety.

## Decision

1. **Stable toolchain only** (edition 2024; the pinned version lives in
    `rust-toolchain.toml` and is bumped deliberately). No
    `#![feature(...)]` gates anywhere in the workspace. PGO is done with
    stable-supported `-Cprofile-generate`/`-Cprofile-use`
    (`scripts/pgo-build.sh`), proving the optimization story does not
    require nightly.
2. **`unsafe_code = "forbid"`** as a workspace lint, making any `unsafe`
    block or `unsafe fn` a compile error. This is mechanical, not
    conventional.
3. **Unsafe-adjacent work is quarantined by design:** all FFI, GC rooting,
    and engine integration lives in `browser-engine-servo` (Servo's own
    boundary), never in broker, shell, or policy crates.

## Consequences

**Positive:** the auditable surface of the browser is exactly the safe Rust
we wrote; security review can assume no UB in our code; contributors cannot
accidentally introduce `unsafe` because the compiler refuses.

**Negative / costs:** some ecosystem crates expose unsafe-heavy APIs we
must wrapper or avoid (e.g. raw syscall bindings for pledge/Capsicum will
need an audited FFI layer or a vetted crate — that layer will itself need
review when it lands). Occasional features land on nightly first; we wait.

## Reconsideration triggers

- If a needed kernel mechanism (e.g. driving `cap_enter` on FreeBSD) has no
  safe Rust path, the FFI wrapper is the one place `unsafe` may be argued
  for — in a dedicated, isolated, heavily tested module, never in policy
  code. That would be a new ADR.
