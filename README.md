# rowser

A security-conscious, modular browser built on [Servo](https://servo.org).

## Overview

rowser is designed with defense-in-depth: Rust memory safety, kernel-enforced
containment (seccomp-bpf, Landlock, Seatbelt, AppContainer), and strict IPC
boundaries. The architecture separates UI shell, browser state, engine
embedding, and OS sandboxing into distinct crates.

**Current status:** pre-1.0, early development. The Servo adapter is a stub;
the sandbox layer reports containment status per platform. Start at
[`docs/README.md`](docs/README.md) for the documentation index.

## Building

```sh
cargo build --workspace
```

The workspace is pinned to a specific Rust version via `rust-toolchain.toml`.
Rustup will select it automatically.

## Testing

```sh
./scripts/test-local.sh        # tests + fmt + clippy (fast, host arch only)
./scripts/test-local.sh cov    # adds coverage
```

CI runs the full portability matrix (all supported targets), supply-chain
checks (`cargo-deny`), and repo-wide linting (MegaLinter).

## Crate Structure

| Crate                  | Role                                                                   |
|------------------------|------------------------------------------------------------------------|
| `browser-protocol`     | Typed IPC contract. Everything crossing a process boundary lives here. |
| `browser-config`       | Declared feature table: keys, defaults, risk tiers, UI rows.           |
| `browser-platform`     | OS-specific capabilities behind one trait; per-OS modules.             |
| `browser-core`         | UI-agnostic state and policy. The permission broker.                   |
| `browser-sandbox`      | Containment status and hostile-input validation.                       |
| `browser-engine-servo` | Servo adapter (currently a stub; see below).                           |
| `shell-iced`           | Presentation and input forwarding. Holds no secrets or policy.         |
| `shell-cli`            | Headless console shell (REPL) over the same broker seam.               |
| `browser-entry`        | Thin binary entry point; composing the crates above.                   |

Detailed crate boundaries and dependency rules are documented in
[`docs/reference/crates.md`](docs/reference/crates.md).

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
