# 6. Browser automation & LLM control: typed protocol seam, capability-gated

**Status:** accepted

## Context

The browser must be drivable by programs — CI test harnesses and LLM
agents — without a display, and without growing a second, unvetted control
channel beside the security architecture. Three forces shape the answer:

1. **One contract already exists.** ADR-0001/0005 established
    `browser-protocol` as the single typed seam between shell, broker, and
    engine; `headless_smoke` already drives the full stack through injected
    channels. A second control surface (a bespoke RPC layer, or an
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
  an answer takes a oneshot sender for its response — the same shape Servo's
  embedder uses (`WebDriverCommandMsg::TakeScreenshot(webview_id, rect,
  Sender<Result<...>>)`; every responding command carries a
  `GenericOneshotSender`). The channel _is_ the correlation: no second
  control surface, no request-id bookkeeping, and one shape that works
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
  speculative (same reasoning as ADR-0005's related section).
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

### CI testability

- The headless smoke test stays the automation contract's CI proof: no
  display, no engine internals, hostile-event rejection asserted through
  the same validation gate.
- When the Servo adapter lands, the same seam gains end-to-end page tests
  (navigate, load state, screenshot) in CI; WebDriver conformance tests
  become possible against the engine's own server.

## Consequences

**Positive:** automation reuses the vetted boundary instead of adding one;
standard tooling works because the engine already speaks WebDriver; the
security posture (brokered permissions, hostile-input validation,
fail-closed toggles) extends to drivers for free.

**Negative:** drivers are limited to what the protocol expresses until CDP
lands — no DOM queries or network interception yet. The `automation.enabled`
toggle adds one more feature to reason about. WebDriver server enablement
must not leak into default browser operation (off unless declared).

## Reconsideration triggers

- The Servo adapter milestone reaches rendering: revisit CDP-style control
  and frame-capture ergonomics then, as ADR-0005 anticipated.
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
