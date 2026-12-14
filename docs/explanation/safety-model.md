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
    validation rejects unknown views and absurd bounds; disabling it relaxes
    size ceilings but never the unknown-view rejection.
3. **Kernel level** — the platform layer reports which containment
    primitive an OS actually offers (seccomp+namespaces, Capsicum,
    pledge/unveil, Seatbelt, AppContainer) and fails closed when nothing can
    be enforced. A module must never claim a sandbox it cannot drive.

## Why fail closed is the default

Every "I don't know / not implemented yet" path in this codebase resolves
to the least-privileged honest answer:

- `Unsupported` platform → no sandbox reported, no reduced-privilege spawn.
- Unknown view id in an event → rejected, unconditionally.
- `permissions.brokered` off → still rejects unknown tabs; duplicates become
  possible, which is exactly the documented downgrade.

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
  derived payloads never are. A normal run is silent unless `ROWSER_LOG`
  opts in, so diagnostics do not become a data leak.

## Concurrency as a safety property

The threading model is part of the safety story, not just performance:
content work runs on a worker thread (later process) that shares no mutable
state with the broker; the only channel between them is typed protocol
messages that pass validation. There is no executor, no runtime, and no
`unsafe` in scheduling code — the concurrency model is auditable in one read
(ADR-0005).
