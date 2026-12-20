# Explanation: safety model

What "safe and secure" means concretely in this workspace, and why each
mechanism is mechanical rather than conventional.

## Three layers

1. **Language level** — stable Rust, edition 2024, no `unsafe` anywhere.
    Enforced by `[workspace.lints.rust] unsafe_code = "forbid"`, which makes
    any `unsafe` block a compile error, not a warning. Nightly features are
    banned by the same rule of engagement: if stable cannot express it, the
    design is wrong, not the toolchain.
2. **Policy level** — the permission broker (`browser-core`) and hostile
    input validation (`browser-sandbox`). Content can _request_; only the
    broker records grants, and only for tabs it already knows about. Strict
    validation rejects unknown views and oversized payloads; disabling it
    relaxes size ceilings but never the unknown-view rejection.
3. **Kernel level** — the platform layer reports which containment
    primitive an OS actually offers (seccomp+namespaces, Landlock,
    Capsicum, pledge/unveil, Seatbelt, AppContainer) and fails closed when
    nothing can be enforced. A module must never claim a sandbox it cannot
    drive.

## Mirroring the engine's containment matrix

Content-process containment is Servo's machinery to drive (ADR-0001), and
rowser mirrors its support matrix honestly instead of guessing at it. The
matrix spans two axes that stay separate until they meet in one plain
code path:

- **OS axis** (`browser-platform`'s `os/` modules): Servo's gaol-backed
  kernel sandbox covers x86-64 Linux and its Seatbelt profile covers x86-64
  macOS. Elsewhere there is nothing to mirror: Windows, Android, arm,
  and RISC-V get content processes spawned _unsandboxed_, and those
  processes panic instead of running if sandbox activation is explicitly
  requested. iOS refuses the process split outright, exiting at spawn
  rather than launching any content process. gaol ships no enforcing
  backend for the BSDs — its FreeBSD stub transfers no capabilities — or
  for Redox. `os/windows.rs` exists to report that truthfully: AppContainer
  is documented as the Windows mechanism, nothing is driven, so both
  containment answers are `None` rather than a claimed capability.
- **ISA axis** (`browser-platform`'s `arch/` modules): only x86-64 is
  within the engine's matrix. Servo skips every gaol-backed path on
  aarch64 — Apple Silicon Macs and ARM Linux alike would run content
  unsandboxed — and RISC-V and 32-bit arm are outside as well, no matter
  which OS pairs with them.

`engine_sandbox_support()` combines the axes and fails closed wherever
either says no. The distinction the reports must always keep: that function
answers _availability_ — what Servo could contain content with on this
machine if content ran in its own process. It never answers _enforcement_:
enforcement is a separate gated decision (`content_confinement` ANDs the
availability answer with the `sandbox.os_policy` toggle and the chain-health
answer (`engine_sandbox_activatable()`), and confinement applies only where
content really runs in its own process). A chain that exists but is known
unhealthy — x86-64 Linux's gaol fork chain, see ADR-0001 — declines by
default unless forced with `ROWSER_CONTENT_SANDBOX=1`. So every report
(headless startup, logs) states availability, intent, chain health, and
outcome as separate claims.

## Why fail closed is the default

Every "I don't know / not implemented yet" path in this codebase resolves
to the least-privileged honest answer:

- `Unsupported` platform → no sandbox reported, no reduced-privilege spawn.
  (Every OS rowser builds for now selects a real module; the fallback stays
  for anything new.)
- Unknown view id in an event → rejected, unconditionally.
- `permissions.brokered` off → still rejects unknown tabs and still dedupes
  grants identically in both modes; what disappears is the user-decision
  step — a request grants itself — which is exactly the documented
  downgrade.

The alternative — optimistic defaults — turns every gap into a silent
security regression. Browsers that shipped "best effort" sandboxes learned
this the expensive way.

## What is delegated away

Memory safety of untrusted web content is Servo's job, isolated behind
`browser-engine-servo`. Our contract with it is the typed protocol: if Servo
is compromised, the broker still sees only validated `Command`/`Event`
values, never raw pointers or pixels.

The packaging/MAC environment (Flatpak, Snap, containers, SELinux/AppArmor)
is a fourth, external layer we detect and adapt to rather than provide —
see [`deployment-environments.md`](deployment-environments.md).

## Auditability as a security property

Structure is a security control, not a style preference:

- One crate per responsibility; dependency arrows point inward only.
- OS/ISA code lives in named modules behind flat selector tables, so a
  reviewer can answer "what happens on platform X" in one file read.
- Wire formats are pinned by tests (`tests/wire_format.rs`), so a refactor
  cannot silently change what crosses a boundary.
- The feature table is the single source of truth for both enforcement and
  UI, so the screen and the code cannot drift.
- Logging is sparse and security-aware: state transitions (topology, sandbox
  posture, permission grants, validation rejections) are logged; content-
  derived payloads never are. A normal run carries warnings and errors only;
  info-level diagnostics stay opt-in through `ROWSER_LOG`, so the everyday
  log stays free of both noise and data.

## Concurrency as a safety property

The threading model is part of the safety story, not just performance:
content work runs on a worker thread (later process) that shares no mutable
state with the broker; the only channel between them is typed protocol
messages that pass validation. There is no executor, no runtime, and no
`unsafe` in scheduling code — the concurrency model is auditable in one read
(ADR-0005).
