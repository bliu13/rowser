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
6. **No git commits or branches** unless the user explicitly asks. When
    work is committed, it lands on a feature branch (e.g. `feat/...`) and
    reaches `main` only through a merged pull request — never directly on
    `main`, even with push bypass.
7. **The user runs every build and verification command.** Never invoke
    `cargo build/check/test/clippy/fmt/run` or `scripts/*.sh`; hand over
    the exact commands instead and mark work unverified until their run
    confirms it.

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
  browser-frames/           # process-wide render-frame store (leaf: no internal deps; log facade + bytes)
  browser-engine-servo/     # Servo adapter: stub (default) + real engine behind the `servo` feature (src/servo_adapter.rs, src/webdriver.rs; all FFI lives here)
  shell-iced/               # presentation only; validates inbound events; design tokens in src/theme.rs
  shell-cli/                # headless console REPL shell; second shell over the same broker seam
  browser-entry/            # thin binary entry point
docs/                       # Diátaxis + C4 mermaid
LICENSE                     # MPL-2.0 (the license Servo uses)
```

Trust flows inward: shell → protocol → engine. Content is hostile on the way
back; every inbound event passes `browser-sandbox` validation.

## Conventions

- **Generic code never contains `cfg(target_os)`/`cfg(target_arch)` inline.**
  Call the `Platform` trait. OS code lives in `browser-platform/src/os/`,
  ISA code in `src/arch/`. The two axes never mix in one cfg predicate.
- **Features are runtime toggles**, declared once in
  `browser_config::FEATURES` (key/label/description/tier/status/default).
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
- **Coverage is complete and non-overlapping.** Every testable behavior
  in the codebase has a test — edge cases, error paths, and both branches
  of every toggle — and any change to public behavior adds its tests in
  the same change. Each test asserts one distinct contract; when two
  tests would cover the same behavior, consolidate them instead of
  letting coverage overlap. Code gated behind another platform's `cfg`
  cannot run on the dev host: pin it at its closest testable seam rather
  than faking coverage there.
- **Tests live outside the source files they test.** Crate-root unit
  tests go in `src/tests.rs`, declared as `#[cfg(test)] mod tests;`.
  Unit tests for a module live under the crate's `src/tests/` directory,
  mirroring the module layout: `src/foo.rs` → `src/tests/foo.rs`,
  `src/os/darwin.rs` → `src/tests/os/darwin.rs`. The single file and
  directory coexist by design — one location per level of `src` — so do
  not merge them or move tests between locations. The tested module wires
  its tests with `#[cfg(test)]` and a `#[path]` attribute pointing at
  that file (e.g. `#[path = "../tests/foo.rs"] mod tests;`), so the test
  module stays a child of the code it tests — private items remain
  reachable through `use super::*`, and any `cfg` gating on the parent
  applies to its tests too. A binary root beside a `lib.rs` in the same
  package wires its tests from `src/tests/bin.rs` under the module name
  `bin_tests`, because both roots share the `src/` namespace.
  Cross-crate smoke tests over the public API live in the crate's
  top-level `tests/` directory.
- **Proofs live beside the code they pin, under the same grammar.**
  Crate-level specs go in `src/proofs.rs`; per-module specs mirror the
  module layout as `src/proofs/<module>.rs`. Declare with
  `#[cfg(verus_only)] #[rustfmt::skip] mod proofs;` — `verus_only` is set
  by `cargo verus verify`, never by an ordinary build, test, or release.
  Keep the spec-library dependency optional behind a crate feature so no
  ordinary build ever compiles it. See ADR-0013 and
  `docs/how-to/run-formal-proofs.md`.
- **Comments and documentation meet one bar**: accurate against the code
  they describe; consolidated, so every fact has one home and other
  places cross-reference it instead of repeating it; written to flow as
  prose. No session garbage — no dates, version counts, change or
  conversation references, or anything else ephemeral — and nothing
  speculative dressed up as fact. The one exception: as-of dates inside
  observation records such as the [engine-gaps
  ledger](docs/reference/engine-gaps.md), where the verification date is
  itself part of the recorded fact (the ledger's lifecycle rules require
  it). Comments explain intent, constraints, and trade-offs; they never
  restate what the code already says.
- **Documentation**: keep `docs/` current. Use Diátaxis (tutorial /
  how-to / reference / explanation + ADRs). Diagrams are C4 mermaid,
  updated in the same change as the code they describe. No
  ASCII/box-drawing diagrams — Mermaid only.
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
  the load to settle — plus a bounded post-completion paint window so
  `--screenshot-out` captures the loaded page's frame, not the pre-load
  blank — then report and exit) when built with `--features servo`;
  `--screenshot-out <PATH>` writes the last rendered frame as a PPM. Worker
  shutdown is bounded everywhere (`join_worker_bounded` +
  `TEARDOWN_DEADLINE`): a wedged engine is abandoned with a loud diagnostic
  rather than hung on (ADR-0001 revision history).
- **Frame export is wired**: the engine paints each view every pump
  iteration, publishes the RGBA pixels into the process-wide
  `browser-frames` store, and announces them with a `FrameReady` event
  carrying only the store name and byte size (zero-copy rule); the iced shell pulls the
  frame and renders it in the viewport via `Handle::from_rgba` (no codec in
  the path). A loading placeholder shows the tab URL until the first frame
  lands. The same frame backs driver capture (see the automation bullet).
  Favicons ride the same seam: the engine normalizes an icon to RGBA, stores
  it under `favicon-{id}`, and announces it with `FaviconChanged` (a `None`
  handle clears); the tab strip renders it at a fixed small size.
- Split-process mode is wired through **Servo's own multiprocess machinery**,
  not hand-rolled (ADR-0001): with `--features servo`, `SpawnMode::Split`
  sets Servo's runtime preference (`opts.multiprocess = true`), so Servo
  re-execs this binary with `--content-process <token>` for each content
  process. Both entry binaries dispatch that pair through
  `browser_engine_servo::maybe_run_content_process` before any startup work;
  the stub build has no content processes and reports a stray pair instead.
  Containment is wired too, but as a separate gated switch (ADR-0001 item 3):
  `browser_sandbox::content_confinement` ANDs the `sandbox.os_policy` toggle
  with the mirrored availability matrix *and* the platform's chain-health
  answer (`engine_sandbox_activatable`; chain health and the
  `ROWSER_CONTENT_SANDBOX=1` override are detailed under the
  `sandbox.os_policy` bullet below), the shell passes that decision into
  `spawn()` (the engine crate cannot see the platform layer), and the
  adapter applies it only where content really runs in its own process.
  Fail-closed all three ways: intent without a primitive would panic Servo's
  content process at activation outside its profile set; availability
  without a healthy chain would kill content at activation; either without
  intent would override the user's toggle.
- `sandbox.os_policy` is **enforced where supported, reported everywhere**:
  `browser-platform` mirrors Servo's content-process containment matrix over
  two never-mixed axes (OS modules + ISA modules), combined fail-closed by
  `engine_sandbox_support()` — gaol-backed seccomp+namespaces on x86-64
  Linux, Seatbelt on x86-64 macOS, nothing elsewhere (Windows, BSDs, Redox,
  RISC-V, and every aarch64 target including Apple Silicon). Availability is
  not health: a separate per-OS fact (`engine_sandbox_activatable`) declines
  activation on x86-64 Linux, whose gaol chain is known to kill content
  (ADR-0001 revision history); `ROWSER_CONTENT_SANDBOX=1` forces it. The
  headless posture report states availability, toggle intent, chain health,
  topology, and engine ability as separate claims — it says *declined*,
  never "toggle off", when the toggle is on; where Servo cannot contain it
  spawns content unsandboxed even with `opts.sandbox` on — mirror that
  honestly, never imply parity (rule 5).
- `os/windows.rs` **exists**: it names the OS truthfully and reports no
  containment on either axis — AppContainer is documented but undriven, and
  Servo has no Windows content-process profile at all. `Unsupported` remains
  the fallback for any OS rowser does not build for.
- **Releases are tag-triggered** (ADR-0008): push `v*` → `release.yml`
  verifies tag↔version, runs `test-local.sh`, cross-builds five binaries
  (linux x86_64/aarch64 gnu, linux x86_64 musl, macOS aarch64, Windows
  x86_64) and attaches them to a GitHub Release. Portability targets beyond
  those stay compile-only in `ci.yml` — no runners exist to ship them.
- **Logging is in place** (`log` facade + `env_logger`, `ROWSER_LOG`-gated);
  media playback is **opt-in and unverified**: Servo's crates.io release
  compiles a dummy media backend unless asked otherwise, so the `media`
  cargo feature on `browser-engine-servo` (implying `servo`, passed
  through by `browser-entry`) switches it to Servo's GStreamer stack —
  the build host then needs GStreamer >= 1.18 dev files. It is specified
  in [`docs/explanation/architecture.md`](docs/explanation/architecture.md)
  as Servo's GStreamer stack with hardware-decode preference, delegated to
  the engine adapter.
- OpenBSD has **source support but is never build-verified**: rustup does
  not distribute its std on stable (Tier-3) and `-Z build-std` is nightly,
  which the stable-only rule forbids. Keep the selectors and pledge/unveil
  primitives in `browser-platform` honest and documented, but do not add
  OpenBSD to the build matrix or scripts — untested means labelled
  untested, never silently claimed as supported.
- Automation (ADR-0006) is **declared, gated, served for capture, and wired to
  a standard driver protocol**: the `automation.enabled` toggle (off by
  default, Security tier) and the `browser-protocol::Request` family exist and
  are validated; WebDriver is the chosen standard. `--webdriver-port <PORT>`
  (`servo` feature) starts Servo's own WebDriver server behind the adapter
  (`src/webdriver.rs`): the engine loop drains driver commands alongside
  broker commands, acks input events per the message contract, and refuses
  `NewWindow` in v1 (view ids belong to the broker's allocation). With the
  port given, the short-lived modes also stay alive for the driver until it
  shuts the session down or a termination signal ends them (ledger EG-09).
  Dialog tracking, script-evaluation interrupts, and real window geometry
  are documented v1 gaps. The toggle is declared on whenever the server
  runs, so reports never understate a session. `Request::CaptureFrame` remains served:
  each request carries its own reply channel (ADR-0006, Servo's embedder
  pattern) and the broker answers exactly once on it — `Reply::Ok` with the
  store descriptor of the frame the engine last announced for that view
  (consumed on answer, so a capture is never served twice),
  `Reply::Unavailable` when it has not painted yet, or `Reply::Refused` when
  the gate is off or the view is unknown. The typed seam still has no caller
  outside this repo, so its descriptor reaches the caller in-process rather
  than over the wire.
- **URLs are validated fail-closed at the broker**: every URL the address
  bar or automation path asks the broker to load passes
  `browser-sandbox::validate_navigable_url` first — absolute `http`/`https`
  only, size-capped, so `file:`/`data:`/`javascript:`/`about:` can never
  reach the engine by accident (`Shell::open_tab` returns `None`,
  `Shell::navigate` returns `false`, no command on the wire).
- A **second shell exists as a portability proof**: `crates/shell-cli` drives
  the same engine/broker seam from a headless console REPL (no frames, no
  iced). Its wiring deliberately duplicates `shell-iced`'s broker path
  instead of sharing a base crate, so drift between the two frontends stays
  visible. The binary installs no logging backend — `log` calls are quiet
  no-ops and the REPL reports on stdout.
- **Termination signals wind the session down; they don't kill it** (unix):
  `rowser` watches SIGINT/SIGTERM in a watcher thread (`browser-entry`'s
  `signals` module — `signal-hook`'s safe iterator, since the workspace
  forbids `unsafe`). The first signal is recorded: every mode finishes its
  bounded teardown and report (`--servo-url` says `load: interrupted`, the
  windowed shell exits on the next poll) and leaves with the shell-convention
  status (128 + signum); a second one forces an immediate exit. Content
  processes keep the default disposition, so a terminal Ctrl-C reaps them at
  once while the parent winds down on its own terms. The console REPL has no
  watcher deliberately: it blocks on stdin reads a polled flag cannot wake,
  and the default disposition is what shell tools do.

## Validation

These commands are run by the **user**, not the agent (hard rule 7).

Host-architecture loop (fast):

```sh
./scripts/test-local.sh
```

The real Servo adapter is **off by default** so day-to-day builds and the
cross-target matrix never pay for the Servo tree. To compile or test it:

```sh
cargo build -p browser-engine-servo --features servo   # slow: Servo's dependency tree dominates
cargo run -p browser-entry --features servo -- --servo-url https://example.com
# add --screenshot-out /tmp/shot.ppm to write the last frame as a PPM
# add --webdriver-port <PORT> to host Servo's WebDriver server for external drivers
# use --features media instead of servo for Servo's GStreamer backend (it
# implies servo; needs system GStreamer >= 1.18 dev files — playback is
# otherwise a silent no-op via Servo's dummy backend)
# the servo-gated end-to-end tests: the white-page gate (servo_url_smoke),
# the fixture render checks (servo_render_fixtures), and the bounded
# termination gate (signal_shutdown, unix-only)
cargo test -p browser-entry --features servo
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

## Pitfalls already hit (do not repeat)

- `browser-engine-servo`'s `browser-sandbox` dep is servo-gated on purpose:
  its only consumer is the WebDriver seam's `LoadUrl` URL check. The engine
  never imports sandbox to police broker-path commands (the shells validate
  those). If an unused-dep warning shows up in a stub build, fix the gating
  — do not remove the dependency.
- `LoadState::Progress(f32)` ⇒ the enum is `PartialEq` but never `Eq`.
- PGO: `-Cprofile-use` paths must be absolute; test binaries live under
  `target/pgo-instrumented/release/build/*/out/`.
- `cargo build -p proc-macro2` on this virtual manifest trips a cargo
  resolver bug — pre-existing, unrelated to our code.
- Cross-*linking* binaries fails without cross-linkers; `check-targets.sh`
  builds library crates only, by design.
