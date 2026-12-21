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
memory safety — the approach Chromium and Firefox take. The list names
mechanisms per OS family, not a claim that rowser drives them all: the
platform layer reports what an OS actually offers and fails closed when
nothing can be enforced ([safety-model.md](safety-model.md)).

## Level 2 — Containers

With the `servo` feature, Split mode runs real content processes: Servo's
multiprocess machinery re-execs the binary with `--content-process <token>`
for each child, and both entry binaries dispatch that pair before any shell
startup. The stub build still runs both modes as threads. Concurrency is OS
threads + typed channels (ADR-0005): the broker's seam carries only protocol
messages; content processes sit behind Servo's own IPC. Whether they are
kernel-confined depends on the `sandbox.os_policy` toggle and this OS+ISA
pair having a profile — enforcement is gated on both (see Known gaps).

```mermaid
graph TB
    subgraph broker["Privileged broker (UI thread)"]
        shell["shell-iced"]
        cli["shell-cli (headless console REPL)"]
        core["browser-core"]
        sandbox["browser-sandbox"]
        config["browser-config"]
    end
    subgraph worker["Engine worker (thread; Servo split adds content processes)"]
        engine["browser-engine-servo (stub; real Servo behind the servo feature)"]
    end
    content["Servo content process (re-exec'd child, Split mode + servo feature only; kernel-confined where the platform supports it)"]
    proto["browser-protocol"]
    platform["browser-platform"]
    frames["browser-frames (process-wide frame store)"]

    shell --> core
    shell --> sandbox
    shell --> engine
    shell --> frames
    shell --> config
    cli --> core
    cli --> sandbox
    cli --> engine
    cli --> config
    core --> proto
    core --> config
    sandbox --> proto
    sandbox --> config
    sandbox --> platform
    engine --> proto
    engine --> config
    engine --> frames
    engine -->|"servo feature"| sandbox
    engine -.->|"Servo's own IPC; content never crosses the broker seam"| content
    shell -.->|"typed channels"| proto
    cli -.->|"typed channels"| proto
    proto -.->|"typed channels"| engine
```

The broker side has two frontends: `shell-iced` (windowed) and `shell-cli`
(headless console REPL). Both host the same `browser-core` broker over the
same typed seam; the console renders no frames and hosts no driver server.
The wiring between them is deliberately duplicated — a shared "shell base"
would hide exactly the drift the pair exists to detect.

Trust flows inward; **content is hostile on the way back** — every inbound
event passes sandbox validation before the broker applies it.

Rendered frames never ride the event channel: the engine publishes RGBA
pixels into the process-wide `browser-frames` store and announces them with a
`FrameReady` event carrying the frame's name and size, never its bytes; the
shell pulls the frame when it needs to render. Painting (WebRender) stays in
the browser process even in Servo's split mode — content processes do not
paint — so the store remains a plain in-process shared store even when
content runs in child processes. The store name is already an IPC-safe
descriptor, so pixels that ever do cross a boundary could move behind a
shared-memory handle without a protocol change.

The same channel seam is the browser's automation surface: an external
driver (test harness or LLM) reaches the shell through injected channels and
speaks `browser-protocol` messages; the seam is proven without a display by
`shell-iced`'s tests, and the headless binary is smoke-tested as a subprocess
in `crates/browser-entry/tests/headless_smoke.rs` (see ADR-0005; the control
protocol decision is ADR-0006).

State reads that need an answer (`Request::CaptureFrame`) carry their own
reply channel (ADR-0006), following Servo's embedder pattern: the request
_is_ the correlation, so there is no request-id bookkeeping and the same
shape works unchanged across threads and processes. The answer is a
`FrameHandle` descriptor naming the frame-store entry, so capture obeys the
same zero-copy rule as rendering: pixels never ride the channel. A capture
is answered once per frame — the descriptor is consumed, so a repeat request
for the same frame gets `Reply::Unavailable`, distinct from `Reply::Refused`
(the gate is off, or the view was never issued).

The runtime view of this seam — what crosses it at spawn, per pump tick,
and teardown, with backpressure and teardown behaviour — is traced in
[`shell-engine-integration.md`](shell-engine-integration.md); how user input
crosses it is [`input-handling.md`](input-handling.md).

## Media delegation

Audio/video playback is delegated entirely to Servo's media stack
(`components/media`: GStreamer backend, player, device monitoring, WebRTC).
rowser exposes it through the engine adapter and never reimplements decoders,
sinks, or device enumeration.

Hardware decode is preferred (VA-API/VDPAU on Linux, VideoToolbox on macOS,
Media Foundation on Windows) with a mandatory software-decode fallback;
the engine's backend selects the element. Codec libraries and GPU drivers
are untrusted C surfaces fed content-derived bitstreams, so decode is
designed to run inside the content process — contained by the same process
isolation and, where the platform supports it, the kernel sandbox — and
never trusted by the broker (see [`threat-model.md`](threat-model.md)).

Status: playback is opt-in and unverified. Servo's crates.io release does
not enable its GStreamer feature anywhere on its own, so a plain build
compiles Servo's dummy media backend — playback silently does nothing.
The `media` cargo feature on `browser-engine-servo` switches the backend;
the build host then needs GStreamer >= 1.18 development files, and runtime
decoding needs decoder plugins installed. Hardware-decode preference is
whatever Servo's pipeline selection makes from the plugins present —
rowser claims nothing beyond that. See [Known gaps](#known-gaps).

Media session _reporting_ is separate from playback and not opt-in: when a
page sets `navigator.mediaSession` state (or a media element reports a
title), Servo's delegate callback becomes the protocol's
`Event::MediaMetadata` / `Event::MediaPlaybackState`, validated like any
other content-supplied text, accumulated per tab (`browser_core::MediaState`),
and rendered by the console shell's `tabs` listing. Position state is
deliberately not on the wire yet — see `Event::MediaMetadata`'s doc comment
for the rationale and the coalescing plan. The iced shell stores the snapshot
but does not render it yet. In servo builds these events flow with or
without the `media` feature: they describe what the page says about its
media session, not whether audio actually plays.

## Level 3 — Components (browser-platform)

Two orthogonal axes, never mixed into one cfg predicate:

```mermaid
graph TB
    lib["lib.rs: cfg selector table + Platform trait"]
    os["os.rs: single OS gating point"]
    unix["os/unix.rs, os/darwin.rs"]
    win["os/windows.rs: honest AppContainer posture"]
    arch["arch.rs + per-ISA modules: engine containment facts"]

    lib --> os --> unix
    os --> win
    lib --> arch
```

Audit rule: "what happens on OS X" = one selector line + one file.

The two axes meet in exactly one place — `engine_sandbox_support()`, plain
code over the OS module's engine answer and the ISA module's support fact —
mirroring Servo's content-process containment matrix (gaol on x86-64 Linux,
Seatbelt on x86-64 macOS, nothing elsewhere — every aarch64 target included)
without ever mixing axes into one cfg predicate. This axis answers
availability; enforcement is a separate gated decision (`content_confinement`:
toggle AND availability AND chain health — `engine_sandbox_activatable()`,
declined on x86-64 Linux, ADR-0001 — applied only to real content processes).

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

Engine limitations — where Servo itself deviates or falls short — are
tracked with stable IDs in [engine-gaps.md](../reference/engine-gaps.md).
This section records rowser-side and platform status only.

- `sandbox.os_policy` enforcement is wired but platform-gated: split content
  is confined only when the toggle is on, the mirrored matrix has a profile
  for that OS+ISA pair (x86-64 Linux and x86-64 macOS), and that chain is
  healthy enough to activate — x86-64 macOS activates, x86-64 Linux declines
  by default because its gaol chain is known unhealthy (ADR-0001); everywhere
  else it stays unsandboxed, and the stub build's split is still a thread.
  Windows reports no containment on either axis (`os/windows.rs` names the OS
  truthfully but drives nothing; engine side tracked as EG-08). OpenBSD is
  source-compatible but untested (no stable rustup std).
- Automation is declared and gated; frame capture is served over the request's
  reply channel, with Servo's WebDriver server available behind
  `--webdriver-port` (ADR-0006); no CDP-style DOM or network surface yet. A
  driver session attaches to a page that is already open — upstream,
  `NewSession` never creates one (EG-09 in [engine-gaps.md](../reference/engine-gaps.md))
  — so every mode keeps a browser alive for the driver; `NewWindow` stays
  refused (view ids belong to the broker's allocation). Per-mode session
  lifecycles are documented in [cli.md](../reference/cli.md).
- Media playback is opt-in only — the `media` cargo feature switches Servo
  from its dummy backend (silent no-op; the default) to its GStreamer stack,
  unverified on hardware (specified in [Media delegation](#media-delegation)
  above as Servo's GStreamer stack, hardware-decode preferred, software
  fallback mandatory); media session reporting (metadata + playback state) is
  wired through the protocol but unverified — position state is deferred
  until a seek UI needs it, and the iced shell stores the per-tab snapshot
  without rendering it yet.
- Cursor shape and animation indicators reach the broker as nothing: the
  shells have no window-cursor API to render with (iced 0.14 exposes none),
  and Servo's "keep spinning while content animates" contract is already met
  by the per-iteration paint loop, so the adapter records both as deliberate
  no-ops rather than carrying a wire enum nobody can act on.
- Fullscreen state is recorded per tab, but no shell drives the OS window's
  mode yet: the windowed UI tracks no window id, and taking that decision is
  deferred (see [shell-engine-integration.md](shell-engine-integration.md)).
- Context menus cross the seam, but Servo's editing actions (copy/cut/paste/
  select-all) are filtered out of the announced menu: this build has no
  clipboard seam for them to ride (the same reason `ClipboardRead` never
  joined the permission list — see
  [add-a-permission.md](../how-to/add-a-permission.md)), and a menu item
  that cannot do its job must not be drawn. A menu whose every item is an
  editing action is dismissed rather than announced empty.
- Servo 0.9 exposes no DevTools surface at all — no inspector protocol, no
  console-history query, no DOM tree over the seam — so there is nothing to
  build a "inspect element" tool on yet (tracked as EG-16 in
  [engine-gaps.md](../reference/engine-gaps.md)).
- The windowed shell's keyboard shortcuts are browser-chrome bindings only
  (tab, reload, history — see
  [input-handling.md](input-handling.md)). Page-level combos like Ctrl+F
  and Ctrl+C/V/X stay with the page: there is no in-page find and no
  clipboard seam for them to act on, so a shell binding could not do its
  job. The console shell has no shortcut surface — it owns no windowing
  session.
