# Security policy

## Reporting a vulnerability

**Do not open a public issue.** Use GitHub's private vulnerability
reporting: [Report a vulnerability](https://github.com/bliu13/rowser/security/advisories/new).
Include:

- Description and impact.
- Reproduction steps or a proof of concept.
- Affected version/commit.

We aim to acknowledge within a few days and will coordinate disclosure
timing with the reporter.

## Scope

In scope: the crates under `crates/`, the IPC contract
(`browser-protocol`), sandbox validation (`browser-sandbox`), and the
build/supply-chain configuration.

Out of scope: Servo itself (consumed from the crates.io release — report
upstream to the Servo project), and issues in deployment environments rowser
merely detects (Flatpak, Snap, containers — report to those projects).

## Supported versions

This project is pre-1.0 and moves fast; only the current `main` branch is
supported. There are no backported fixes.
