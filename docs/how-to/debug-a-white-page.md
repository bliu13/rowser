# How to debug a white page

Goal: find out why a page is not visible — blank viewport, a placeholder that
never clears, or a load that never settles — and which layer owns the fault:
engine, broker, or shell.

```mermaid
flowchart TB
    blank["The viewport is white"] --> build{"Which build?"}
    build -->|"default (stub)"| expected["Expected: the stub never paints page content — this guide assumes --features servo"]
    build -->|"servo feature"| headless["Step 1: reproduce headless with --servo-url (--screenshot-out adds evidence)"]
    headless --> outcome{"Headless load outcome?"}
    outcome -->|"completes"| framePath["The engine painted: the fault is in the shell frame path — step 3 warnings"]
    outcome -->|"fails or never settles"| engineOrPage["Engine-side or the page itself: step 2 logging, then step 3"]
```

## First: which build is this?

The default build has no real engine. The stub never paints page content: it
publishes a synthetic solid-colour 2x2 frame purely to prove the frame-export
path (store → `FrameReady` → shell). A page that shows nothing on a stub
build is expected behaviour; this guide assumes the real engine:

```sh
cargo run -p browser-entry --features servo
```

## 1. Reproduce headless, without the window

`--servo-url` drives the engine directly — no broker shell, no UI: open one
page, wait for the load to settle (bounded by a hard wall-clock deadline,
plus a short bounded window after completion so the screenshot captures the
loaded page's paint rather than the pre-load blank), report what happened,
and exit:

```sh
cargo run -p browser-entry --features servo -- \
  --servo-url https://example.com --screenshot-out /tmp/shot.ppm
```

The report prints the requested URL, the final URL, the title, and the
terminal load state; the process exits non-zero unless the load completed.
The screenshot is attempted even when the load fails — a partially rendered
frame is still evidence — writing the session's last frame as a binary PPM
image. (`--screenshot-out` needs `--servo-url` to attach to; without it the
flag is ignored with a warning.)

Read the outcome as a split:

- **The headless load completes but the window stays blank** — the engine
  painted; the fault is in the shell's frame path (step 3).
- **The headless load fails or never settles** — the fault is engine-side (or
  the page itself); continue with logging (step 2) before touching the shell.

`--servo-url` accepts only absolute http/https URLs — the same fail-closed
rule every typed URL surface applies — so a refused URL starts no session at
all. See [reference/cli.md](../reference/cli.md) for the full flag list.

## 2. Turn logging on, and read the state transitions

```sh
ROWSER_LOG=debug cargo run -p browser-entry --features servo -- \
  --servo-url https://example.com
```

`ROWSER_LOG` falls back to `RUST_LOG`; both default to warnings and errors
only, so a normal run is quiet. Logging never carries page content — URLs may
carry tokens — but it logs every load-related state transition. A servo
session logs these (not all of them in every run):

- `view 0: serving <url> at <W>x<H>` — the view was created (engine adapter).
- `view 0: navigating to <url>` — a navigation command reached the engine
  (address-bar and REPL navigations; the headless session loads via view
  creation instead).
- `view 0: load status ...` — Servo's load statuses as they arrive.
- `view 0: exported first frame (<W>x<H>)` — the first pixels were published
  into the frame store; a later `could not export frame ...` warning means
  painting failed.

The shells add their side: `shell-iced` logs each wire load state as it
applies it (`view 0: load state ...`, debug level) and warns when a
`FrameReady` names a frame the store does not hold.

## 3. Know which warnings are noise and which are signal

The warnings that cluster around a blank page, and what each one means:

- `servo_base couldn't open /tmp/.tmpXXXX/cookie_jar.json ...` (and
  `auth_cache.json`, `hsts_list.json`, `localstorage.json`) — **noise.**
  Servo's persistence loader warns that state files do not exist yet in the
  fresh temporary profile directory. First-run output; harmless.
- `servo_constellation::constellation_webview Unknown pipeline for input
  event. Ignoring.` — **upstream, usually transient.** An input event
  arrived before the target webview's pipeline could be resolved — typical
  while a page is still loading. A steady stream of these over a blank
  viewport means input keeps landing on a view that never got a pipeline.
- `paint::webview_renderer Empty hit test result for input event,
  ignoring.` — **upstream.** A click hit-tested against nothing; consistent
  with an empty or unpainted viewport.
- A `panicked at ...` line from a **re-exec'd content process** (split mode)
  — **signal, and fatal.** The parent stays alive while every tab renders
  blank: content never started, so no pipeline ever forms. One classic
  cause is startup order — Servo's content loop installs its own global
  logger and fails if one is already installed, so the `--content-process`
  dispatch must precede logging init (details in
  [shell-engine-integration.md](../explanation/shell-engine-integration.md)).
- A content process that dies **silently** — no `panicked at ...` line, just
  gone mid-handshake — is the same fatal class: every tab stays blank while
  the parent lives. The usual suspect is SIGSYS from a seccomp filter; the
  kernel audit log names it (`journalctl -k | grep -E 'sig=31|seccomp'`; on
  x86-64, syscall 302 is `prlimit64`, historically omitted from Servo's gaol
  profiles). Note that rowser now declines the gaol chain by default on
  x86-64 Linux ([ADR-0001](../decisions/0001-process-model.md)); if the
  session was forced through with `ROWSER_CONTENT_SANDBOX=1`, suspect this
  first.
- `FrameReady for view 0 names a frame absent from the store (frame-0)` —
  **rowser's own signal.** The engine announced a frame name the store does
  not hold, so the shell drops it rather than trusting it. If this repeats
  while the viewport stays blank, frames are not reaching or staying in the
  store — check the engine's `exported first frame` / `could not export
  frame` lines from step 2. A debug-level companion line lists what the
  store does hold.
- `servo_constellation::constellation ... Closing twice` — **noise.** A
  browsing context closed twice, commonly seen while the session shuts down.

## 4. Known dead ends (current state)

- The iced viewport shows a loading placeholder — the tab URL above
  `loading…` — until the first frame lands. If frames never arrive, that
  placeholder is all you get; it is not a second bug.
- The tab's load outcome is recorded in broker state (ADR-0012) but neither
  shell renders it yet — use the log lines above instead of looking for it
  in the UI.
- A console shell exists (`shell-cli`) for driving the same broker seam
  headlessly, but it hosts no frames and renders nothing, so it cannot
  validate painting — only whether engine events reach the broker.
- A page region that stays blank while the load completes and the rest of
  the page paints can be an inline `<svg>` element carrying an explicit
  `xmlns` attribute — the pinned engine paints no such element and logs no
  warning either way, so on google.com only the logo region stays blank.
  Verified against the pinned engine with a minimal repro (2026-12-20);
  tracked as EG-01 in [engine-gaps.md](../reference/engine-gaps.md). Re-test
  after an engine bump before assuming the gap still exists.
- Media playback is a separate opt-in (the `media` feature); media that
  silently does nothing is not a white-page bug
  ([architecture.md §Media delegation](../explanation/architecture.md#media-delegation)).
