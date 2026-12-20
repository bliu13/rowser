# How to run the formal proofs

Goal: verify the permission-FSM proofs in `browser-core` locally — the
Verus tier of the verification stack (ADR-0013) — before pushing, or after
changing anything the specs cover.

The proofs live beside the code they pin, in
`crates/browser-core/src/proofs.rs`, gated behind `cfg(verus_only)` so no
ordinary build, test, or release ever compiles them. Verus is a separate
toolchain installed from a pinned release; nothing about it touches the
shipped build (ADR-0013).

## Before you start

The pinned Verus version and its sha256 live in `.github/workflows/ci.yml`
(`VERUS_VERSION`, `VERUS_SHA256`) — that file is the source of truth. Never
verify against an unpinned release: the specs are written against the exact
vstd that release pairs with, and the `vstd` version in
`crates/browser-core/Cargo.toml` must match it.

1. Download the matching release asset from verus-lang/verus — release tags
    are `release/<version>`, not `v<version>`:
    `verus-<VERUS_VERSION>-x86-linux.zip`.
2. Check it against the pinned digest (`sha256sum --check`) and unzip it;
    put the directory holding `cargo-verus` on your `PATH`.

Verus verifies against whatever `rustc` is ambient, so the repository's
pinned toolchain (`rust-toolchain.toml`) is the one to use.

## Steps

1. From the repository root:

    ```console
    cargo verus verify -p browser-core --features proofs --locked
    ```

2. Two result lines follow: vstd's own library proofs, then
    `browser-core`'s. The run is green when both report zero errors. A first
    run compiles vstd from source and takes a few minutes; later runs reuse
    the cached artifacts.

When a run goes red, add `-- --multiple-errors 40` to list every failure at
once instead of stopping early.

## When it fails

- **Spec errors** (a `requires`, `ensures`, or invariant not discharged)
  mean behavior changed without the specs following — or the specs were
  wrong from the start. Read the failing obligation against ADR-0012's
  transition tables and fix whichever side is wrong.
- **Compile errors in `proofs.rs` at the `From` bridges** mean a
  `Permission` or `PermissionState` variant was added or renamed: update
  the mirror enums and the bridges to match. That is the drift check
  working as designed — the module docs in `proofs.rs` explain the pattern.
- **Missing-vstd errors** usually mean the `--features proofs` flag was
  dropped, or the pinned `vstd` version and the CI-pinned Verus release no
  longer pair; bump them together.
- **A postcondition fails although every ingredient proves individually**
  often means a contract-shape trap rather than a missing fact. Two have
  bitten here: `==>` binds weaker than `&&`, so a gated conjunct must be
  parenthesized as its own clause (`(A) && (B ==> C)`, not `(A) && B ==> C`);
  and a helper's `&mut self` call masks the receiver, so fields its
  `ensures` does not mention are unknown to the caller after the call.

## Notes

- The verified surface is the permission control plane: the two FSM
  primitives, `remove_record`, and the composing transitions. What is not
  proven yet — the tab lifecycle, the view-id allocator's never-recycle
  trace property, the sandbox validators — is listed in
  [explanation/formal-verification.md](../explanation/formal-verification.md).
- Adding a proof means extending `proofs.rs`; keep the mirrors tied to the
  real enums through the exhaustive bridges, and derive new specs from the
  behavior tests the way the existing ones were.
