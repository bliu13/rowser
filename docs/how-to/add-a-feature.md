# How to add a feature toggle

1. **Declare once** in `crates/browser-config/src/lib.rs` (`FEATURES`):
    key, label, description, `tier`, `default`, `status`. Pick the tier
    honestly: `Safe` = cosmetic, `Caution` = may break sites, `Security` =
    touches a security boundary — capability-granting features must default
    off; boundary-protecting ones (split process model, sandbox policy,
    brokering) default on, and disabling them is a visible downgrade. The
    key is a public API; also add it to the `keys` module in the same file
    so enforcement code references a constant instead of re-spelling the
    string.
2. **Set `status` honestly.** `Enforced` only once step 3's code exists; a
    feature you have declared but not wired is `Planned`, and the settings
    UI, the startup report, and the docs then say so. The
    `planned_features_match_the_key_table` test pins the planned set, so
    update it in the same commit when enforcement lands or when you add a
    no-op.
3. **Enforce via** `state.config().is_enabled(keys::KEY)` — never read
    `FEATURES` directly in enforcement code. Then flip `status` to `Enforced`.
4. **Test both paths**: default behavior, plus flipped via
    `config_mut().set(key, false)`. The `browser-core` brokered-permissions
    tests are the model.
5. **Verify**: `cargo test --workspace` (the startup-report and status tests
    catch an inconsistent declaration) and `cargo clippy --workspace
    --all-targets`.
