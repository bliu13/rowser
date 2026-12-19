# 1. Process model: single process now, split broker at the same boundary

**Status:** accepted (topology and enforcement both wired; enforcement is
gated on per-platform availability and the `sandbox.os_policy` toggle)

## Context

Browsers sit on a spectrum from single-process to full multi-process with
OS-level sandboxing. The question was whether to build both shapes, and how
other engines handle it.

Evidence gathered:

- **Servo** is multi-process by design (browser/server/content processes
  with IPC), but its embedding API also allows single-process-ish setups;
  the embedder boundary is the thing that stays stable.
- **Chromium** runs the classic split: a privileged browser process and
  sandboxed renderer processes, communicating over Mojo. The split is not
  optional — it is the security architecture.
- **Firefox** uses Electrolysis (e10s): a parent process and content
  processes, with Fission progressively moving more into content processes.

All three converged on the same shape: **one typed IPC contract between a
privileged broker and untrusted content workers**, with the contract — not
the process topology — being the stable boundary.

Servo's embedder API has since stabilized around its own multiprocess mode,
which settles how the real split gets built:

- Servo ships `multiprocess` as a cargo feature gating its content-process
  machinery (`UnprivilegedContent`, `spawn_multiprocess`, an `ipc-channel`
  one-shot handshake, and process re-exec). The topology is a _runtime_
  preference: `Opts::default()` sets `multiprocess: false`, and with it
  false Servo skips its content-process path entirely.
- Containment is already implemented where supported: x86-64 Linux and
  x86-64 macOS profiles built on `gaol`; everywhere else (Windows, Android,
  iOS, every ARM/RISC-V target, and every aarch64 target) Servo spawns
  content unsandboxed — see the revision history below.
- Multiprocess mode is selected inside Servo's own process management, not
  through the embedder boundary our adapter occupies.

## Decision

1. Build the **single-process and split shapes on top of the same
    `browser-protocol` contract**, so moving from one to the other is an
    infrastructure change (channel transport), not a redesign.
2. Today's `SpawnMode::Split` is a **thread**, not a process. This is
    accepted explicitly: it exercises the contract and the broker wiring at
    zero OS risk, and the wire format is already process-safe (fixed-width
    types, hostile-input validation). *(Superseded for the Servo build —
    Split now drives Servo's multiprocess runtime preference and content
    runs in real child processes; see the revision history. The stub build
    is still a thread.)*
3. Real process split + kernel sandbox enforcement (seccomp/Landlock on
    Linux, Capsicum on FreeBSD, pledge/unveil on OpenBSD) lands behind the
    `process.model.split` and `sandbox.os_policy` feature flags.
4. The real split **integrates Servo's own multiprocess mode rather than
    hand-rolling a parallel one**: enable the cargo feature _and_ its
    runtime preference (the feature alone leaves content in-process), wire
    our protocol seam to Servo's process manager, and mirror its containment
    support matrix — `sandbox.os_policy` reports what Servo actually
    contains per platform, never a broader claim. A hand-rolled split would
    duplicate `ipc-channel` plumbing, process re-exec, and sandbox profiles
    that Servo already maintains, and would drift from upstream as Servo
    evolves.

## Consequences

**Positive:** the vertical slice (shell → protocol → engine → shell) is
testable now; the contract is proven before any process boundary depends on
it; aligning with Chromium/Servo/Firefox topology means future contributors
and embedders recognize the shape; integrating instead of hand-rolling means
no duplicated IPC/sandbox work and a containment story maintained upstream.

**Negative / costs:** a thread split gives false comfort if anyone mistakes
it for containment — mitigated by the platform layer reporting honestly
(`confine_at_spawn: false` today) and by documentation calling this out.
Two spawn modes mean two code paths to keep tested; both are covered.
Integration inherits Servo's platform support matrix: Windows and ARM
targets get no sandboxed content process until upstream supports them, and
our docs must say so plainly rather than implying parity. Enabling
multiprocess also changes Servo's thread topology, which will require
revisiting the adapter's `select!` event-loop multiplexing and the frame
store's crossing strategy.

## Reconsideration triggers

- When `browser-engine-servo` renders real pages, the thread mode must be
  replaced or the tradeoff re-argued with measured crash-containment data.
- If Servo's multiprocess mode is removed or destabilizes upstream, the
  hand-rolled split returns to the table with the argument above.
- If our protocol seam proves unable to express Servo's process manager
  messages (its `UnprivilegedContent` family is richer than our `Command`),
  the seam grows a transport-specific layer rather than replacing the
  contract.

## Revision history

- **Enforcement wired, gated on availability**: decision item 3's plumbing
  landed. `SpawnMode::Split` plus the `sandbox.os_policy` toggle plus a
  containment primitive for this OS+ISA pair now drive Servo's own sandbox
  profiles (`opts.sandbox`): the shell decides —
  `browser_sandbox::content_confinement` ANDs the toggle with the mirrored
  availability matrix, because the engine crate cannot see the platform
  layer — and the adapter only applies confinement where content really
  runs in its own process. The gate is fail-closed in both directions:
  intent without a primitive would panic Servo's content process at sandbox
  activation outside its gaol-backed set, and availability without intent
  would override the user's toggle. Reports state availability, intent,
  topology, and engine ability as separate claims; the feature table marks
  both keys enforced now that code reads them.
- **Process split wired (topology only)**: `SpawnMode::Split` now sets
  Servo's runtime preference (`opts.multiprocess = true`) in builds with the
  `servo` feature, so Servo spawns real content processes through its own
  machinery — it re-execs `current_exe()` with `--content-process <token>`
  (an `ipc-channel` one-shot handshake), and both entry binaries dispatch
  that pair through `browser_engine_servo::maybe_run_content_process`
  before any startup work. `opts.sandbox` deliberately stays false: kernel
  containment is decision item 3, a separate switch, so split content is
  crash-isolated but unsandboxed and reports keep saying exactly that.
  The anticipated revisit of the adapter's `select!` multiplexing and the
  frame store's crossing proved moot: Servo 0.9's embedder path (`webview.rs`)
  has no multiprocess branches — paint and WebRender stay in the browser
  process, so the frame store never crosses a boundary, and the embedder
  event-loop waker is unchanged. `InProcess` keeps Servo single-process; the
  stub build still runs both modes on threads.
- **Containment matrix corrected**: the Context above originally claimed
  unsupported platforms "hard-exit rather than run unsandboxed content".
  Servo 0.9's source shows otherwise: `spawn_multiprocess` spawns content
  *unsandboxed* on every platform outside its gaol-backed set (Windows,
  Android, every ARM/RISC-V target, and aarch64 on all OSes — iOS aside,
  which refuses multiprocess outright), and the content process only panics
  if `Opts.sandbox` is explicitly enabled. The decision is unchanged; the
  matrix mirrored in `browser-platform` now reflects the source.
