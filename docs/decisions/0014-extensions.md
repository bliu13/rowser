# 14. Extensions: hardened core, MV2 as a compatibility layer

**Status:** accepted (phased)

## Context

Extensions are the main third-party code surface a browser carries, and
the ecosystem has converged on one standard shape — WebExtensions — even
as its two largest consumers diverge on version policy: Chrome has sunset MV2,
while Firefox still runs MV2 and MV3 side by side, gated by the manifest
`manifest_version`. rowser wants the ecosystem's install base without
weakening the posture ADR-0001, ADR-0002, and ADR-0006 establish: stable
safe Rust, fail-closed validation at every boundary, permissions and
secrets brokered through the user, and no second control surface.

Three forces shape the answer:

1. **The versions share most of their surface.** Manifest skeleton,
    permission lists, content-script registration, messaging, storage,
    tabs, and options UI behave the same under both. The divergences
    concentrate in background execution (DOM-capable pages versus DOM-less
    service workers), the host-permission split, and the MV3 ban on remote
    code.
2. **Third-party code must not become a bypass route.** An extension is
    content with an install-time identity and declared powers; its scripts
    run under the same strict validation, the same brokered grants, and the
    same logging discipline as any page: page-controlled URLs never ride
    the logs.
3. **Injection needs a grant story before it needs an API.** Arbitrary
    JavaScript reaches a page only through the gated seam ADR-0006 records
    for drivers; extensions are that seam's second consumer, sanctioned per
    site by match patterns the user decides at install time.

## Decision

### One core, version selects semantics at the edges

- **MV3 semantics are the hardened baseline.** Everything new lands MV3-only
    so the compatibility surface cannot grow.
- **MV2 is supported as a compatibility layer**, the Firefox model: one
    runtime, with `manifest_version` selecting semantics at the edges. The
    declared version chooses the background backend and manifest
    normalization — nothing else. Sandbox machinery, validation, brokered
    grants, fail-closed drops, and logging rules apply identically to every
    extension.
- **Normalize once at parse time; validate exactly once afterwards.** The
    parser folds MV2/MV3 differences (action aliases, the host-permission
    split, CSP shape) into one internal representation, and `browser-sandbox`
    validates that single representation. Two validation paths with a
    version differential between them would be an attack surface in itself.

### Background execution: two backends, both confined

- **MV3 service worker:** a DOM-less JavaScript context whose lifetime the
    embedder manages; state persists through storage rather than globals,
    as the platform requires. Neither background flavor has an engine host
    today — the engine's scripting seams are bound to live views — so both
    ride the detached-context investigation recorded below, with the grant
    brokered at install like any other power.
- **MV2 background page:** a hidden document context — no URL bar, no user
    interaction surface, confined by the same sandbox machinery as content.
    The persistent flavor lands before the event-page flavor; event pages
    add an unload/reload lifecycle on top.
- **What backwards compatibility cannot paper over** is stated plainly: an
    MV2 extension that keeps state in background globals or touches the
    background DOM requires its declared backend. Behavior that violates
    MV3 rules under default policy refuses to load, with a diagnostic —
    never silent degradation.

### Unsafe capabilities: enumerated, declared, manually enabled

Some capability cannot be hardened away — remote code (remote scripts,
dynamic evaluation) is the known member. The policy for such capabilities:

- **Declared in the manifest** so the user sees what an extension wants at
    install time; undeclared use of such a capability refuses to load.
- **Default-deny:** declaration is not enablement. A per-extension switch,
    flipped manually by the user, enables the capability for that extension
    only — enabling it for one extension never weakens another extension's
    sandbox.
- **Loud while active:** every run with an enabled unsafe capability logs a
    warning and shows in the status report; the user should never forget
    they enabled it.
- **Narrow blast radius:** the switch relaxes exactly the one enumerated
    rule for that extension. Validation caps, confinement, and logging
    rules still apply. Adding a member to the list is always a deliberate
    decision, never a category — and if a candidate can be secured instead,
    it gets secured.
- **Where the switch lives is pinned at staging step 1, not assumed:**
    settings state today is session-scoped and `browser_config` defers only
    SPLIT_PROCESS and OS_POLICY to next launch, so persisting per-extension
    switches across launches needs a storage decision — ADR-0015 proposes
    one; until it lands they are session-only, and the UI says so.

### Injection grants follow the permission model

Content scripts run injected JavaScript, so the rule governing them is the
driver rule inverted: content must never reach into embedder powers on its
own. An extension earns injection only through grants the user decides at
install time — per-site match patterns, brokered like permissions and
revocable afterwards. A driver's injection path stays gated by
`automation.enabled` per ADR-0006. There is no unbrokered path for scripts
or secrets — the same philosophy the broker applies to HTTP credentials:
only ever requested, never assumed.

The engine offers exactly two injection mechanisms, and both shape what
rowser must build around them (tracked as EG-04 and EG-05 in
[the engine-gap ledger](../reference/engine-gaps.md); decisions below):

- **Registered user scripts** (`UserContentManager`) carry no targeting
    metadata — no match patterns, no run-at timing, no frame scope — so
    per-site matching is rowser's work: the broker decides which installed
    extensions match a navigation and drives injection at load time.
- **Direct evaluation** (`WebView::evaluate_javascript`) runs in the page's
    main world, bound to a live view.

Main-world execution is the isolation gap that matters most: without an
isolated world, an extension's content script shares globals with the
page's scripts — each can observe and tamper with the other. Isolated-world
execution is a precondition for content-script parity with WebExtensions
semantics, so staging gates content-script injection on it resolving —
upstream lands it (servo/servo#13263), or rowser ships an equivalent and
documents the divergence loudly.

### Identity and updates

- **Identity is assigned at install and stable across updates.** The two
    reference browsers disagree on derivation — Chrome hashes the signing
    key, Firefox derives it from the install path — so rowser picks one
    scheme when staging step 1 lands and records the choice there; every
    grant, switch, and log line keys off that identity.
- **Updates re-validate from zero.** An update passes the same fail-closed
    validation as a fresh install: a benign manifest must not ride an
    update into malicious powers, and any newly declared power re-enters
    the user-decides flow.

### Staging

1. Manifest parsing (both versions, normalized) and the install/uninstall
    lifecycle over the existing typed seam; any toggle they need is
    declared in `browser_config::FEATURES` like every other runtime
    feature.
2. The read-only common subset — tabs, storage — backed by existing broker
    state.
3. The MV3 service-worker backend, once the detached-context question
    resolves (EG-06).
4. The MV2 background-page backend; persistent flavor first.
5. Privileged APIs route through the existing permission seam — content and
    extensions request; the user decides.

`docs/explanation/threat-model.md` explicitly scopes extensions out today;
when step 1 lands, that scope-out is replaced by an extensions section —
third-party code is exactly the surface the model exists for.

### Engine gaps: build around them, or ask upstream

The four gaps are EG-04 through EG-07 in
[the engine-gap ledger](../reference/engine-gaps.md), which carries the
current upstream status. This section records what rowser builds, so the
choice — patch upstream or file an ask — is explicit rather than implied:

1. **User-script targeting (EG-04).** `UserScript` carries only its id,
    source, and file name — no match patterns, run-at timing, or frame
    scope. rowser builds per-site matching itself.
2. **Isolated worlds (EG-05).** No isolation primitive exists for
    embedders. rowser contributes isolation there or ships its own — see
    the injection section above.
3. **Detached scripting contexts (EG-06).** The engine's only evaluation
    seam is bound to a live view in the page's main world, so neither
    background flavor has a host. The investigation stands, and its
    fallback is confine-harder-or-refuse-loudly per the triggers below.
4. **No extension host (EG-07).** Nothing engine-side covers install/update
    lifecycle, extension-scoped permissions, or extension messaging — all
    of it is rowser's to build over the typed seam. That is consistent
    with this record: the engine stays a content engine, and the
    extension layer is the embedder's.

Upstream status for all four lives in the ledger. If any of it lands, the
triggers below apply.

## Consequences

**Positive:** the ecosystem's install base works against one security model;
the compatibility layer is confined to manifest normalization plus backend
selection, so the hardened core stays single-path; everything new is
MV3-only, so the legacy surface cannot grow; unsafe capabilities stay
enumerated, user-enabled, and visible instead of scattered.

**Negative:** two background backends to build and confine, and the two
flavors want different lifetimes — MV3 workers are expected to die when
idle, MV2 background pages live as long as the browser — a divergence the
compatibility layer must reconcile or surface; the MV2 layer is legacy
weight carried until the ecosystem leaves it behind; the per-extension
switch adds a settings surface that must stay loud and narrow; how much of
a detached document/JS context Servo can give rowser is an open
investigation before the background backends land.

## Reconsideration triggers

- **Servo ships a native extension host** worth adopting — then evaluate it
    against this model instead of building rowser's own layer.
- **MV2 becomes dead in practice:** Chrome's announced sunset points that
    way; then drop the compatibility layer and keep MV3-only.
- **An unsafe-capability candidate turns out to be securable:** secure it,
    remove it from the switch list. The list shrinks by design.
- **The detached-context investigation shows Servo cannot host either
    background flavor safely:** confine harder or refuse those extensions
    loudly — never weaken the core to accommodate them.
- **Isolated worlds land upstream (servo/servo#13263):** adopt them for
    content-script isolation and drop any rowser-side equivalent.
