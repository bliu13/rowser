# Explanation: shell-engine integration

How the two halves of rowser meet. The broker (UI, tab state, validation)
and the engine (Servo, rendering) run as separate concerns that never share
mutable state; they talk through exactly one seam — a pair of typed
channels shaped by `browser-protocol`. This document traces what crosses
that seam at runtime and how each side behaves under load, failure, and
teardown. The static picture (containers and dependencies) is in
[`architecture.md`](architecture.md); the threading rationale is
[ADR-0005](../decisions/0005-concurrency-model.md), the topology decision
is [ADR-0001](../decisions/0001-process-model.md).

## The seam

`browser_engine_servo::spawn(mode, webdriver_port, confine)` sets up the
worker's channels and returns the broker-side endpoints — a `Sender<Command>`
and a `Receiver<Event>` — plus the engine worker thread's join handle and its
teardown sentinel (a receiver that fires once the worker's loop body has
ended, normally or by panic-unwind). Three properties make this the whole
integration story:

- **The topology is invisible to callers.** The stub build and the Servo
  build hand back the same endpoint pair; a caller cannot tell which engine
  it holds, or whether content runs in a thread or in Servo's own child
  processes. That is the property that lets both modes share one codebase
  (ADR-0001). In split mode, content-process IPC happens entirely inside
  Servo — the seam never crosses a process boundary, because paint and
  WebRender stay in the browser process even then.
- **Everything crossing is a protocol message.** Commands go in, events
  come out; fixed-width wire types, no engine types on either side. The one
  exception is rendered pixels, which ride the `browser-frames` side
  channel instead — the seam carries a frame's *name and size*, never its
  bytes (the zero-copy rule).
- **The engine worker is dedicated.** Servo's API is single-threaded
  (`Rc`-bound), so the whole engine — `Servo`, every webview, its rendering
  contexts — lives on one worker thread. The broker never blocks on it:
  commands and events cross only through the channels. Spawning logs the
  topology decision, because stub-vs-real and thread-vs-process are
  security-relevant state transitions, not per-event chatter.

## The engine worker loop

The worker multiplexes its inputs with `crossbeam_channel::select!`: broker
commands on one arm, Servo's event-loop waker pings on the other (plus the
WebDriver server's commands, drained after every wake when the driver port
is on). It blocks on the select — zero CPU when idle — and never
busy-spins. Each iteration runs a fixed cycle:

1. **Handle the command** (or note the waker ping): create views with their
    own rendering contexts, navigate, step history, resize, translate input,
    tear down closed views. Failures report back as `LoadState::Failed`
    rather than leaving a tab to hang on silence.
2. **Drain driver commands** that arrived since the last wake, so loads and
    input the driver just sent are processed in this iteration. A shutdown
    request flushes every event the session produced before ending the loop.
3. **`spin_event_loop` once**, so Servo processes whatever the command
    triggered, then reap any view whose content closed on its own.
4. **Paint every live view and export its frame**: `webview.paint()`, read
    the framebuffer back (`read_to_image` — valid before `present()` under
    the double-buffered contract), store the pixels under the view's stable
    per-view name, replacing whatever is there (latest wins), and queue a
    `FrameReady` event carrying only the name and byte size. A view with
    nothing rendered yet is skipped silently after one debug line per view —
    the blank-tab diagnosis starts there rather than in a wall of repeated
    misses.
5. **Flush the queued events** to the broker channel.

The store keeps at most one frame per live view, so every announced name
resolves to that view's newest pixels however far the consumer lags behind
the engine; closing a view is the store's only eviction.

## Backpressure

Content-originated events pass through a bounded queue
(`EVENT_QUEUE_CAPACITY`) before reaching the broker, so a flooded or
compromised content process cannot grow broker memory without bound
(ADR-0005). The drop policy when full:

1. `FrameReady` is never dropped silently — a frame that cannot be queued
    means the broker is not draining, so it is refused with a loud log
    instead of evicting anything.
2. Otherwise eviction takes the oldest buffered event that is neither a
    terminal signal (a load that completed or failed, or a crash report —
    losing those is worse than losing a duplicate title update) nor a
    prompt still awaiting the user's decision. If only prompts and
    terminal signals remain, the oldest prompt goes before any terminal
    signal; if every buffered event is terminal, the oldest goes anyway:
    the incoming event still has to fit.

The IME context report (`ImeContext`) carries no payload — a bool rides
the view check alone — so it gets no special tier. Composition text never
rides this queue at all: it travels broker-to-content on the command
channel (see [`input-handling.md`](input-handling.md)).

Every eviction logs sparsely; a flood is itself the signal. Payload sizes
are capped independently by `browser-sandbox` validation on the receiving
side.

## The broker side

The iced shell drains engine events on a timer subscription (`pump_events`,
interval `EVENT_POLL_MS`). Each inbound event passes `browser-sandbox`
validation
before the broker applies it — content is hostile on this path, and the
validation doubles as the liveness check (an event naming an unknown view
is dropped). What the shell does with validated events:

- **`FrameReady`**: resolve the announced name against the frame store
  first. A name that is not there — engine bug, or the view closed in
  between — is dropped and warned about rather than trusted; only a
  resolved descriptor is remembered for driver capture. The shell's frame
  map is a read cache: the engine owns the canonical store.
- **`FaviconChanged`**: the same seam with the same resolve-then-cache
  discipline — a stored handle names the icon's store entry (resolved now;
  an unresolvable name is dropped and warned about), and `None` clears the
  tab's cached icon. Both bump the favicon generation counter, so the tab
  strip rebuilds only when the icon actually changed.
- **Load state**: mapped to a per-tab load outcome recorded in broker state
  (ADR-0012), so the broker — not just the log — knows how each load ended.
- **Crash**: recorded on the tab and logged; the session keeps running,
  and the viewport keeps the last frame until the user closes or reopens
  the tab.
- **Console message**: recorded on the tab's bounded ring (oldest entries
  evict past the cap, so a page printing in a loop cannot grow broker
  memory). The windowed UI has no console surface yet, but broker state
  tracks what pages printed; the console shell streams them to stdout
  instead. Page output can carry anything — including secrets — so it is
  presented only where the user asked for console output and never rides a
  log line (adapters log level and size only).
- **JavaScript dialog**: `DialogRequested` holds an alert/confirm/prompt on
  the tab — the page's script is blocked until it is answered, so a shell
  that forgets one silently reads as a frozen tab. Both frontends raise the
  prompt (iced renders it above the viewport; the console shell lists it
  under `pending <id>` and answers with `dialog <id> <n> ok [text]` or
  `cancel`) and the decision rides back as `Command::DialogDecision`,
  validated at every hop: a prompt acceptance needs its entry, a cancel
  carries none. `DialogDismissed` is the engine withdrawing the dialog
  itself — its drop semantics already resolved it (alert → acknowledged,
  confirm/prompt → cancelled), so the shell only forgets the record and
  nothing rides back. Message and default value are content-supplied text
  and never ride a log line (only dialog ids do).
- **Context menu**: `ContextMenuOpened` holds the engine's item list on the
  tab; unlike a dialog nothing on the page is blocked while it waits, but
  the user must still see it to answer. Both frontends raise it (iced
  anchors its panel at the last pointer position the viewport widget
  reported in window coordinates — the protocol carries no coordinates, and
  none are needed: the shell knows where the cursor was when the menu
  arrived — flipping upward or clamping to keep the panel inside the window;
  the console shell lists it under `pending <id>` and answers with
  `menu <id> <action>` or `cancel`) and the
  answer rides back as `Command::ContextMenuAction` (a selection) or
  `Command::ContextMenuDismissed` (no selection), validated at every hop.
  `ContextMenuDismissed` is the engine withdrawing the menu itself — its
  drop semantics already resolved it — so the shell only forgets the record
  and nothing rides back. The engine's editing actions (copy/cut/paste/
  select-all) are filtered out where the menu is announced: this build has
  no clipboard seam for them to ride. Labels are engine-authored text (page
  titles and URLs among them) — presented in the menu UI and stdout where
  the user reads them, never on a log line.
- **Notification**: `NotificationRequested` is display-only — nothing on
  the page waits for an answer, so the wire carries just bounded title and
  body (Servo's richer fields — tag, actions, icons, sound flags — have no
  seam here yet). The engine allocates a per-view monotonic id, so a shell
  can refuse to act on a stale notice: the iced shell shows the selected
  tab's newest notice as a toast whose close button carries the id it was
  drawn for (a button rendered before a newer notice arrived cannot clear
  that newer one), and the console shell streams notices to stdout like
  console text. Title and body are content-supplied text — presented where
  the user reads them, never on a log line.
- **Status text**: the view's `window.status`/hover text, as bounded
  content-supplied text (empty means none). The iced shell shows it as a
  slim status bar under the body; the console shell appends it to the
  `tabs` listing. Like console output, it rides stdout where the user reads
  it and never a log line.
- **Fullscreen**: payload-free state flip. The broker records it per tab;
  driving the OS window's mode is a later decision (the shell tracks no
  window id yet), so today both shells only keep the state current.
- **IME context**: the engine's report of which views hold a focused
  editable element — payload-free, just the focus bit. The broker records
  it per tab; the windowed UI consults it to decide whether to offer the
  OS input method for the selected view, so preedit chatter cannot reach a
  page with nothing to compose into. Composition text travels the other
  direction, as input events on the command channel (see
  [`input-handling.md`](input-handling.md)).
- **Disconnect**: latched. A dead engine is reported once, not on every
  timer tick.

Each tab also carries a frame generation counter bumped when new pixels
land, so the UI rebuilds its rendered handle only when something actually
changed — idle polls reuse it instead of copying pixel buffers every tick.

The console shell (`shell-cli`) drives the same seam headlessly over the
same protocol; its wiring deliberately duplicates `shell-iced`'s broker path
instead of sharing a base crate, so drift between the two frontends stays
visible rather than hidden.

## Shutdown

Ending a session is deterministic on every path, and the rule is the same
everywhere: signal the worker by closing its command channel — a closed
channel *is* the shutdown signal ("the broker is gone"), so no lifecycle
variant is ever invented in the protocol — then wait for teardown inside
the still-alive process. The join matters because the engine's rendering
resources (Servo's views, surfman's EGL handles) are released on the worker
thread; letting the process exit instead races that cleanup against process
teardown, which surfaces as assertion failures in the graphics driver's
cleanup paths.

The wait is bounded, not unbounded. `browser_engine_servo::join_worker_bounded`
first waits up to `TEARDOWN_DEADLINE` for the teardown sentinel — it fires
once the worker's loop body has ended, normally or by panic-unwind — and only
then joins the worker. If the sentinel never arrives, the worker is wedged
(the classic case: Servo waiting on a content process that died
mid-handshake), and joining it would be exactly the unbounded silent hang
this contract exists to prevent; so the wedged worker is abandoned with a
loud `log::error!` diagnostic and the process exits. Loud and fast beats
silent and forever.

- **Window mode**: the shell's `Drop` runs the shutdown. The iced runtime
drops the app state as its run loop unwinds — before the process exits — so
closing the window ends the session without any explicit lifecycle wiring
in the UI.
- **Console mode**: same contract; the REPL owns the shell for the whole
session, and leaving the prompt (or its input going away) drops it.
- **Driver shutdown** (WebDriver): flushes every event the session produced
before ending the loop (step 2 above) — a driver deserves the final state;
a departing shell does not.
- **Headless `--servo-url`**: the entry point signals, waits for the
sentinel, and joins (bounded) before reporting the outcome — the report must
reach the user whatever the engine did.

Signal-before-join also means the bounded wait cannot wait on a live loop:
closing the channel wakes the worker's `select!` even when it is blocked
there, so the wait covers only the teardown itself — and when teardown never
completes, the deadline turns what would be a hang into a diagnostic.

## Content-process re-exec (split mode)

With the `servo` feature and `SpawnMode::Split`, topology is Servo's own:
the adapter sets Servo's runtime preference (`opts.multiprocess`), and Servo
relaunches this very binary with `--content-process <token>` for each child
process — a one-shot IPC address the child uses to receive its initial
state. Both entry binaries dispatch that pair through
`maybe_run_content_process` before any shell startup — including before
installing the logging backend, because Servo's content loop installs its
own global logger and fails if one is already set — so a content process
never reaches browser code paths; the stub build has no
content-process machinery and rejects a stray pair with exit 2 instead of
falling through to a browser session. Kernel confinement is a separate,
gated switch on top (ADR-0001 item 3), and the adapter keeps the last
invariant local: only content processes can be confined, so single-process
mode never claims it whatever was asked.

```mermaid
sequenceDiagram
    participant ui as Shell UI thread (iced)
    participant worker as Engine worker thread
    participant servo as Servo
    participant store as Frame store (browser-frames)

    Note over ui,worker: spawn hands back the channel pair (topology invisible) + worker handle
    ui->>worker: Command::CreateView (validated URL, bounds)
    worker->>servo: build context + webview for the view
    loop steady state: two independent loops interleave
        Note over ui: timer tick
        ui->>ui: pump_events — validate, apply to broker state
        Note over worker: select! wakes on command or waker ping
        worker->>servo: spin_event_loop, then paint each live view
        servo-->>store: pixels stored under the view's stable name
        worker-->>ui: Event::FrameReady (name and size only)
        ui->>store: resolve the name; cache the pixels for rendering
    end
    ui->>worker: Command::CloseView
    worker->>store: evict the view's frame (the store's only eviction)
```

The diagram flattens two loops that run concurrently: the UI's timer pump
and the engine's `select!` loop. Neither waits on the other; the channels
are the only coupling, and a dead side is detected by send/recv failure
rather than by blocking.

## The request/reply seam (automation)

State reads that need an answer do not ride the command channel; frame
capture is the one such read, on its own reply channel
([ADR-0006](../decisions/0006-browser-automation.md); mechanism in
[`architecture.md`](architecture.md)). The shell gates every request on
`automation.enabled` (refused fail-closed when off), validates it like any
hostile input, and answers exactly once on the request's own channel —
`Reply::Ok` with a frame descriptor consumed on answer, `Reply::Unavailable`
when there is nothing to describe, `Reply::Refused` when the gate is off or
the view unknown. It belongs here only as the seam's third voice alongside
commands and events.

## Related

- [`input-handling.md`](input-handling.md) — the user-gesture path across
  the same seam.
- [`architecture.md`](architecture.md) — the static container view;
  [ADR-0005](../decisions/0005-concurrency-model.md) — why threads and
  typed channels, no async runtime.
