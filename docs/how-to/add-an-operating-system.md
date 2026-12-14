# How to add an operating system

All OS code lives in `crates/browser-platform/src/os/`; gating is in
`os.rs`, selection in the flat table in `lib.rs`.

1. Create `os/<name>.rs` implementing `Platform` (`name`,
    `sandbox_primitive`, `process_spawn_support`). Close relatives reuse an
    existing module (PureDarwin → macOS) with a truthful reported name.
2. Gate it: one `#[cfg(target_os = "...")] pub mod <name>;` line in `os.rs`.
3. Add one selector line in `lib.rs`.
4. **Never overstate**: `sandbox_primitive()` returns `None` until the
    mechanism is actually enforced. The broker fails closed.
5. Verify: `./scripts/check-targets.sh <filter>` + `cargo test --workspace`.
    If rustup does not distribute the target on stable (e.g. OpenBSD), keep
    the source support but leave it untested and labelled as such — never add
    it to the build matrix or silently claim it works (OpenBSD precedent;
    see the OpenBSD note in `AGENTS.md`).

Extending an existing family module (`os/unix.rs` constructors) is preferred
over a new file when the code shape is genuinely shared; split out only when
cfgs would nest.
