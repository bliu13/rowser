# Explanation: input handling

How a gesture — a key press, a pointer click, a wheel scroll, an input
method commit — becomes an event rowser delivers to the engine. The short version: the iced UI maps
platform events into protocol `InputEvent` values (`browser-protocol`),
the shell forwards them over the typed seam behind one liveness guard, and
the engine adapter translates them into Servo's own input types.
Hit-testing and everything after that is Servo's job; the shell never
guesses what a page should do with an event.

The reverse direction — events content sends back to the broker — is the
hostile path covered in [`safety-model.md`](safety-model.md): every inbound
event passes `browser-sandbox` validation before the broker applies it.
Input flows the other way, from a trusted user through the broker to the
engine, and needs no validation gate — only liveness guards.

```mermaid
sequenceDiagram
    participant user as User gesture
    participant ui as iced UI (Viewport widget / keyboard subscription)
    participant shell as Shell (broker facade)
    participant worker as Engine adapter worker thread
    participant servo as Servo webview

    user->>ui: pointer, scroll, or key event
    ui->>ui: guards: widget capture, armed release, letterbox bars
    ui->>shell: Message::Input(InputEvent)
    shell->>shell: has_tab guard — a closed tab drops silently
    shell->>worker: Command::InputEvent on the command channel
    worker->>worker: translate; drop unmappable events, never approximate
    worker->>servo: webview.notify_input_event
    servo->>servo: hit-test, script, paint (all upstream)
```

## Two entry points in the UI

Pointer and keyboard input enter through different iced mechanisms, for a
reason: focus routing.

**Pointer and scroll go through the Viewport widget.** Iced delivers every
event to every widget regardless of where the cursor is, so the viewport's
`update` runs its own guards to decide what belongs to the page
(`crates/shell-iced/src/ui.rs`):

- If another widget captured the event (the address bar's text field, a
  toolbar button), the event is not the page's — except one exception: a
  button the page *pressed* must be released there too, wherever the cursor
  ended up. The viewport tracks armed presses in widget state
  (`PressedButtons`, a bitmask of protocol button codes) so an armed
  release passes the capture guard even when another widget claimed it.
- Presses that land in the letterbox bars or on the toolbar never belong to
  the page and never arm release tracking; the coordinate mapping (below)
  is what decides.
- A window focus loss can swallow a button's release — the OS delivers it
  to another window, or not at all — so `Window(Unfocused)` finishes every
  held press, and a release whose cursor left the displayed frame (or the
  viewport widget entirely) is clamped back onto the nearest edge of the
  page. The page never keeps a button stuck down.
- A move also publishes its *window* position, not only the page-relative
  one, so the app knows where the cursor was when a context menu arrived.
  Only changed positions are published, and only for moves that reach the
  viewport's own guard (a move another widget captured is not published at
  all).

**The context menu renders as a window overlay**, not in the layout stack:
the runtime asks the *root* widget for an overlay and nothing else
contributes one, so a private root widget (`Root`) carries the held menu.
Its anchor is that last published pointer position — window coordinates,
which is the space the runtime lays the overlay out in — flipped upward or
clamped to stay inside the window. A click over the panel is claimed by the
panel even when it lands on its padding or a disabled entry, so it can
never fall through to the page as a pointer press.

**Keyboard (and input-method) events go through an app-level subscription**,
not the viewport: `iced::event::listen_with` receives only events no widget
claimed (`Status::Ignored`). That is the whole focus-routing story — typing
goes to the focused control, and to the page only when nothing else took
the key. Input-method session events ride the same road; whether they
belong to the page is decided in `App::update` (see below). Two details
keep Servo's input state honest:

- **Key spelling mirrors press against release.** A key travels as the text
  it produced when there is any (a shifted character arrives as its real
  character), otherwise as its named-key name (Space is the literal `" "`).
  The release side mirrors the press side's spelling — Ctrl combos produce
  no text, so both sides carry the base key; everything else pressed as its
  produced text. Mismatched spellings would leave Servo tracking a stuck
  key (press "A", release "a").
- **Modifier bits are remapped explicitly.** The protocol carries
  keyboard-types bit flags (alt `0x1`, control `0x8`, meta `0x40`, shift
  `0x200`); iced's own bit positions differ, so `modifier_bits` translates
  rather than passing numbers through.

**Browser-level shortcuts sit in front of both.** Before an uncaptured
press is mapped, `shortcut_for` checks it against the shell's binding set:
Ctrl/Cmd+T (new tab), +W (close), +R (reload), +Tab / +Shift+Tab (cycle
the strip), +1-9 (select the Nth tab), and Alt+arrow (history steps). On
macOS Command stands in for Control. A match becomes `Message::Shortcut`,
which drives the same broker paths as the toolbar buttons, and never
reaches the page; letters bind on their produced character, lower-cased,
and Shift never blocks a match (every binding exists in Chrome or Firefox
too). Page-level keys stay out of the set on purpose — Ctrl+A/C/V/F/X/Z
belong to the focused element and to any future in-page find, not to the
shell.

The listener is a pure function with no app state, so release pairing is
decided by identity: `release_consumed` suppresses a release whose own
key-and-modifier identity matches a binding, because its press carried
the same identity and was consumed. This covers the windowing quirk where
Ctrl combos still arrive with their raw character on Linux. A lone
release is never swallowed beyond that: a modifier released before its
letter makes the release indistinguishable from plain typing, and it
rides the wire — a lone release for a key the page never saw a press of is
inert there, while eating bare letters would eat real typing.

## Input methods (IME)

Text composition — CJK, candidate-window input — travels a second road
beside keys. The engine reports which views hold a focused editable
element as `Event::ImeContext` (shown when Servo shows an `InputMethod`
embedder control, hidden on blur); the broker records it per tab. The
windowed UI offers the OS input method for the selected view only while
that report says the page has a focused editable element: iced's own text
fields capture their commits but leave preedit chatter uncaptured, so
without the engine's report that chatter would reach a page with nothing
to compose into.

Uncaptured input-method events are mapped by `App::apply_ime_event` onto
the protocol's composition lifecycle, which mirrors Servo's seam
one-to-one:

- The first non-empty preedit opens a composition — start with the empty
  initial preedit, then the full text (Servo's canonical sequence).
- Later preedits replace the in-flight one (the seam carries the full
  preedit string, not an append); an empty preedit is a cleared candidate
  window — an empty update.
- A commit ends the composition carrying its text; outside one it commits
  directly (Servo accepts a commit without an active composition).
- A session closing mid-composition abandons it (`Dismissed`, not
  committed); a reopen without a close in between starts over.

A composition never spans tabs: switching selection or closing the
selected tab forgets the tracking, so a commit on the new view can never
end another page's composition.

Composition text is content-boundary text like console output and dialog
entries: bounded (`MAX_IME_TEXT_LEN`) and never logged — the adapter logs
kind and size only. The console shell has no IME surface (it owns no
windowing-system input session); it records the focus reports like every
other event.

## Coordinates: undoing the letterbox

The frame is drawn with `ContentFit::Contain` (letterboxed), so a point of
the widget is *not* a point of the page. Before publishing, the viewport
undoes the fit: `displayed_rect` computes the rectangle the frame actually
covers after scaling by the smaller axis ratio and centering, and
`page_coordinates` subtracts the centering offset and divides by the scale.
A point landing in the letterbox bars maps to nothing and is dropped —
there is no page content there.

The protocol documents input coordinates as CSS pixels in the view's page
space; the shell derives them from frame-buffer geometry. The two coincide
numerically at scale factor 1.0, which is the only configuration that
exists — rowser never overrides Servo's default `hidpi_scale_factor` (1.0),
and no zoom UI exists. View resize carries a similar open mismatch: the
protocol bounds are physical pixels while iced reports logical size. Any
fix has to settle the unit convention across both layers at once.

## Over the seam

The UI publishes `Message::Input`; the app's `update` forwards it to the
selected tab through `Shell::send_input`, which holds one guard: unknown
tabs are dropped silently. The UI only sends events for the view it is
rendering, and a tab closed mid-gesture must not resurrect a command for
it. The command then rides the same unbounded command channel as every
other command — if the engine is unreachable, `send_command` logs the loss
rather than dropping silently (the broker's state still updates: the tab
exists whether or not the engine can render it).

## Engine-side translation

The adapter worker translates each protocol event into Servo's
(`servo_input_event` in `crates/browser-engine-servo/src/servo_adapter.rs`)
and hands it to the target webview:

| Protocol event | Servo event | Notes |
| :--------------- | :------------ | :------ |
| `Key` | `KeyboardEvent` | The protocol carries the logical key only, so Servo gets an `Unidentified` physical code — fine for text input and shortcuts keyed on the logical key |
| `Pointer` | `MouseButtonEvent` | Button codes 0/1/2 map to primary/auxiliary/secondary; any other code is unmappable |
| `PointerMoved` | `MouseMoveEvent` | Hover position only, no button state |
| `Scroll` | `WheelEvent` | `lines` selects delta mode (line-based wheel vs pixel-based trackpad); the broker's input path carries no modifier state with wheel events, so Servo's shift-to-horizontal swap never triggers here |
| `Ime` | `ImeEvent` | Composition/commit/dismissed map one-to-one onto Servo's own event; over-long text is unrepresentable and dropped rather than truncated |

An event that cannot be represented — an unknown button code, an
unparseable key string — is dropped with a debug log rather than forwarded
as an approximation: the broker should not produce those, and inventing a
meaning would be worse than silence. Hit-testing then happens inside
Servo; the upstream warnings a blank viewport produces ("Empty hit test
result", "Unknown pipeline for input event") are Servo's view of events
arriving at a page that never painted — see
[debug-a-white-page](../how-to/debug-a-white-page.md) for reading them.

## The WebDriver seam

External drivers reach the same webviews through Servo's WebDriver server
(ADR-0006) instead of the broker. Driver input travels as
`WebDriverCommandMsg::InputEvent` with an ack channel attached: the adapter
notifies Servo, tracks the event id together with the ack sender, and
releases the driver's wait exactly once per event when Servo reports it
handled (`notify_input_event_handled`). Servo's own servoshell drops the
sender instead; rowser honours the message contract it documents. Input to
an unknown webview is refused with a warning — drivers cannot name views
the broker never issued.

## The stub engine

The default (non-`servo`) build has no page content: the stub accepts
`Command::InputEvent` and ignores it, alongside resize and permission
commands. The input path is still exercised structurally — UI mapping,
guards, translation shape — but nothing downstream exists to act on it.

## Related

- [`shell-engine-integration.md`](shell-engine-integration.md) — the
  runtime loop these events travel through.
- [`architecture.md`](architecture.md) — where each piece sits (C4).
