# Contributing to rowser

Thanks for your interest in contributing to rowser! This document covers the
basics of getting set up and the conventions we follow.

## Code of Conduct

This project adheres to the [Contributor Code of Conduct](CODE_OF_CONDUCT.md).
By participating, you are expected to uphold it.

## Getting Started

### Prerequisites

- Rust stable (the workspace is pinned to a specific version in
  `rust-toolchain.toml`; rustup will pick it up automatically)
- A C compiler and standard linker toolchain for your platform

### Building

```sh
cargo build --workspace
```

### Testing

```sh
./scripts/test-local.sh        # tests + fmt + clippy (fast, host arch only)
./scripts/test-local.sh cov    # adds coverage
```

CI runs the full portability matrix (all supported targets) plus
`cargo-deny` supply-chain checks and MegaLinter for non-Rust files.

## Project Structure

The crate layout and layering rules are documented in
[`docs/reference/crates.md`](docs/reference/crates.md).

Decisions that are hard to reverse are recorded as ADRs in
[`docs/decisions/`](docs/decisions/). If your change affects one of these
areas, read or update the relevant ADR:

- Process model (ADR-0001)
- Safe/stable Rust only (ADR-0002)
- Fuzzing deferred (ADR-0003)
- License MPL-2.0 (ADR-0004)
- Concurrency model (ADR-0005)
- Browser automation (ADR-0006)
- CI/CD & repo hygiene (ADR-0007)
- Release model (ADR-0008)
- UI design tokens (ADR-0009)
- GPU rendering posture (ADR-0010)
- Verification strategy (ADR-0011)
- Lifecycle state machines (ADR-0012)
- Deductive verification with Verus (ADR-0013)
- Extensions security model (ADR-0014)

## Ground Rules

The full rule set — stable Rust only, no `unsafe`, clippy warning-free,
fixed-width wire types, truthful security claims — lives in
[`AGENTS.md`](AGENTS.md) (**Hard rules**, **Conventions**). It governs every
contribution, human or AI; reviewers enforce it the same way.

## Submitting Changes

1. Fork the repository and create a branch from `main`.
2. Make your changes. Keep commits focused; one logical change per commit.
3. Ensure `./scripts/test-local.sh` passes.
4. Open a pull request against `main`. Fill in the PR template.

PRs are labeled automatically based on which paths changed (see
`.github/labeler.yml`). Dependabot handles dependency updates in grouped
weekly PRs.

## Reporting Bugs

Open a GitHub issue using the bug report template (the other templates cover
feature requests and platform-specific problems). **Do not report security
vulnerabilities in public issues** — see [SECURITY.md](SECURITY.md) for the
private channel.

## Asking Questions

Use [GitHub Discussions](https://github.com/bliu13/rowser/discussions) for
usage questions and design discussion rather than issues; the Q&A category
uses a question/answer format so resolved questions stay findable.

## License

By contributing to rowser, you agree that your contributions will be licensed
under the [MPL-2.0](LICENSE) license, matching the upstream Servo project.
