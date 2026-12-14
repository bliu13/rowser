# rowser documentation

Organized by the [Diátaxis](https://diataxis.fr/) framework: every document
has exactly one purpose, and readers never have to guess which kind of
document they are holding.

| Purpose          | Question it answers         | Documents                                                                                                                                                                                                                                                                         |
|:-----------------|:----------------------------|:----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **Tutorial**     | "Let me learn by doing."    | [`tutorial/getting-started.md`](tutorial/getting-started.md)                                                                                                                                                                                                                      |
| **How-to guide** | "I have a specific goal."   | [`how-to/add-a-feature.md`](how-to/add-a-feature.md), [`how-to/add-an-operating-system.md`](how-to/add-an-operating-system.md)                                                                                                                                                    |
| **Reference**    | "What are the exact facts?" | [`reference/crates.md`](reference/crates.md) — crate boundaries, dependency rules, invariants                                                                                                                                                                                     |
| **Explanation**  | "Why is it this way?"       | [`explanation/architecture.md`](explanation/architecture.md) (C4), [`explanation/safety-model.md`](explanation/safety-model.md), [`explanation/threat-model.md`](explanation/threat-model.md), [`explanation/deployment-environments.md`](explanation/deployment-environments.md) |
| **Decisions**    | "Why was this choice made?" | [`decisions/`](decisions/) — ADRs (process model, safe Rust, fuzzing, license, concurrency, automation, CI/CD, releases, UI design tokens)                                                                                                                                        |

Architecture diagrams use the [C4 model](https://c4model.com/) rendered with
[Mermaid](https://mermaid.js.org/) (GitHub and most editors render it
natively):

| C4 level                 | Shows                                      | Where                                                        |
|:-------------------------|:-------------------------------------------|:-------------------------------------------------------------|
| Level 1 — System Context | rowser and the people/systems around it    | [`explanation/architecture.md`](explanation/architecture.md) |
| Level 2 — Container      | processes, crates, and their communication | [`explanation/architecture.md`](explanation/architecture.md) |
| Level 3 — Component      | inside `browser-platform`, the trust flow  | [`explanation/architecture.md`](explanation/architecture.md) |

Decisions that are hard to reverse or non-obvious get an **ADR** (Architecture
Decision Record) under [`decisions/`](decisions/), following the
Michael Nygard format (Context / Decision / Consequences). The UI design
language (internal design tokens, Fluent-inspired reference) is
[ADR-0009](decisions/0009-ui-design-tokens.md); the tokens themselves live
in `crates/shell-iced/src/theme.rs`.

Ground rules:

- **Diagrams are Mermaid only — never ASCII/box-drawing art.** Mermaid
  renders natively on GitHub and in editors; hand-drawn ASCII diagrams
  drift, break in diffs, and cannot be updated mechanically.
- **Explanatory prose never replaces code; code comments never replace
  docs.** Each lives where a reader would look for it.
- Diagrams are kept in the same commit as the code they describe, so they
  cannot silently drift.
- The engineering standards (safe Rust, portability, testing) live in
  [`AGENTS.md`](../AGENTS.md) (hard rules and conventions) and the ADRs;
  that is the contract; this directory explains and teaches against it.
