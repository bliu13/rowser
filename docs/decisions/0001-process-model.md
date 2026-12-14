# 1. Process model: single process now, split broker at the same boundary

**Status:** accepted (split mode is a thread today; process split is the
next milestone)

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

## Decision

1. Build the **single-process and split shapes on top of the same
    `browser-protocol` contract**, so moving from one to the other is an
    infrastructure change (channel transport), not a redesign.
2. Today's `SpawnMode::Split` is a **thread**, not a process. This is
    accepted explicitly: it exercises the contract and the broker wiring at
    zero OS risk, and the wire format is already process-safe (fixed-width
    types, hostile-input validation).
3. Real process split + kernel sandbox enforcement (seccomp/Landlock on
    Linux, Capsicum on FreeBSD, pledge/unveil on OpenBSD) lands behind the
    `process.model.split` and `sandbox.os_policy` feature flags.

## Consequences

**Positive:** the vertical slice (shell → protocol → engine → shell) is
testable now; the contract is proven before any process boundary depends on
it; aligning with Chromium/Servo/Firefox topology means future contributors
and embedders recognize the shape.

**Negative / costs:** a thread split gives false comfort if anyone mistakes
it for containment — mitigated by the platform layer reporting honestly
(`confine_at_spawn: false` today) and by documentation calling this out.
Two spawn modes mean two code paths to keep tested; both are covered.

## Reconsideration triggers

- When `browser-engine-servo` renders real pages, the thread mode must be
  replaced or the tradeoff re-argued with measured crash-containment data.
- If Servo's embedding API stabilizes around its own process model, defer
  to it rather than inventing a parallel one.
