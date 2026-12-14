# AGENTS.md

Guidance for AI coding agents working in this repository.

## What this is

A security-conscious, modular browser built on Servo. Servo is consumed as
the published crates.io release (`servo` 0.9) — **do not build Servo from
source** to validate this workspace.
Documentation is in `docs/` — start at [`docs/README.md`](docs/README.md)
for the index (Diátaxis map + ADR list). Architecture rationale lives in
[`docs/explanation/architecture.md`](docs/explanation/architecture.md).

## Hard rules

1. **Stable Rust only.** No nightly, no `#![feature(...)]`. Toolchain is
    pinned in `rust-toolchain.toml`; edition 2024.
2. **No `unsafe`.** `unsafe_code = "forbid"` in the workspace lints makes it
    a compile error.
3. **Clippy must stay warning-free** (`cargo clippy --workspace --all-targets`).
4. **Never use `usize`/`isize` across a wire or in persisted data.** Use
    fixed-width types. `browser-protocol/tests/wire_format.rs` pins this.
5. **Never claim a security capability that is not enforced.** Platform
    modules report `None` until truly driven; the system fails closed.
6. **No git commits or branches** unless the user explicitly asks.

## Layout

```text
.agents/roadmap.md          # private planning notes (gitignored; read for upcoming work, never commit changes to it)
scripts/check-targets.sh    # cross-target build check (12 targets x 7 library crates; RISC-V is one RVA23 row covering the RVA22 baseline; OpenBSD and x86_64 macOS deliberately absent — see notes in the script)
scripts/pgo-build.sh        # stable PGO flow
scripts/test-local.sh       # host-arch test + fmt + clippy loop
.mega-linter.yml            # MegaLinter scope (ADR-0007): scripts/workflows/docs/config only
.cspell.json                # project spelling dictionary for cspell
crates/
  browser-protocol/         # typed IPC contract (leaf crate)
  browser-config/           # feature table + resolved config + keys module + theme preference
  browser-platform/         # os/<name>.rs + arch/ behind the Platform trait
  browser-core/             # tabs, permission broker
  browser-sandbox/          # hostile-input validation, status reporting
  browser-engine-servo/     # Servo adapter: stub (default) + real engine behind the `servo` feature (src/servo_adapter.rs; all FFI lives here)
  shell-iced/               # presentation only; validates inbound events; design tokens in src/theme.rs
  browser-entry/            # thin binary entry point
docs/                       # Diátaxis + C4 mermaid
LICENSE                     # MPL-2.0 (same as Servo)
```

Trust flows inward: shell → protocol → engine. Content is hostile on the way
back; every inbound event passes `browser-sandbox` validation.

## Conventions

- **Generic code never contains `cfg(target_os)`/`cfg(target_arch)` inline.**
  Call the `Platform` trait. OS code lives in `browser-platform/src/os/`,
  ISA code in `src/arch/`. The two axes never mix in one cfg predicate.
- **Features are runtime toggles**, declared once in
  `browser_config::FEATURES` (key/label/description/tier/default).
  Enforcement reads `is_enabled(key)`; the UI renders `rows()`. Cargo
  features are for optional dependencies only.
- **The display name is declared once**, in `browser_config::BROWSER_NAME`.
  To rename the browser, change that constant and follow the rename map in
  its doc comment (binary name, env-var prefixes, CI/docs references).
- **Dependencies**: minimal and popular; trimmed feature sets; test-only
  crates go in `[dev-dependencies]`. `cargo deny check` (config: `deny.toml`)
  enforces advisories, licenses, and sources; CI runs it when
  dependency-related files change.
- **License: MPL-2.0**, matching Servo. All crate manifests carry
  `license = "MPL-2.0"`; the full text is in `LICENSE`.
- **New public behavior needs tests**, including edge cases and both
  branches of any toggle.
- **Documentation**: keep `docs/` accurate and current. Use Diátaxis
  (tutorial / how-to / reference / explanation + ADRs). Diagrams are C4
  mermaid, updated in the same change as the code they describe. No
  ASCII/box-drawing diagrams — Mermaid only. Describe
  the current state of the system; no speculative or aspirational content
  dressed up as fact.
- **Logging**: library crates use the `log` facade only; the `rowser`
  binary installs the `env_logger` backend. Level comes from `ROWSER_LOG`
  (falling back to `RUST_LOG`), defaulting to warn+error so normal runs are
  quiet. Log sparse state transitions (topology, sandbox posture, permission
  grants, validation rejections) — never content-derived payloads (URLs may
  carry tokens; form data is user data). See ADR-0005 for the concurrency
  model this sits on.

## Current state

- `browser-engine-servo` ships **two implementations behind one seam**: the
  default stub (echoes navigation events; the vertical slice — shell →
  protocol → engine → shell — is wired and tested) and the real Servo
  adapter (`src/servo_adapter.rs`, behind the `servo` feature: the Servo
  engine on a dedicated worker thread, `select!`-multiplexed broker commands
  and event-loop waker, software rendering context). The `--servo-url <URL>`
  headless flag drives the real engine end-to-end (open one page, wait for
  the load to settle, report, exit) when built with `--features servo`.
  Nothing renders in the iced UI yet; frame export is the next milestone.
- Split-process mode is a **thread today**, not a real process. The wire
  format is already process-safe; the process split is the next milestone.
- `sandbox.os_policy` is **declared but unenforced**. Platform modules
  report `None` for containment; the broker surfaces an uncontained session.
- `os/windows.rs` is **not written yet**. Unimplemented OSes select
  `Unsupported` and fail closed.
- **Releases are tag-triggered** (ADR-0008): push `v*` → `release.yml`
  verifies tag↔version, runs `test-local.sh`, cross-builds five binaries
  (linux x86_64/aarch64 gnu, linux x86_64 musl, macOS aarch64, Windows
  x86_64) and attaches them to a GitHub Release. Portability targets beyond
  those stay compile-only in `ci.yml` — no runners exist to ship them.
- **Logging is in place** (`log` facade + `env_logger`, `ROWSER_LOG`-gated);
  media playback is **not implemented** — it is specified in
  [`docs/explanation/architecture.md`](docs/explanation/architecture.md)
  as Servo's GStreamer stack with hardware-decode preference, exposed only
  through the engine adapter when that lands.
- OpenBSD has **source support but is never build-verified**: rustup does
  not distribute its std on stable (Tier-3) and `-Z build-std` is nightly,
  which the stable-only rule forbids. Keep the selectors and pledge/unveil
  primitives in `browser-platform` honest and documented, but do not add
  OpenBSD to the build matrix or scripts — untested means labelled
  untested, never silently claimed as supported.
- Automation (ADR-0006) is **declared and gated, not wired to a driver
  protocol**: the `automation.enabled` toggle (off by default, Security
  tier) and the `browser-protocol::Request` family exist and are validated;
  WebDriver is the chosen standard (the engine ships its server),
  and CDP-style control plus frame capture wait for the Servo adapter.
- **URLs are validated fail-closed at the broker**: every URL the address
  bar or automation path asks the broker to load passes
  `browser-sandbox::validate_navigable_url` first — absolute `http`/`https`
  only, size-capped, so `file:`/`data:`/`javascript:`/`about:` can never
  reach the engine by accident (`Shell::open_tab` returns `None`,
  `Shell::navigate` returns `false`, no command on the wire).

## Validation

Host-architecture loop (fast):

```sh
./scripts/test-local.sh
```

The real Servo adapter is **off by default** so day-to-day builds and the
cross-target matrix never pay for the Servo tree. To compile or test it:

```sh
cargo build -p browser-engine-servo --features servo   # ~2100 crates; slow
cargo run -p browser-entry --features servo -- --servo-url https://example.com
```

Servo comes from crates.io; there is no local Servo tree to build. Build
only the host architecture locally — cross targets are CI's job.

Portability is CI's job (`.github/workflows/ci.yml`): the target matrix plus
`cargo-deny`. The code must stay portable at all times — never add cfg-gated
hacks that only work on one OS/arch. For a manual full sweep (slow):
`./scripts/check-targets.sh`.

CI is change-gated (ADR-0007): a workflow-level `paths` filter skips runs
for docs-only churn, and a `changes` job inside `ci.yml` skips individual
jobs when nothing relevant changed (fail-open: when in doubt, everything
runs). MegaLinter and the labeler are deliberately not path-filtered.

Repo-wide linting (shell scripts, workflows, docs, config) runs as MegaLinter
on PRs (`.github/workflows/mega-linter.yml`, scope in `.mega-linter.yml`,
ADR-0007). Rust linting is NOT duplicated there — clippy/fmt stay in the
host-checks job. Dependabot (`.github/dependabot.yml`) handles dependency
updates; PRs are labeled by path (`.github/labeler.yml`).

Do **not** build Servo from source — the crates.io release is what this
workspace consumes, and building it locally is a huge build that is not
needed.

## Pitfalls already hit (do not repeat)

- `browser-engine-servo` must not depend on `browser-sandbox` (unused-dep
  warning; the shell validates inbound events, not the engine).
- `LoadState::Progress(f32)` ⇒ the enum is `PartialEq` but never `Eq`.
- PGO: `-Cprofile-use` paths must be absolute; test binaries live under
  `target/pgo-instrumented/release/build/*/out/`.
- `cargo build -p proc-macro2` on this virtual manifest trips a cargo
  resolver bug — pre-existing, unrelated to our code.
- Cross-_linking_ binaries fails without cross-linkers; `check-targets.sh`
  builds library crates only, by design.
