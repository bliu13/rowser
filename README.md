# rowser

A security-conscious, modular browser built on [Servo](https://servo.org).

## Overview

rowser is designed with defense-in-depth: Rust memory safety, strict IPC
boundaries, and kernel-enforced containment where the platform supports it
(seccomp-bpf + namespaces on x86-64 Linux, Seatbelt on x86-64 macOS; other
mechanisms are declared but not driven). See the
[safety model](docs/explanation/safety-model.md) for the full matrix. The
architecture separates UI shell, browser state, engine embedding, and OS
sandboxing into distinct crates.

The default build runs the stub engine; the real Servo engine sits behind
the `servo` feature, and the sandbox layer reports containment status per
platform. Start at [`docs/README.md`](docs/README.md) for the documentation
index.

## Building and testing

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for prerequisites, build and test
commands, and what CI runs.

## Crate structure

Ten crates: the typed IPC contract, browser state and policy, platform
facts, hostile-input validation, the frame store, the Servo engine adapter,
two shells, and the entry binary. Roles, boundaries, and dependency rules
are documented in [`docs/reference/crates.md`](docs/reference/crates.md).

## Documentation

Start at [`docs/README.md`](docs/README.md) — the index of everything below.

- **Architecture:** [`docs/explanation/architecture.md`](docs/explanation/architecture.md)
- **Tutorial:** [`docs/tutorial/getting-started.md`](docs/tutorial/getting-started.md)
- **Reference:** [`docs/reference/crates.md`](docs/reference/crates.md)
- **Decisions:** [`docs/decisions/`](docs/decisions/) — ADRs for hard-to-reverse choices
- **Agent guidance:** [`AGENTS.md`](AGENTS.md) — hard rules, layout, and
  validation commands

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for setup instructions, ground rules,
and the submission process. This project adheres to the
[Contributor Code of Conduct](CODE_OF_CONDUCT.md).

## Getting help

- **Bugs and feature requests:** open an issue; the templates in
  [`.github/ISSUE_TEMPLATE/`](.github/ISSUE_TEMPLATE/) guide you to the right
  form.
- **Questions and design discussion:** use
  [Discussions](https://github.com/bliu13/rowser/discussions) — Q&A for usage,
  Ideas for proposals, Show and tell for experiments.
- **Security vulnerabilities:** never in public issues; see
  [`SECURITY.md`](SECURITY.md).

## License

Mozilla Public License 2.0 ([LICENSE](LICENSE)), matching the upstream Servo
project.
