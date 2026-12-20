# Engine gaps: known Servo limitations

A living ledger of known Servo limitations and deviations that affect
rowser work, each entry verified against a pinned Servo release. Entries
carry stable IDs (`EG-NN`) so ADRs, debug guides, and test fixtures can cite
them without drifting when prose moves elsewhere.

Scope: engine limitations only — things Servo itself does, or fails to do.
Work rowser has not finished yet lives in the owning document; the rowser-side
status summary is [architecture.md §Known gaps](../explanation/architecture.md#known-gaps).

## Index

| ID | Area | One line | Upstream |
| :----- | :------------------ | :------------------------------------------------------- | :----------------------------- |
| EG-01 | paint/SVG | Inline `<svg>` with an explicit `xmlns` paints nothing | [servo/servo#50993](https://github.com/servo/servo/issues/50993), open |
| EG-02 | paint/SVG | Formatted whitespace around inline SVG blanks the paint | not filed — narrow first |
| EG-03 | paint/SVG | A `<style>` element or attribute disturbs an SVG page | [servo/servo#45318](https://github.com/servo/servo/issues/45318), in progress |
| EG-04 | scripting | User scripts carry no targeting metadata | no tracker — build-around |
| EG-05 | scripting | No isolated worlds for embedders | [servo/servo#13263](https://github.com/servo/servo/issues/13263), open |
| EG-06 | scripting | No detached scripting contexts | no open work — ask decision with ADR-0014 |
| EG-07 | extensions | No engine-side extension host | none by design |
| EG-08 | sandbox | Servo ships no Windows containment profile | no tracker — ask recommended |
| EG-09 | automation | A WebDriver session waits for an open page instead of opening one | not filed — embedder-side fix |
| EG-10 | sandbox | Confined runs leak their `/tmp/gaol.*` jail directory | not filed — cleanup belongs upstream |

## Lifecycle

- Add an entry the moment an engine behaviour is observed deviating or
  blocking — the same moment a code comment would be written. Record how it
  was verified, against which engine version, and on what date.
- Re-test every open entry after an engine bump; update it or close it.
  Never delete an entry silently: close it with the verification that showed
  it resolved.
- The Upstream column is the actionability record: a filed issue link, "no
  tracker" (decide whether to file an ask), or "none by design". When an
  entry says an ask is needed, decide explicitly — patch upstream or build
  around — and record the decision in the owning ADR.

## Entries

### EG-01 — inline `<svg>` with an explicit `xmlns` paints nothing

- **Area:** paint/SVG
- **Observed:** 2026-12-20 against Servo 0.9 (crates.io release, December
  2026). Pixel-counted screenshots of minimal repro pages served over
  loopback HTTP: the attribute is the sole trigger — the same markup without
  it paints, and `viewBox`, `<path>`, nested shapes, and cumulative paths all
  paint without it. html5ever parses the attribute per spec (in HTML it is an
  ordinary attribute), so the deviation appears downstream of parsing.
- **Impact:** any page region built from xmlns'd inline SVG stays blank with
  no warning logged either way; the google.com logo is one such case.
- **Research 2026-12-20:** the only inline-SVG rework in flight upstream is
  the resvg delegation — inline SVG subtrees are rasterized outside the
  document ([servo/servo#38188](https://github.com/servo/servo/pull/38188),
  discussed in
  [servo/servo#42190](https://github.com/servo/servo/issues/42190) and
  [servo/servo#45318](https://github.com/servo/servo/issues/45318)); whether
  it explains the `xmlns` trigger is unverified and worth a comment on
  #50993. Comparative baseline: headless screenshots of the EG-01..03 repro
  series show Chromium and Firefox painting every variant, so the deviation
  is Servo-specific.
- **Build-around:** none possible rowser-side — it is engine paint behaviour.
  Test fixtures avoid the attribute and cite this entry.
- **Upstream:** [servo/servo#50993](https://github.com/servo/servo/issues/50993),
  filed 2026-12-20, open.

### EG-02 — formatted whitespace around inline SVG blanks the paint

- **Area:** paint/SVG
- **Observed:** 2026-12-20 against Servo 0.9, same experiment series as
  EG-01. Compact single-line markup painted the expected pixels; formatted
  multi-line or indented markup around inline `<svg>` painted none of the
  shapes, while a single whitespace node around the element rendered fine and
  formatted div-based layout pages were unaffected. The exact trigger is not
  fully narrowed.
- **Impact:** fixture and generated SVG markup must keep whitespace around
  inline `<svg>` minimal — see `crates/browser-entry/tests/fixtures/svg.html`.
- **Build-around:** keep inline SVG markup compact — shapes on one line
  each, and whitespace around the `<svg>` element minimal.
- **Upstream:** not filed — narrow the trigger before filing; the likely
  seam is the resvg serialization path tracked under EG-01/EG-03, so
  cross-link rather than file a duplicate.

### EG-03 — a `<style>` element or attribute disturbs an SVG page

- **Area:** paint/SVG
- **Observed:** 2026-12-20 against Servo 0.9, same experiment series as
  EG-01. A `<style>` element on an SVG page painted CSS text as visible
  content and disturbed layout; an inline `style` attribute produced a stray
  glyph and a shifted layout.
- **Impact:** real pages that style inline SVG can render wrongly in regions
  rowser cannot inspect.
- **Research 2026-12-20:** closest in-flight upstream work is
  [servo/servo#45318](https://github.com/servo/servo/issues/45318) (in
  progress): external styles never reach the resvg rasterizer; the proposed
  workaround serializes stylesheets into usvg's `style_sheet` option, with
  cross-document selectors and context-inherited CSS variables still open.
  Our symptom differs (the `<style>` text painted as content) but shares
  that seam — cross-link, don't duplicate-file.
- **Build-around:** fixtures avoid both mechanisms and cite this entry.
- **Upstream:** [servo/servo#45318](https://github.com/servo/servo/issues/45318), in progress (closest match; see Research).

### EG-04 — user scripts carry no targeting metadata

- **Area:** scripting/extensions
- **Observed:** verified against Servo 0.9 (December 2026); carried into this
  ledger from ADR-0014, which records that the latest upstream API work
  (merged February 2026, shipped in 0.9) added add/remove plumbing only.
  `UserScript` carries only its id, source, and file name — no match
  patterns, run-at timing, or frame scope.
- **Impact:** per-site matching is rowser's work: the broker decides which
  installed extensions match a navigation and drives injection at load time.
- **Research 2026-12-20:** no upstream tracker covers targeting metadata.
  Both reference engines keep per-site matching in the extension layer —
  Chrome's `chrome.scripting` and Firefox's `browser.scripting`
  registration APIs carry matches, run-at timing, and frame scope, decided
  at install and revocable — with the engine providing only injection and
  isolation primitives. rowser's build-around (ADR-0014) therefore matches
  industry layering.
- **Build-around:** ADR-0014 staging — targeting is built over the typed
  seam, decided at install and revocable afterwards.
- **Upstream:** no tracker; resolved as build-around — no ask needed, this
  is the layering both reference engines use.

### EG-05 — no isolated worlds for embedders

- **Area:** scripting/extensions
- **Observed:** verified against Servo 0.9 (December 2026); carried into this
  ledger from ADR-0014. No isolation primitive exists for embedders, so a
  content script would share globals with the page's scripts — each can
  observe and tamper with the other.
- **Impact:** isolated-world execution is a precondition for content-script
  parity with WebExtensions semantics; ADR-0014 staging gates content-script
  injection on it resolving.
- **Research 2026-12-20:** the issue has fresh activity: on 2026-10-10 jdm
  (Servo core) posted a Gecko analysis — isolation there combines Xray
  wrappers with sandbox globals (a distinct principal gives asymmetric
  access; the sandbox global's prototype is the content window; wrapper
  callbacks pick the Xray view), with searchfox and firefox-source-docs
  links. Chrome runs content scripts in isolated worlds (the issue's own
  reference). Still unassigned, labelled very complex.
- **Build-around:** rowser contributes isolation upstream or ships an
  equivalent and documents the divergence loudly (ADR-0014).
- **Upstream:** [servo/servo#13263](https://github.com/servo/servo/issues/13263)
  ("We need a way to execute third party script in a pipeline"), open since
  2016, unassigned, labelled very complex; Gecko mechanism mapped in-thread
  2026-10.

### EG-06 — no detached scripting contexts

- **Area:** scripting/extensions
- **Observed:** verified against Servo 0.9 (December 2026); carried into this
  ledger from ADR-0014. The engine's only evaluation seam
  (`WebView::evaluate_javascript`) is bound to a live view in the page's main
  world.
- **Impact:** neither extension background flavor has a host — MV3 service
  workers are expected to die when idle, MV2 background pages live as long as
  the browser — so ADR-0014 staging places both backends behind this question
  resolving.
- **Research 2026-12-20:** no upstream tracker. Neither reference engine
  attaches background logic to a page's world: Chrome MV3 hosts it in
  service workers (script contexts detached from any page, owned by the
  extension process) plus `chrome.offscreen` documents for DOM-bound work;
  Firefox keeps it in extension-owned pages. Servo has no equivalent seam.
- **Build-around:** the investigation stands; its fallback is
  confine-harder-or-refuse-loudly per the ADR-0014 triggers.
- **Upstream:** no open work targets this; ask decision stays with the
  ADR-0014 investigation.

### EG-07 — no engine-side extension host

- **Area:** extensions
- **Observed:** verified against Servo 0.9 (December 2026); carried into this
  ledger from ADR-0014. Nothing engine-side covers install/update lifecycle,
  extension-scoped permissions, or extension messaging.
- **Impact:** all of it is rowser's to build over the typed seam. This is a
  design boundary — the engine stays a content engine, and the extension
  layer is the embedder's — not a defect; the entry exists so the
  build-around decision has one status reference.
- **Research 2026-12-20:** both reference engines keep extension machinery
  in the browser layer (Chrome: `chrome/browser/extensions` over Blink;
  Firefox: `toolkit/components/extensions` over Gecko) — the engine stays a
  content engine, matching Servo's posture. Ecosystem survey: no
  third-party full Servo browser exists; per the Servo Book, embedding
  options are servoshell (demo browser), tauri-runtime-verso (Tauri
  runtime), and servo-gtk (GTK4 widget) — none hosts extensions, so there
  is no precedent to copy.
- **Build-around:** ADR-0014 staging steps 1-2.
- **Upstream:** none by design; ADR-0014 reconsideration triggers cover a
  native host landing.

### EG-08 — Servo ships no Windows containment profile

- **Area:** sandbox
- **Observed:** carried into this ledger from
  [architecture.md §Known gaps](../explanation/architecture.md#known-gaps);
  re-verified 2026-12-20: no upstream issue mentions a Windows containment
  profile (title search over servo/servo: zero matches), and Servo's README
  lists Windows as a supported build/run platform while staying silent on
  containment. Both reference engines do sandbox content processes on
  Windows: Firefox since Fx76 (job lockdown, USER_LIMITED token, low
  integrity level, Win32k lockdown mitigations — Mozilla wiki
  Security/Sandbox); Chromium sandboxes content processes on every desktop
  platform. The gap is real and untracked.
- **Impact:** rowser's `os/windows.rs` names the OS truthfully but drives
  nothing; Windows reports no containment on either axis — it runs
  unsandboxed and says so.
- **Build-around:** none — the honest report stands rather than claiming a
  confinement that does not exist (the ADR-0001 posture).
- **Upstream:** no tracker; ask recommended — the ADR-0001 honest-report
  posture stands either way.

### EG-09 — a WebDriver session waits for an open page instead of opening one

- **Area:** automation
- **Observed:** 2026-12-20 against servo-webdriver-server 0.9 (vendored
  source). `handle_new_session` never navigates: it waits — up to five
  minutes — for a top-level browsing context to exist, and an embedder-
  created webview's context only opens after its first navigation completes
  (document activation → session history → new browsing context). Session
  creation is attach-only; nothing in the handshake creates a page.
- **Impact:** a driver can only attach to a browser that already has a
  loaded page. Short-lived modes make this fatal: rowser's headless report
  exits after printing and `--servo-url` ends when its page settles, so a
  session started alongside either is dead before a driver command lands.
  The windowed UI persists, but its driver cannot mint views itself
  (`NewWindow` is refused in v1 — view ids belong to the broker). rowser-
  side status: [cli.md](cli.md) and
  [architecture.md §Known gaps](../explanation/architecture.md#known-gaps).
- **Build-around:** keep a page open and the session lives as long as the
  browser does. A headless keep-alive while the server runs (pump until the
  driver shuts down) is the candidate fix; until then the limit is
  documented, not worked around.
- **Upstream:** not filed — the wait is inherent to the server's attach-only
  session handshake; the actionable half for embedders is keeping a page
  open.

### EG-10 — confined runs leak their `/tmp/gaol.*` jail directory

- **Area:** sandbox
- **Observed:** 2026-12-20. gaol 0.2.1 (Servo's confinement crate) builds
  its Linux jail with `mkdtemp("/tmp/gaol.XXXXXX")` and mounts a tmpfs
  inside it (`platform/linux/namespace.rs`); the crate has no cleanup path
  anywhere — no umount, rmdir, unlink, or drop logic (source-verified across
  0.2.1). Empty leftover directories under `/tmp` were observed after
  confined runs.
- **Impact:** one directory per confined content-process run accumulates,
  regardless of how the process exits. Only reachable where the gaol jail
  runs: x86-64 Linux declines activation by default (ADR-0001), so today
  this needs the `ROWSER_CONTENT_SANDBOX=1` override and default sessions
  are unaffected. If the decline is ever lifted, the leak becomes per-run in
  normal operation.
- **Build-around:** none needed while activation declines; revisit before
  lifting it — cleanup belongs upstream, not in rowser.
- **Upstream:** not filed — the fix belongs in gaol itself; worth filing
  before any decision to lift ADR-0001's decline.
