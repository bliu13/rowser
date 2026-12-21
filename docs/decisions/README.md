# Architecture Decision Records

Decisions that are hard to reverse or non-obvious get a record here, in the
Michael Nygard format: **Context** (the forces), **Decision** (what we
chose), **Consequences** (what it costs and buys), and, where useful,
**Reconsideration triggers** (what would make us revisit).

Numbered sequentially; statuses are `proposed`, `accepted`, or
`superseded by ADR-nnnn` — a status may carry a parenthetical qualifier
(`accepted (deferred)`, `accepted (phased)`) that the record repeats in its
own header.

| #                                  | Title                                                                            | Status              |
|:-----------------------------------|:---------------------------------------------------------------------------------|:--------------------|
| [0001](0001-process-model.md)      | Process model: single process now, split broker at the same boundary             | accepted            |
| [0002](0002-safe-stable-rust.md)   | Safe, stable Rust only — no nightly, no unsafe                                   | accepted            |
| [0003](0003-fuzzing-deferred.md)   | Fuzzing deferred until an engine-level harness exists                            | accepted (deferred) |
| [0004](0004-license-mpl-2.0.md)    | License: MPL-2.0, matching Servo                                                 | accepted            |
| [0005](0005-concurrency-model.md)  | Concurrency model: OS threads + typed channels; no async runtime                 | accepted            |
| [0006](0006-browser-automation.md) | Browser automation & LLM control: typed protocol seam, capability-gated          | accepted            |
| [0007](0007-cicd-repo-hygiene.md)  | CI/CD & repository hygiene: MegaLinter on PRs, labeler, Dependabot               | accepted            |
| [0008](0008-release-model.md)      | Release model: tag-triggered, single-source version, GitHub Releases only        | accepted            |
| [0009](0009-ui-design-tokens.md)   | UI design language: internal design tokens, Fluent-inspired reference            | accepted            |
| [0010](0010-gpu-posture.md)        | GPU rendering posture: CPU path until measurement says otherwise                 | accepted            |
| [0011](0011-verification.md)       | Verification strategy: property tests first, bounded proofs second               | accepted (phased)   |
| [0012](0012-state-machines.md)     | Lifecycle state machines for the control plane                                   | accepted            |
| [0013](0013-deductive-proofs.md)   | Deductive verification with Verus; Anneal on watchlist                           | accepted            |
| [0014](0014-extensions.md)         | Extensions: hardened core, MV2 as a compatibility layer                          | accepted (phased)   |
| [0015](0015-profile-storage.md)    | Profile storage: platform directories, portable mode, safe deletion              | proposed            |
| [0016](0016-popup-policy.md)       | Popup policy: content-requested browsing contexts are a shell-decided capability | accepted (phased)   |
