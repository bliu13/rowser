# 7. CI/CD & repository hygiene: MegaLinter on PRs, labeler, Dependabot

**Status:** accepted

## Context

rowser's CI currently runs Rust-native checks only (tests, clippy, coverage,
a 12-target cross-build matrix, `cargo-deny`). The repository also contains
surface area none of those checks cover: shell scripts, GitHub Actions YAML,
markdown docs, editor/tool config. Three gaps and two additions were on the
table:

1. **Non-Rust hygiene is unverified.** Shell scripts, workflows, and docs
    can drift (broken YAML, unquoted variables, stale links) without anything
    noticing. Hand-rolled per-language linters in CI is a maintenance tax we
    do not want to pay alone.
2. **PR triage is manual.** With no labels or automation, every PR needs a
    human to categorize it, and dependency updates arrive ad hoc.
3. **Browser testing needs a decision, not just a tool.** ADR-0006 chose
    WebDriver as the standard control protocol. The question this ADR answers
    is what _harness_ drives it: roll our own shell-script E2E, or adopt an
    industry tool.

## Decision

### Repo-wide linting: MegaLinter on pull requests

Add `.github/workflows/mega-linter.yml` running `oxsecurity/megalinter`
on pull requests targeting `main`. Configuration
lives in `.mega-linter.yml` at the repo root, scoped to what the repo
actually contains:

- **Enabled**: shell scripts (shellcheck/shfmt), GitHub Actions (actionlint
  and zizmor), YAML, markdown (markdownlint), JSON, editorconfig,
  spell-check (cspell with a project dictionary for browser/Servo
  vocabulary), and link checking (lychee). The list names linters one by
  one: MegaLinter's descriptor-level `ENABLE` would activate every linter
  under a descriptor, including ones this project has not chosen.
- **Disabled with reasons**: Rust linting (clippy/fmt are already enforced
  by the host-checks job with stricter settings — duplicating them in
  MegaLinter would create two sources of truth for the same rule),
  copy-paste detection (jscpd would fire on the deliberate validator
  test-matrix patterns), TOML (MegaLinter ships no TOML linter; cargo
  tooling already covers manifests), and MegaLinter's full language surface
  (the repo is Rust + docs + config only).
- **Reporting, not auto-fix**: MegaLinter reports on the PR (checks +
  comment); `APPLY_FIXES` stays off. An automated bot committing fixes
  contradicts the "no commits unless asked" rule and hides real problems
  behind a green run.
- **License**: MegaLinter runs in CI as an external tool (Docker image,
  AGPL-3.0). It is not a dependency of this workspace — nothing in `Cargo.toml`
  or the crate tree references it — so ADR-0004's dependency policy is
  untouched. `deny.toml` governs dependencies, not CI tooling.

### PR labeling: `.github/labeler.yml` + labeler action

Add `release-drafter`-style labeling via `actions/labeler` with
path-based rules: `crates/browser-protocol/**` → `protocol`,
`crates/browser-core/**` → `core`, `docs/**` → `documentation`,
`scripts/**` → `scripts`, `.github/**` → `ci`, `*.md` → `documentation`,
and so on. Labels are defined in the repository settings up front (a plain
`pull_request` job cannot create labels); the action runs on a
`pull_request`-only configuration (not `pull_request_target`) so forks
cannot steal write permissions.

### Action pinning: commit SHAs, not moving tags

Every `uses:` in `.github/workflows/` is pinned to a full commit SHA with the
version kept as a trailing comment:

```yaml
- uses: owner/action@<40-char-sha> # vX.Y.Z
```

Why: a moving tag (`@v4`, `@main`) is a mutable reference. Whatever the
upstream maintainer repoints it to runs with our workflow's permissions on our
runners. A commit SHA is immutable — the code we review is the code that
executes. The trailing version comment is not decoration: it is what lets
Dependabot resolve the SHA pin and propose a bump. **Removing it silently
disables Dependabot for that action**, so the comments are load-bearing.

Pin only actions, and only popular, widely-used ones. Shell steps are not
pinned because they are not actions to pin: the Rust toolchain comes from
`rust-toolchain.toml` (both cargo workflows mirror it into a
`RUST_TOOLCHAIN` env var), helper tools
(cargo-deny, cargo-llvm-cov) are installed from version-pinned published
releases with checksum verification, and everything cargo itself fetches
honors the committed `Cargo.lock` (`--locked`). `deny.toml` gates the
dependency graph either way.

### Dependency updates: Dependabot

Add `.github/dependabot.yml` (the pattern Servo itself uses):

- **Grouping**: one PR per ecosystem. The cargo ecosystem's direct and
  indirect updates collapse into a single `rust-dependencies` group; the
  github-actions ecosystem into a single `actions` group. Family-by-family
  groups (serde here, logging there) meant reviewing five near-identical PRs
  for one weekly run. Batch review is the right granularity for a workspace
  this size — CI (tests, clippy, `cargo-deny`) is the gate, not PR splitting.
- **Cooldown** before updates land, so a just-published bad release is not
  pulled in immediately.
- **Cadence**: weekly for both ecosystems. The github-actions entry moved off
  monthly because the SHA pins in the workflows are only as current as
  Dependabot makes them.
- `Cargo.lock` is committed, so updates are reviewable diffs, and `cargo-deny`
  already gates what lands.
- Grouped PRs stay true batches by default: an omitted `open-pull-requests-limit`
  is unlimited, so the cap here (5) is only a backstop against runaway volume.

### Browser E2E testing: industry tools, not shell scripts

Decision: **no bespoke shell-script E2E.** When browser tests become
legitimate (Servo adapter renders pages), the harness is an industry tool:

1. **Rust side**: `cargo-nextest` for the unit/integration loop (process-per-
    test isolation, JUnit/XML reporting, flaky-test retries) — the Rust
    community's standard next step beyond `cargo test`.
2. **Browser side**: **Playwright (TypeScript)** driving rowser through the
    WebDriver endpoint (ADR-0006). Playwright speaks WebDriver natively, gives
    CI-grade tracing/screenshots, and is the tool LLM agents already use —
    which is exactly the automation target. A hand-rolled script suite would
    reinvent all of that badly.
3. **Boundary**: the E2E suite lives in a top-level `tests/e2e/` directory
    (Node/TypeScript, Playwright config) — test tooling, not a shipped
    dependency; `deny.toml` and the MPL-2.0 crate policy are unaffected. The
    suite runs in CI only once the adapter renders; until then the headless
    smoke test is the contract proof.

### Change-based CI triggering

The CI workflow runs only when relevant changes land, at two levels:

1. **Workflow-level `paths` filter** (repeated under `push` and
    `pull_request` — GitHub does not share one filter across events): a coarse
    superset (`**.rs`, `**.toml`, `Cargo.lock`, `ci.yml`). Docs- or
    script-only commits never start a run.
2. **A `changes` job** makes the per-job decision: it reads the actual file
    list (GitHub's PR file list, or `git diff` between the push's before/after
    SHAs) and classifies into `rust` (host-checks, coverage, cross-targets)
    and `supply_chain` (cargo-deny) outputs. The classifier is **fail-open**:
    when the list cannot be computed (new branch, force-push that dropped the
    before SHA, API error), every job runs. Skipping work is an optimization;
    a check is never skipped by accident.

MegaLinter and the labeler are deliberately exempt: cspell lints the whole
tree (including `.rs` files), and the labeler derives labels from changed
paths, so path-filtering either would break them. The two path lists are
redundant by design and must be kept in sync.

One pitfall: a job skipped by `if:` (or a run skipped by the `paths` filter)
does not satisfy a branch-protection requirement — the check stays pending
and blocks merges. So if a status check is ever made required, require the
`changes` job (or a dedicated gate), never one of the path-gated jobs.

## Consequences

**Positive:** non-Rust drift is caught on every PR by a maintained tool
instead of hand-rolled jobs; PRs are labeled and dependencies updated
automatically with review gates; action pins are immutable so a compromised or
sloppily-retagged upstream cannot silently change what CI runs; browser
testing has a credible, industry-standard path that doubles as the
LLM-automation surface. Docs-only churn no longer burns CI minutes.

**Negative:** MegaLinter adds a Docker-based CI job (slower first run, image
pull); the labeler/Dependabot bots add PR noise unless grouping/cooldown are
tuned; the Playwright E2E suite introduces a Node toolchain into the repo
(test-only); change-based triggering adds one small gating job to every
run that does start, and its path list duplicates the workflow-level
filter. Two linters could overlap (markdownlint vs. prose style) — the
`.mega-linter.yml` scoping is the mitigation.

## Reconsideration triggers

- MegaLinter's AGPL image ever gets pulled into the build itself (it must
  not be).
- The E2E suite outgrows Playwright's model (e.g. needs in-process engine
  control that WebDriver cannot express) — then the typed seam gains a
  first-class harness, per ADR-0006's reconsideration triggers.
- Dependabot PR volume proves unmanageable despite grouping/cooldown —
  switch to scheduled manual updates.
- The version-comment convention in the pinned `uses:` lines gets dropped
  (deliberately or in a careless edit) — Dependabot then stops bumping those
  pins and the workflows silently rot. Worth a MegaLinter/actionlint rule if
  it ever looks likely.
