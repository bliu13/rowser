# Explanation: architecture

C4 model with Mermaid. For enforceable standards see [`AGENTS.md`](../../AGENTS.md).

## Level 1 — System Context

```mermaid
graph TB
    user["Browser user"]
    rowser["rowser"]
    web["Web servers (untrusted content)"]
    os["OS kernel (Linux, FreeBSD, macOS, Windows, ...)"]

    user --> rowser
    rowser -->|"HTTP(S), DNS"| web
    rowser -->|"syscalls, sandbox primitives"| os
```

Containment is delegated to kernel-enforced policy (seccomp/Landlock,
Capsicum, pledge/unveil, Seatbelt, AppContainer) rather than hand-rolled
memory safety — the approach Chromium and Firefox take.

## Level 2 — Containers

Split mode is a thread today; the dashed boundary is the intended process
split, which the same contract already supports. Concurrency is OS threads +
typed channels (ADR-0005): the engine worker is a separate thread, and the
only thing crossing the boundary is protocol messages.

```mermaid
graph TB
    subgraph broker["Privileged broker (UI thread)"]
        shell["shell-iced"]
        core["browser-core"]
        sandbox["browser-sandbox"]
        config["browser-config"]
    end
    subgraph worker["Engine worker (thread today, process later)"]
        engine["browser-engine-servo (stub; real Servo behind the servo feature)"]
    end
    proto["browser-protocol"]
    platform["browser-platform"]

    shell --> core
    shell --> sandbox
    shell --> engine
    core --> proto
    core --> config
    sandbox --> proto
    sandbox --> config
    sandbox --> platform
    engine --> proto
    engine --> config
    shell -.->|"typed channels"| proto
    proto -.->|"typed channels"| engine
```

Trust flows inward; **content is hostile on the way back** — every inbound
event passes sandbox validation before the broker applies it.

The same channel seam is the browser's automation surface: an external
driver (test harness or LLM) reaches the shell through injected channels and
speaks `browser-protocol` messages. `crates/browser-entry/tests/headless_smoke.rs`
is the headless CI smoke test that proves this path works without a display
(see ADR-0005; the control protocol decision is ADR-0006).

## Media delegation

Audio/video playback is delegated entirely to Servo's media stack
(`components/media`: GStreamer backend, player, device monitoring, WebRTC).
rowser exposes it through the engine adapter and never reimplements decoders,
sinks, or device enumeration.

Hardware decode is preferred (VA-API/VDPAU on Linux, VideoToolbox on macOS,
Media Foundation on Windows) with a mandatory software-decode fallback;
the engine's backend selects the element. Codec libraries and GPU drivers
are untrusted C surfaces fed content-derived bitstreams, so decode runs
inside the sandboxed content process — contained by the same isolation and
kernel sandbox as everything else, never trusted by the broker (see
[`threat-model.md`](threat-model.md)).

## Level 3 — Components (browser-platform)

Two orthogonal axes, never mixed into one cfg predicate:

```mermaid
graph TB
    lib["lib.rs: cfg selector table + Platform trait"]
    os["os.rs: single OS gating point"]
    unix["os/unix.rs, os/darwin.rs"]
    win["os/windows.rs (to come)"]
    arch["arch.rs: ISA landing zone"]

    lib --> os --> unix
    os -.-> win
    lib --> arch
```

Audit rule: "what happens on OS X" = one selector line + one file.

## Why

- **One contract crate**: IPC is where browsers get hurt. Fixed-width wire
  types + hostile-input validation + wire-format tests, mirroring Servo's
  embedder boundary and Chromium's mojo.
- **Policy out of the shell**: UI code is the most-edited part; invariants
  live in small, rarely-touched crates.
- **Runtime feature toggles, not cfg flags**: a settings UI cannot serve
  compile-time features. Mirrors Servo's prefs pattern.
- **Safe Rust only**: the engine's memory-safety story is Servo's job,
  quarantined in one adapter crate; our code stays fully auditable.

## Known gaps

`sandbox.os_policy` unenforced; split mode is a thread; `os/windows.rs`
unwritten; OpenBSD source-compatible but untested (no stable rustup std);
media playback unimplemented (specified in [Media delegation](#media-delegation)
above as Servo's GStreamer stack, hardware-decode preferred, software
fallback mandatory).
