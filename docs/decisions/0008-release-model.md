# 8. Release model: tag-triggered, single-source version, GitHub Releases only

**Status:** accepted

## Context

The workspace ships a browser binary (`rowser`), not a reusable library.
Every crate (`browser-protocol`, `browser-config`, `browser-platform`,
`browser-core`, `browser-sandbox`, `browser-frames`, `browser-engine-servo`,
`shell-iced`, `shell-cli`, `browser-entry`) is versioned together via
`version.workspace = true` in `[workspace.package]`. Edition 2024; the
development toolchain is pinned in `rust-toolchain.toml`.

The questions were:

1. **Should we publish to crates.io?** The user's criterion: _"publishing
    the crates only make sense if the code is genuinely reusable and
    portable for other people to use."_ It is not — `browser-engine-servo`'s
    real engine sits behind the `servo` feature (the default build is a
    stub), engine-side containment covers only x86-64 Linux and x86-64 macOS
    (Apple Silicon is outside the engine's matrix) while Windows/BSDs/Redox
    honestly report nothing, and the crates are tightly coupled through
    shared IPC/protocol types. Every crate carries `publish = false`.

2. **What triggers a release?** Options considered: (a) bump `Cargo.toml`
    version on `main`, (b) push a tag `v*`. The risk with (a) is that a
    version bump without a successful release leaves `main` claiming a
    version with no artifact. The risk with (b) is duplicate builds if a
    tag is re-pushed.

3. **How do we avoid duplicate artifact builds for the same version?**
    The user wants: _"new commits on the same version should not trigger a
    new release to be built for the same version, only when it's for a
    version that doesn't exist."_

4. **What are the release channels?** SemVer is obvious. LTS is a future
    concern. Firefox-style `stable`/`beta`/`nightly` channels could coexist
    (e.g. `v1.1.2` and `v2` concurrently), but that's premature.

5. **How do we prove the release gate?** Tests must pass before any
    artifact uploads. The CI workflow is the gate.

## Decision

### Artifacts: GitHub Releases, not crates.io

**Every crate remains `publish = false`.** Release artifacts are built
for GitHub Releases. The workspace ships a browser, not a library; the
crates are internal and tightly coupled. A published crate would name an
API that cannot be used outside this repository without copying the
entire workspace.

### Trigger: tag-push `v*`, not Cargo.toml diff on main

A release is triggered **only** when a tag matching `v*` is pushed
(e.g. `v0.1.0`, `v1.2.3`). The tag is created **as part of** the release
process (not before), so:

- "Version exists" (tag) and "artifact exists" (release) are the same fact.
- A version bump without a successful release would not leave `main`
  claiming a version with no artifact.
- Dependabot and contributors see the tag as the release marker, not a
  silent `Cargo.toml` edit.

**Two guards against duplicate builds:**

1. **Tag-push-only firing.** The workflow runs only on `push` of
    `refs/tags/v*`, never on `pull_request` or `push` to branches.
2. **Release-exists check.** Before building, the workflow queries
    GitHub's API for whether a Release already exists for that tag. If it
    does, the job exits successfully (not an error, just "already
    released"). This prevents re-pushing a tag from triggering a second
    build.

### Version ↔ tag consistency

The tag is derived from `[workspace.package].version`. The workflow
extracts it (`cargo metadata` or parsing `Cargo.toml`) and verifies the
tag matches. A mismatch (tag `v0.2.0` but `Cargo.toml` says `0.1.0`) is a
hard error. This catches the case where someone bumps the tag without
bumping the manifest (or vice versa).

### Release gate

`./scripts/test-local.sh` (tests + fmt + clippy) must pass before any
artifact uploads. The workflow runs this in a "verify" job that gates
the "build" job. No artifact uploads on test failure.

### Channels: `stable` (semver) only for now; `dev` and concurrent versions deferred

- **Stable channel:** SemVer tags (`v0.1.0`, `v1.0.0`, ...). These
  become GitHub Releases with artifacts (binaries for
  Linux/macOS/Windows/BSDs as platforms are implemented).
- **Major-line concurrency (Firefox-style, e.g. `v1.1.2` and `v2`
  shipping at once):** Deferred. SemVer already expresses this — the tag
  scheme supports it mechanically (tag whatever version you release from
  whatever branch you cut it from). What it does _not_ come with is a
  maintenance commitment: supporting two live lines means backporting
  fixes to both. That is a policy decision, not a workflow feature, and
  it belongs in its own ADR when there are users who need it.
- **Dev channel:** Firefox-style `dev` builds (untagged, ephemeral) are
  **deferred**. When implemented, they will require explicit
  `retention-days` (GitHub's artifact storage is capped at 500 MB on the
  free plan, shared with packages). For now, only `stable` exists.

**LTS is deferred entirely.** `SECURITY.md` supports only the current `main`
branch pre-1.0, with no backported fixes. LTS is a support commitment
(backported security fixes, longer EOL), not a versioning scheme. When
rowser reaches 1.0 and real users depend on it, an LTS ADR will be written.

### MSRV: 1.88 (dependency-driven, not edition-driven)

The minimum supported Rust version is **1.88**, set by the newest MSRV among
the dependencies the workspace relies on (iced 0.14 requires 1.88). This is
enforced via:

- `rust-version = "1.88"` in `[workspace.package]`, inherited by all
  crates via `rust-version.workspace = true`
- CI runs `cargo clippy --workspace --all-targets --locked -- -D
  warnings -D clippy::incompatible_msrv`, which catches uses of APIs
  that broke after 1.88.
- The local development toolchain (`rust-toolchain.toml`) is pinned to
  a newer stable (for PGO and latest features), but that's separate from
  the supported floor.

**Rationale:** the floor tracks the newest MSRV among dependencies we rely
on, not the edition floor (edition 2024 only requires 1.85). Bumping it is a
deliberate decision recorded in a revision to this ADR, not an accident; when
a dependency raises its MSRV further, this number moves with it in a reviewed
commit.

## Consequences

**Positive:**

- Releases are explicit, immutable artifacts tied to a single fact (the tag).
- No duplicate builds for the same version, even if a tag is re-pushed.
- The workspace's internal coupling and the feature-gated engine are
  honestly reflected in the decision not to publish to crates.io.
- The MSRV policy is enforced mechanically, not conventionally.

**Negative:**

- Creating a release is two steps (bump version, push tag), not one.
  This is intentional: the tag is the release marker, not a silent
  manifest edit.
- The workflow is slightly more complex (version check, release-exists
  check). The complexity buys correctness.
- Free-plan artifact storage (500 MB) is finite. When `dev` channel
  is implemented, `retention-days` will be mandatory.

## Reconsideration triggers

- A crate becomes genuinely reusable (e.g. `browser-protocol` stabilizes
  and gains external users). Then revisit publishing that one crate to
  crates.io (not all of them).
- LTS becomes a user requirement post-1.0. Then write an LTS ADR.
- GitHub's artifact storage becomes a hard blocker (e.g. the binary is
  >500 MB). Then move artifacts to an external store (S3, etc.).
- The `dev` channel (Firefox-style) becomes necessary. Then implement it
  with explicit retention policies.
- Concurrent major versions become a user requirement. Then write a
  maintenance-policy ADR (backport obligations, EOL per line) — the tag
  scheme already supports it; what's missing is the commitment.
- The MSRV floor becomes a maintenance burden (e.g. a dependency
  requires 1.90). Then bump it in a reviewed commit and update
  `rust-toolchain.toml` if the new floor becomes the development target.

## Revision history

- **1.85 → 1.88**: iced 0.14 (the UI toolkit the shell is built on)
  requires Rust 1.88. From this point on the floor is dependency-driven.
