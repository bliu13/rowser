# Architecture Decision Records

Decisions that are hard to reverse or non-obvious get a record here, in the
Michael Nygard format: **Context** (the forces), **Decision** (what we
chose), **Consequences** (what it costs and buys), and, where useful,
**Reconsideration triggers** (what would make us revisit).

Numbered sequentially; statuses are `proposed`, `accepted`, or
`superseded by ADR-nnnn`.

| #                                  | Title                                                                     | Status              |
|:-----------------------------------|:--------------------------------------------------------------------------|:--------------------|
| [0001](0001-process-model.md)      | Process model: single process now, split broker at the same boundary      | accepted            |
| [0002](0002-safe-stable-rust.md)   | Safe, stable Rust only — no nightly, no unsafe                            | accepted            |
| [0003](0003-fuzzing-deferred.md)   | Fuzzing deferred until an engine-level harness exists                     | accepted (deferred) |
| [0004](0004-license-mpl-2.0.md)    | License: MPL-2.0, matching Servo                                          | accepted            |
| [0005](0005-concurrency-model.md)  | Concurrency: OS threads + typed channels; no async runtime                | accepted            |
| [0006](0006-browser-automation.md) | Browser automation & LLM control: typed protocol seam, capability-gated   | accepted            |
| [0007](0007-cicd-repo-hygiene.md)  | CI/CD & repo hygiene: MegaLinter on PRs, labeler, Dependabot, E2E tooling | accepted            |
| [0008](0008-release-model.md)      | Release model: tag-triggered, GitHub Releases only, MSRV 1.88             | accepted            |
| [0009](0009-ui-design-tokens.md)   | UI design language: internal design tokens, Fluent-inspired reference     | accepted            |
| [0010](0010-gpu-posture.md)        | GPU rendering posture: CPU path until measurement says otherwise          | accepted            |
