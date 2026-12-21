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
  grow broker memory without bound. Drop policy: terminal signals — a
  finished or failed load, a crash — and prompts still awaiting a user
  decision are evicted last; other buffered events give way oldest-first
  (the oldest goes when every buffered event is terminal). The IME seam
  reports focus only (`ImeContext`, payload-free) content-to-broker, so it
  rides the ordinary tier; composition text travels broker-to-content on
  the command channel, outside this queue. A `FrameReady` that cannot be
  queued is logged loudly rather than dropped silently. `browser-sandbox`
  validation caps payload sizes independently.

## Consequences

**Positive:** the concurrency model is auditable in one read; no executor,
no runtime, no `unsafe` in scheduling code; the protocol crate stays the only
place typed channel data is defined (rendered pixels ride the
`browser-frames` side channel instead).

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
  smarter coalescing policy than the current eviction policy (control
  messages must stay small and asynchronous).
- A workload in our crates becomes I/O-bound enough to justify an executor.

## Related

The same typed-channel seam is the sanctioned automation surface: external
drivers (test harnesses, LLMs) speak `browser-protocol` through injected
channels, and frame capture rides the request's reply channel. The design
is decided in ADR-0006; its wiring is documented in
`docs/explanation/architecture.md`.

## Revision history

- **The process split landed without the seam crossing a process**: the
  Decision above anticipated split-mode endpoints carrying real IPC; in the
  Servo build the engine side of the seam still runs on a worker thread in
  this process — Servo's own content-process handling is internal to it
  (see ADR-0001's revision history). The property that mattered held
  anyway: both topologies hand back the same endpoint pair and callers
  cannot tell them apart. Crossbeam's `Send + Sync` remains why it was
  chosen; the seam simply has no reason to cross a process.
