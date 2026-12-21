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
| EG-09 | automation | A WebDriver session waits for an open page instead of opening one | not filed — worked around rowser-side |
| EG-10 | sandbox | Confined runs leak their `/tmp/gaol.*` jail directory | not filed — cleanup belongs upstream |
| EG-11 | storage | Profile JSON is written non-atomically; a kill mid-write truncates it and the next run resets to defaults | not filed — ADR-0015 builds around |
| EG-12 | storage | No profile lock over `config_dir`; single-writer is the embedder's job | not filed — ADR-0015 builds around |
| EG-13 | storage | Single directory seam: cache cannot be separated from persistent state in the pinned release | unreleased on main |
| EG-14 | content | No embedder download seam: `<a download>` and attachment responses have no path to the user | [servo/servo#40210](https://github.com/servo/servo/issues/40210), open |
| EG-15 | print | No embedder print API; there is no seam to build a print or PDF flow on | not filed — ask recommended |
| EG-16 | automation | No DevTools surface: inspect tooling has no seam to build on | not filed — ask recommended |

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
  loaded page. Short-lived modes made this fatal: rowser's headless report
  used to exit after printing and `--servo-url` ended when its page
  settled, so a session started alongside either was dead before a driver
  command landed. The windowed UI persists, but its driver cannot mint views
  itself (`NewWindow` is refused in v1 — view ids belong to the broker).
  rowser-side status: [cli.md](cli.md) and
  [architecture.md §Known gaps](../explanation/architecture.md#known-gaps).
- **Build-around:** implemented 2026-12-20 — with `--webdriver-port`, both
  short-lived modes now stay alive after their report or page settles,
  ending on the driver's session shutdown (`DELETE /session/<id>/servo/shutdown`)
  or a termination signal (per-mode behavior in [cli.md](cli.md)). A page
  is always open by then, so an attach can land; `NewWindow` stays refused
  (broker view-id allocation), so a driver still cannot mint views.
- **Upstream:** not filed — the wait is inherent to the server's attach-only
  session handshake; the actionable half for embedders is keeping a page
  open, which rowser now does.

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

### EG-11 — Profile JSON is written non-atomically; a kill mid-write truncates it

- **Area:** storage
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  Source-verified in the pinned release: `write_json_to_file` (servo-base)
  is a plain `File::create` — truncate-and-write, no temp-file-plus-rename —
  while `read_json_from_file` treats both open failures and deserialization
  failures as warn + error, so callers fall back to declared defaults.
- **Impact:** profile state (cookies, HSTS, localStorage, auth cache) written
  at the moment of a crash or kill is lost and silently reset on the next
  run — the engine's tolerance turns corruption into a logged warning and a
  fresh profile, not an error.
- **Build-around:** ADR-0015: the single-writer lock removes concurrent
  interleaving, and documented deletion/recreation semantics treat "engine
  state reset to defaults" as an expected outcome. rowser-owned files
  (`rowser.json`) are written atomically rowser-side (temp file plus
  rename); engine files cannot be made atomic from outside the seam.
- **Upstream:** not filed — ADR-0015 builds around; temp-file-plus-rename
  writes stay a candidate upstream ask.

### EG-12 — No profile lock: single-writer over `config_dir` is the embedder's job

- **Area:** storage
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  Code search across the pinned release finds no lock, singleton, or
  instance-coordination mechanism over `config_dir` — nothing stops two
  processes pointing at the same profile directory. (Absence verified by
  search; consistent with the engine's per-process design.)
- **Impact:** two writers interleave their writes over shared files with no
  coordination; combined with EG-11 the failure mode is silent state reset,
  not an error. The engine's SQLite-backed stores keep SQLite's own file
  locking; the JSON profile files have nothing.
- **Build-around:** ADR-0015: rowser enforces single-writer at its seam with
  an exclusive-create lock file in the profile root, reclaimed when the
  holder is dead.
- **Upstream:** not filed — single-writer is embedder policy; ADR-0015 owns
  it.

### EG-13 — Single directory seam: cache cannot be separated from persistent state

- **Area:** storage
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  `Opts` in the pinned release exposes exactly one location knob —
  `config_dir`, plus a `temporary_storage` flag — so HTTP disk cache, image
  cache, and persistent stores all share one directory. A split into
  `cache_directory` / `storage_directory` exists on servo's `main` but is
  unreleased.
- **Impact:** rowser cannot honor a strict XDG separation (cache under
  `$XDG_CACHE_HOME`, state under the config root) with the pinned engine;
  everything deleted as "profile" includes cache, and a cache-only purge
  means wiping the whole root or waiting for the engine split.
- **Build-around:** ADR-0015 keeps a single root and documents the deviation;
  its reconsideration triggers fire when the split ships in a pinned release.
- **Upstream:** on servo `main` (`cache_directory` / `storage_directory`),
  unreleased as of 2026-12-20 — watch for the release rather than file.

### EG-14 — No embedder download seam: downloads have no path to the user

- **Area:** content
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  Source-verified in the pinned release: the embedder crate exposes no download
  API at all — no `WebView` method, no delegate hook, no `Opts` knob. The only
  internal trace is a CSP initiator mapping for download-initiated fetches in
  servo-net; upstream, servoshell mishandles download-type responses
  (`application/octet-stream`) instead of downloading them.
- **Impact:** every download affordance a page offers — `<a download>`,
  `Content-Disposition: attachment` — has no path to the user: no engine event
  drives a downloads UI, and no seam hands the response to one.
- **Build-around:** none at the embedder layer. Response body, progress, and
  cancellation live in the engine's fetch stack, so intercepting navigations to
  reimplement downloads would fork engine behaviour. Wait for the seam.
- **Upstream:** [servo/servo#40210](https://github.com/servo/servo/issues/40210),
  open — watch rather than file a duplicate.

### EG-15 — No embedder print API: printing has no seam to build on

- **Area:** print
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  Source-verified in the pinned release: the embedder crate exposes no print
  API — no `WebView` method, no delegate hook, no `Opts` knob; servo-base's
  `PrintTree` is a debug tree printer, unrelated. Whether `window.print()`
  does anything beyond satisfying test expectations is unverified; either way
  there is no embedder-visible output path (preview, PDF, paper geometry).
- **Impact:** rowser cannot offer print, print preview, or Save-as-PDF: the
  engine has no seam through which paginated output could reach the embedder.
- **Build-around:** none — printing is inherently an embedder feature (paper
  size, preview UI, PDF writer) fed by engine-side pagination that does not
  exist in the pinned release. Defer until the engine grows the seam.
- **Upstream:** not filed — a tracker search of servo/servo surfaced no
  embedder print API ask; filing one is the recommended next step.

### EG-16 — No DevTools surface: inspect tooling has no seam to build on

- **Area:** automation
- **Observed:** verified 2026-12-20 against Servo 0.9 (crates.io release).
  Source-verified in the pinned release: the embedder crate exposes no
  DevTools surface at all — no inspector protocol, no DOM tree query, no
  console-history accessor, no delegate hook that would carry any of them.
  The WebDriver seam (EG-09's area) speaks the W3C driver protocol only;
  Servo's own remote-debugging work is not part of the crates.io release.
- **Impact:** rowser cannot offer Chrome/Firefox-style "inspect element", a
  DOM panel, or a DevTools console history: the engine has no seam through
  which any of that could reach an embedder UI. Console output does cross
  the seam as events (`show_console_message`), but that is a live firehose,
  not a queryable history.
- **Build-around:** none worth building — reimplementing DOM traversal or
  a protocol over the paint pipeline would fork engine behaviour at the
  layer users most rely on DevTools for. Defer until the engine grows the
  seam.
- **Upstream:** not filed — file an ask (embedder-facing inspector
  protocol) before building around it; the WebDriver protocol already
  carries element-level commands, so a scoped first step may be a
  WebDriver-extension ask rather than a new protocol.
