# 5. Concurrency model: OS threads + typed channels; no async runtime

**Status:** accepted

## Context

ROWSER must be non-blocking by design: the UI thread must never
wait on script, layout, or network work, and content must never share mutable
state with the broker. Three candidates were considered for the transport
layer between shell, broker, and engine:

1. **Async runtime (tokio/async-std).** Multiplexes many mostly-idle I/O tasks
    onto few threads. A browser's worker count is small (UI, content,
    compositor); its hot paths are CPU- and GPU-bound, not connection-bound.
    The runtime would add an executor, `Send`/`'static` bounds, and `block_on`
    hazards while solving a problem we do not have. Servo itself does not use
    tokio for its core threading model.
2. **Virtual threads / cooperative green threads.** Same mismatch: they win
    at millions of blocked tasks, not a handful of heavy workers. Not a Rust
    primitive either; adopting one would mean a new dependency and a new
    scheduling model to audit.
3. **OS threads + typed channels.** One thread per concern (shell, engine
    worker, later compositor), communicating only through `browser-protocol`
    messages. Boring, reviewable, and already expressible on stable Rust with
    zero dependencies.

## Decision

- **Threads + typed channels now.** The engine adapter runs on a worker
  thread; shell and broker communicate through `crossbeam-channel` endpoints
  shaped by the protocol contract. When split-process mode lands, the same
  endpoints carry real IPC — the topology is invisible to callers.
- **crossbeam-channel, not `std::sync::mpsc`.** Both are std-shaped typed
  channels, but crossbeam adds `select!`, which the real Servo adapter needs
  to multiplex broker commands with Servo's event-loop waker on one thread
  without polling. `std::sync::mpsc` cannot select; `crossbeam-channel` can,
  and its `Sender`/`Receiver` are `Send + Sync`, so the same endpoint type
  works across threads today and over real IPC later. The version mirrors
  Servo's workspace so cargo unifies to one copy.
- **No async runtime.** Reconsider only if a genuinely I/O-bound workload
  appears in _our_ crates (not Servo's network stack, which is the engine's
  business). Servo's own API is single-threaded (`Rc`-bound, no `Send`), so
  wrapping its event loop in a future would add an executor to contain
  non-async code while fighting the `Rc` bound — strictly worse than the
  dedicated worker thread + `select!` the adapter uses.
- **No rayon in our crates.** Parallel render stages (layout, paint, decode)
  belong inside Servo's components, which already use rayon. Our layer stays
  sequential bookkeeping; a second thread pool here would be dead weight.
- **Event loops stay platform-native.** epoll/kqueue/io_uring are engine-level
  choices, not shell concerns. The shell drives the windowing
  system's loop and never blocks it.
- **Backpressure is implemented at the engine adapter.** Content-originated
  events pass through a bounded queue (`EVENT_QUEUE_CAPACITY`) before
  reaching the broker, so a flooded or compromised content process cannot
  grow broker memory without bound. Drop policy: stale `ImeUpdate` commits
  are dropped first (a newer commit supersedes an older one); state-transition
  events (`UrlChanged`, `LoadState`, `Crashed`, `PermissionRequested`,
  `TitleChanged`) are kept and the oldest is evicted only when nothing
  droppable remains. `browser-sandbox` validation caps payload sizes
  independently.

## Consequences

**Positive:** the concurrency model is auditable in one read; no executor,
no runtime, no `unsafe` in scheduling code; the protocol crate stays the only
place cross-boundary data is defined.

**Negative:** per-event latency is channel latency rather than a tuned work
queue — acceptable at browser scale, where frame pacing dominates. The
bounded queue adds a drop policy that must be revisited if real rendering
produces event rates the capacity cannot absorb. The crossbeam dependency is
one more crate than `std::sync::mpsc` would need, but it buys `select!`
multiplexing that the real adapter requires and that no std channel offers.

## Reconsideration triggers

- Servo adapter integration reveals threading requirements our channels do
  not model.
- Real rendering exposes IPC congestion requiring a larger capacity or a
  smarter coalescing policy than the current drop-oldest (control messages
  must stay small and asynchronous).
- A workload in our crates becomes I/O-bound enough to justify an executor.

## Related: testability and external control

The same typed-channel architecture is the sanctioned automation seam: an
external driver (test harness or LLM) reaches the browser through
`Shell::with_channels` + the engine's channel endpoints, speaking
`browser-protocol` messages; headless CI smoke tests use this today. The
shape of external control is decided in ADR-0006: the same typed seam is
the control plane, WebDriver is the standard protocol (the engine ships its
server), and CDP-style control waits for rendering to justify a surface.
Frame capture is served from the frame store: the shell answers with the
`FrameHandle` of the frame the engine announced, consumed on answer, and the
answer travels back on a channel the request carries (ADR-0006) — one shape
across threads and processes.

## Revision history

- **The process split landed without the seam crossing a process**: the
  Decision above anticipated split-mode endpoints carrying real IPC. Servo
  0.9's embedder path has no multiprocess branches — paint and WebRender stay
  in the browser process — so content-process IPC happens entirely inside
  Servo, and our crossbeam endpoints never cross a boundary: in split mode
  the engine side of the seam still runs on a worker thread in this process.
  The property that mattered held anyway: both topologies hand back the same
  endpoint pair and callers cannot tell them apart (ADR-0001). Crossbeam's
  `Send + Sync` remains why it was chosen; the seam simply has no reason to
  cross a process.
