# 6. Browser automation & LLM control: typed protocol seam, capability-gated

**Status:** accepted

## Context

The browser must be drivable by programs — CI test harnesses and LLM
agents — without a display, and without growing a second, unvetted control
channel beside the security architecture. Three forces shape the answer:

1. **One contract already exists.** ADR-0001/0005 established
    `browser-protocol` as the single typed seam between shell, broker, and
    engine, and that seam is already driven through injected channels in CI
    without a display. A second control surface (a bespoke RPC layer, or an
    LLM-specific API) would be a new hostile-input boundary with no
    validation story.
2. **The engine already ships a WebDriver server.** Servo's published tree
    includes `webdriver_server` and servoshell-side embedder glue
    (`ports/servoshell/webdriver.rs`, the `webdriver` protocol handler),
    and Servo runs WPT against it. Standard WebDriver tooling therefore
    works against rowser once the adapter exists — the ecosystem's
    test harnesses (including the ones LLM agents already speak) need no
    rowser-specific invention.
3. **Automation is privileged, not neutral.** A driver that can navigate,
    read page state, inject input, and screenshot effectively _is_ the user.
    It must inherit the permission broker, never bypass it, and never run
    unattended against a logged-in profile without an explicit, visible
    toggle.

## Decision

### Control plane: one seam, no side doors

- External drivers (harnesses, LLM agents) reach rowser **only** through the
  existing automation seam: the injected shell/engine channels
  (`Shell::with_channels`), speaking `browser-protocol` messages. Every
  inbound automation event passes `browser-sandbox` validation like any
  other content-derived data.
- A driver-facing request type (`browser-protocol::Request`) is introduced
  for actions that need a _response or state read_ — today: screenshot
  capture. Fire-and-forget actions (open, navigate, input) stay as plain
  `Command`s through the same seam. No parallel RPC protocol is created.
- **A request carries its own reply channel.** A `Request` variant that needs
  an answer takes a sender for a channel dedicated to that request's response
  (unbounded crossbeam today; the broker answers exactly once). Servo's
  embedder uses the same shape for screenshots —
  `WebDriverCommandMsg::TakeScreenshot(webview_id, rect, Sender<Result<...>>)`
  is a plain crossbeam sender, built by the WebDriver server with
  `crossbeam_channel::unbounded()` — while other responding commands carry a
  cross-process `GenericOneshotSender`. The channel _is_ the correlation: no
  second control surface, no request-id bookkeeping, and one shape that works
  unchanged across threads and processes.
- **Outcomes are distinct values, never an absence.** A request that cannot
  be served reports why — `Reply::Refused` (gate off or unknown view) versus
  `Reply::Unavailable` (accepted, nothing to report yet) versus `Reply::Ok` —
  so a driver can act on either correctly. The gate still refuses before
  anything else is considered.
- **The broker never blocks on a driver.** It answers once and returns; a
  driver that has gone away is a failed send, reported and logged, not a
  panic and not a stall. Any numeric wait bound belongs to whoever waits and
  is chosen deliberately there, not inherited from Servo's constant.
- The reply channel stays process-safe: fixed-width wire types and no
  `unsafe` still apply, and the channel is a descriptor, not a capability —
  it carries no payload beyond what the request already named.

### Standards: WebDriver first, CDP later

- **WebDriver is the standard control protocol.** It is the W3C standard,
  it is what test harnesses and agent tooling already speak, and the
  engine ships the server. rowser exposes it by enabling Servo's
  `webdriver_server` behind the adapter.
- **CDP-style control is explicitly deferred** to the Servo adapter
  milestone, when rendering, DOM access, and network interception exist to
  justify a surface. Deciding CDP's shape before rendering exists would be
  speculative.
- **No bespoke, LLM-only API.** An LLM-driven browser is a driver like any
  other: it speaks WebDriver (or the typed seam) and is governed by the
  same capabilities. Anything else doubles the attack surface for no
  security gain.

### Capability model: automation is a declared feature

- Automation is declared once in `browser_config::FEATURES`
  (`automation.enabled`, tier `Security`, default `false`), like every other
  runtime toggle. When off, the seam rejects automation requests rather
  than silently accepting them — consistent with the fail-closed rule.
- Automation sessions **inherit the permission broker**: geolocation,
  camera, notifications, etc. requested by driven pages go through the
  existing user-decides flow. A driver never grants permissions to itself.
- Screenshot/frame capture returns the existing `FrameHandle` descriptor
  (shared-memory fallback), never raw pixels in-band — the zero-copy rule
  applies to automation output too. The shell answers a capture with the
  descriptor of the frame the engine last announced for that view, and
  consumes it, so a capture describes exactly one frame.

### Script injection: one gated seam

Rendering and frame delivery have landed, so the DOM-access slice this
record deferred is decided now — as one capability on the existing seam,
not as CDP:

- **Arbitrary JavaScript is a driver capability, gated like the rest of
  automation.** The engine embedder API (`WebView::evaluate_javascript`)
  is exposed only as a driver-facing request behind `automation.enabled`:
  gate off means refusal, never silent acceptance. The request rides the
  `Request` family and carries its own reply channel, so results travel
  back the way every answered request does, and outcomes stay distinct
  values — `Refused` for gate off or unknown view.
- **Injection results cross the seam like any other payload:** bounded and
  validated, never unbounded in-band.
- **An evaluation outlives its view:** if the view closes before the
  result arrives, the pending callback is pruned and the driver sees a
  failed send — the never-block, never-stall rule applied to engine-side
  races.
- **Injection inherits the broker, like everything else a driver does.** A
  script that triggers a permission request waits for the user's decision;
  a driver never grants itself anything through injection.
- **Extensions are the seam's second consumer, with their own grant path.**
  Content scripts run injected JavaScript too, sanctioned per site by
  install-time match patterns the user decides and can revoke — see
  ADR-0014. No consumer gets an unbrokered injection path: content never
  reaches into embedder powers, and neither does a driver without the
  declared toggle.

### CI testability

- The automation contract's CI proof lives in unit tests over injected
  channels — no display, no engine internals: hostile-event rejection
  through the same validation gate, the capability gate refusing driver
  requests by default, and permission requests waiting for the user. The
  headless smoke test then covers the process seam: the binary runs
  headless without a display and exits cleanly.
- When the Servo adapter lands, the same seam gains end-to-end page tests
  (navigate, load state, screenshot) in CI; WebDriver conformance tests
  become possible against the engine's own server.

## Consequences

**Positive:** automation reuses the vetted boundary instead of adding one;
standard tooling works because the engine already speaks WebDriver; the
security posture (brokered permissions, hostile-input validation,
fail-closed toggles) extends to drivers for free.

**Negative:** drivers are limited to what the protocol expresses until CDP
lands — script injection is blunt by design (arbitrary JavaScript behind
the gate), and network interception does not exist yet. The
`automation.enabled` toggle adds one more feature to reason about.
WebDriver server enablement must not leak into default browser operation
(off unless declared).

## Reconsideration triggers

- The Servo adapter milestone reaches rendering: revisit CDP-style
  control and frame-capture ergonomics then.
- A real harness or agent integration shows the typed seam's request set is
  too thin (e.g. needs DOM-level queries): extend the seam deliberately,
  never bolt on a parallel channel.
- If the reply channel proves awkward to serialize across the real process
  split (Servo's `GenericOneshotSender` suggests it will not be), fall back
  to a correlation-id plus a response event on the existing event channel —
  the same seam, no new surface.
- If WebDriver enablement makes our own request family redundant for capture
  (Servo's server already implements `screenshot`), prefer the engine's
  implementation and shrink ours to what WebDriver does not cover.
