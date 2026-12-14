# How to add a feature toggle

1. **Declare once** in `crates/browser-config/src/lib.rs` (`FEATURES`):
    key, label, description, `tier`, `default`. Pick the tier honestly:
    `Safe` = cosmetic, `Caution` = may break sites, `Security` = weakens a
    boundary (must default off). The key is a public API; also add it to the
    `keys` module in the same file so enforcement code references a constant
    instead of re-spelling the string.
2. **Enforce via** `state.config().is_enabled(keys::KEY)` — never read
    `FEATURES` directly in enforcement code.
3. **Test both paths**: default behavior, plus flipped via
    `config_mut().set(key, false)`. The `browser-core` brokered-permissions
    tests are the model.
4. **Verify**: `cargo test --workspace` (the startup-report tests catch an
    inconsistent declaration) and `cargo clippy --workspace --all-targets`.
