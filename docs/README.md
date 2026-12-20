# rowser documentation

Organized by the [Diátaxis](https://diataxis.fr/) framework: every document
has exactly one purpose, and readers never have to guess which kind of
document they are holding.

| Purpose          | Question it answers         | Documents                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
|:-----------------|:----------------------------|:-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **Tutorial**     | "Let me learn by doing."    | [`tutorial/getting-started.md`](tutorial/getting-started.md)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| **How-to guide** | "I have a specific goal."   | [`how-to/add-a-feature.md`](how-to/add-a-feature.md), [`how-to/add-a-permission.md`](how-to/add-a-permission.md), [`how-to/add-an-operating-system.md`](how-to/add-an-operating-system.md), [`how-to/debug-a-white-page.md`](how-to/debug-a-white-page.md), [`how-to/run-formal-proofs.md`](how-to/run-formal-proofs.md)                                                                                                                                                                                                                                               |
| **Reference**    | "What are the exact facts?" | [`reference/cli.md`](reference/cli.md) — flags and environment variables; [`reference/crates.md`](reference/crates.md) — crate boundaries, dependency rules, invariants; [`reference/engine-gaps.md`](reference/engine-gaps.md) — known Servo limitations and upstream status                                                                                                                                                                                                                                                                                          |
| **Explanation**  | "Why is it this way?"       | [`explanation/architecture.md`](explanation/architecture.md) (C4), [`explanation/shell-engine-integration.md`](explanation/shell-engine-integration.md) (runtime flow), [`explanation/input-handling.md`](explanation/input-handling.md) (gesture → engine), [`explanation/formal-verification.md`](explanation/formal-verification.md) (tiered stack), [`explanation/safety-model.md`](explanation/safety-model.md), [`explanation/threat-model.md`](explanation/threat-model.md), [`explanation/deployment-environments.md`](explanation/deployment-environments.md) |
| **Decisions**    | "Why was this choice made?" | [`decisions/`](decisions/) — ADRs for hard-to-reverse choices; index inside                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |

Architecture diagrams use the [C4 model](https://c4model.com/) rendered with
[Mermaid](https://mermaid.js.org/) (GitHub and most editors render it
natively):

| C4 level                 | Shows                                      | Where                                                        |
|:-------------------------|:-------------------------------------------|:-------------------------------------------------------------|
| Level 1 — System Context | rowser and the people/systems around it    | [`explanation/architecture.md`](explanation/architecture.md) |
| Level 2 — Container      | processes, crates, and their communication | [`explanation/architecture.md`](explanation/architecture.md) |
| Level 3 — Component      | inside `browser-platform`, the trust flow  | [`explanation/architecture.md`](explanation/architecture.md) |

Plain Mermaid flowcharts and sequence diagrams — white-page triage, the
permission flow, input handling, the runtime message flow, verification
tiers — live in the documents that own them rather than in the C4 set.

Decisions that are hard to reverse or non-obvious get an **ADR** under
[`decisions/`](decisions/) — its index covers the format and the full list.
The UI design language (internal design tokens, Fluent-inspired reference)
is [ADR-0009](decisions/0009-ui-design-tokens.md); the tokens themselves
live in `crates/shell-iced/src/theme.rs`.

Ground rules:

- **Explanatory prose never replaces code; code comments never replace
  docs.** Each lives where a reader would look for it.
- The engineering standards (safe Rust, portability, testing, diagram
  hygiene) live in [`AGENTS.md`](../AGENTS.md) (hard rules and
  conventions) and the ADRs; that is the contract; this directory
  explains and teaches against it.
