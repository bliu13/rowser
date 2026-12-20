# Copilot instructions

<!-- Copilot reads this file automatically. The full agent guidance lives in
  AGENTS.md at the workspace root; this pointer keeps the two from drifting. -->

See [`AGENTS.md`](../AGENTS.md) for the full guidance: hard rules (stable
Rust only, no `unsafe`, clippy warning-free, fixed-width wire types),
layout, conventions, validation commands, and known pitfalls.

Key reminders:

- Servo comes from crates.io; never build it from source.
- Validate locally with `./scripts/test-local.sh`; portability is CI's job
  (per-target library builds in `.github/workflows/ci.yml` plus
  `cargo-deny`). `cargo test --workspace` and clippy run on the host arch
  only.
- License is MPL-2.0, matching Servo (see ADR-0004).
- Do not commit or create branches unless explicitly asked.
