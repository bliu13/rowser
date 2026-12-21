# 16. Popup policy: content-requested browsing contexts are a shell-decided capability

**Status:** accepted (phased)

## Context

Content can ask for a new browsing context. Servo's `WebViewDelegate` trait
routes those asks — the canonical case is `window.open()` — through
`request_create_new`, and the embedder decides: build a new webview from the
request, or ignore it, which by contract answers "no new webview" and leaves
the page's `window.open()` returning null per spec. Four forces shape what
rowser should decide here.

1. **The current behavior is a decision, and it is refusal.** rowser's
    adapter ignores the request deliberately (a debug log names the view):
    view lifecycle belongs to the broker — ids arrive with `CreateView`
    commands, tabs are what the shells display — and the protocol has no event
    for the engine to announce a view it created on its own. The trait default
    (an empty body) would have blocked popups *by accident*; rowser decided
    to block them instead. What is missing is not the seam but the policy:
    when — if ever — should a page get a new context, who decides, and what
    does the user see?

2. **The major browsers converge on activation-gated popups.** Chrome and
    Firefox both block popups by default: `window.open()` without user
    activation is blocked, the site can be whitelisted for exceptions (Chrome's
    per-site popup setting; Firefox's per-site exception, blocking-on-by-default
    exception, blocking-on-by-default
    since v71), and the block is not silent to the user who cares — Chrome
    surfaces it with an indicator beside the address bar, Firefox keeps the
    per-site exception state in its page-permission settings. New contexts
    opened *with* a user gesture (a click calling `window.open()`, or
    following a `target="_blank"` link) are allowed; whether an allowed
    context lands as a tab or a window follows each browser's conventions
    and settings. The shape users
    expect is therefore: silent refusal of un-gated popups, visible refusal
    when the blocker acts, acceptance when the gesture says the user asked for
    it.

3. **The pinned seam carries none of that context.** Servo 0.9's
    `CreateNewWebViewRequest` holds a Servo handle and a responder — nothing
    else: no user-activation signal, no requested URL, no window features. The
    embedder cannot tell *why* a context was requested or *what* it would show;
    it can only accept (build) or refuse (ignore). The script-side routing that
    produces the request is not part of the published facade crate, so whether
    Servo itself gates `window.open` on activation before consulting the
    embedder cannot be verified from the pinned sources. Consequence: a
    Chrome/Firefox-style activation gate is *not enforceable at rowser's seam
    today*; whatever policy lands must work with an all-or-nothing accept/refuse
    decision that carries no request context.

4. **Accepting would cross three architectural boundaries at once.** A view
    rowser accepts must still be broker-allocated (id uniqueness is the
    protocol's contract — the same reason WebDriver's `NewWindow` is refused),
    must appear in the shells' tab UI, and its first navigation must pass the
    broker's fail-closed URL policy. The third is subtle precisely because the
    seam hides the requested URL: if an accepted request lets the engine
    navigate the new view somewhere page-controlled, rowser needs that
    navigation to be routed through the same validation as every other
    script-initiated load. This is a capability decision in the ADR-0006
    sense — gated, declared, surfaced — not a seam fix.

## Decision

### Refusal stays until an acceptance path exists — it never degrades to acceptance

v1 (today): content-requested contexts are refused. The request is ignored,
`window.open()` returns null per spec, and the refusal is logged with the
view id and never the page's payload. This remains in force until the
acceptance path below is built; a missing implementation is never a reason to
auto-accept. Auto-accepting would hand every page — including third-party
ads and injected scripts — context creation with no user involvement, which
is the exact behavior the major browsers' default blocker exists to stop.

### The target policy: shell-mediated acceptance, activation where the seam allows it

When this is built, a content-requested context becomes a shell-decided
capability:

1. **Engine → shell:** a protocol event announcing the request (parent view,
    whatever context the seam exposes at that point). Nothing reaches a shell
    UI without passing through the broker like every other engine announcement.
2. **Shell decision:** accept or refuse. The conventional gate is user
    activation — allow on a gesture, refuse without one, surface a blocked
    popup like Chrome and Firefox do — and since the pinned seam exposes no
    activation signal, the interim gate is simply "the user (or a remembered
    per-site setting) said yes". Per-site memory follows the browsers'
    exception lists; it is settings state, not security state.
3. **Broker allocation:** an accepted request creates the view through the
    ordinary `CreateView` path — id uniqueness and tab lifecycle stay the
    broker's, unchanged from any other new tab.
4. **URL policy:** the new view's first navigation must pass
    `browser-sandbox::validate_navigable_url` exactly like every other
    script-initiated load. Because the seam hides the requested URL, the
    implementation must verify how an accepted request's navigation is routed
    (through `schedule_navigation`'s gate, or a path that bypasses it like
    embedder-initiated loads do) and close the bypass before accepting anything.

An upstream seam ask accompanies this: activation and requested-URL context
on `CreateNewWebViewRequest` would let rowser implement the browsers' actual
policy instead of a weaker shell-gate approximation. Filing it is recommended
when the build starts; it does not block the phased decision above.

### No change to the WebDriver refusal here

`NewWindow` stays refused for its own reason (driver-created views would
carry unallocated ids); this record governs *content*-requested contexts. If
automation ever needs window minting, it gets its own decision — the two
paths share the broker-allocation constraint but not the policy.

## Consequences

**Positive:** the v1 behavior is honest and spec-shaped (null, deliberate,
logged) instead of accidental; the target policy matches what Chrome and
Firefox users already expect; the capability posture stays consistent with
ADR-0006 — gated, declared, surfaced; and no protocol surface is added before
its design lands.

**Negative:** pages that open login flows through `window.open` — OAuth
redirects, payment popups — fail with null in v1, and a silent null is poor
UX until the shell can at least say a popup was blocked; the build spans the
protocol, both shells, and the broker, plus per-site settings state; and the
URL-policy guarantee for accepted popups adds verification surface the seam's
missing context makes easy to get wrong.

## Reconsideration triggers

- **The pinned engine exposes activation or request context on
  `CreateNewWebViewRequest`** (a newer Servo release): implement the real
  activation gate and file or drop the upstream ask accordingly.
- **Login-flow breakage becomes common in practice:** reconsider whether a
  visible, gesture-triggered auto-open (accept-on-click with UI surfacing) is
  the right interim before full per-site memory exists.
- **Automation demand for window minting arrives:** decide the WebDriver
  path separately — it shares the broker-allocation constraint, not this
  policy.
