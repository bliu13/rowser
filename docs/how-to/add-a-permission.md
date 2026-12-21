# How to add a permission

Goal: teach rowser a new capability that content can request and the user
decides — a new variant of `browser_protocol::Permission`, alongside
`Geolocation`, `Camera`, `Microphone`, and `Notifications`.
The broker is variant-agnostic: it records requests, pending decisions, and
grants for any `Permission` value, so adding a permission is contract +
surface work, not policy surgery.

The list stays small on purpose: a capability joins it only when the engine
seam can enforce it. `ClipboardRead` was dropped for exactly that reason —
Servo's permission feature list has no clipboard entry and the engine builds
without Servo's clipboard support, so a grant could never reach an OS
clipboard there; a permission that cannot do its job is worse than none.

The runtime flow the steps below wire up — content can only ever ask; the
broker records, the user decides, and the outcome travels back over the same
seam:

```mermaid
sequenceDiagram
    participant content as Content (untrusted)
    participant broker as browser-core broker
    participant user as User (shell prompt)
    participant engine as Engine seam

    content->>broker: PermissionRequested event (validated like any inbound event)
    alt permissions.brokered on (default)
        broker->>user: recorded pending — the prompt renders from the pending list
        user->>broker: allow / deny decision
        broker->>engine: GrantPermission / RevokePermission so content observes the outcome
    else brokered off (declared downgrade)
        broker->>broker: the request records its grant directly, with a downgrade warning
        broker->>engine: GrantPermission
    end
```

The engine seam is live end to end (step 3 below): Servo forwards each
content request to the adapter, which holds it until the decision arrives —
`GrantPermission`/`RevokePermission` answer every held request for that
(view, permission) pair, and a view closing before the decision drops its
requests (Servo answers a dropped request with its default: deny).

1. **Declare the variant** in `crates/browser-protocol/src/lib.rs`
    (`enum Permission`). Keep the derive list as it is — wire types are
    fixed-width and equatable — and add the new variant to the enumeration in
    `crates/browser-protocol/tests/wire_format.rs`, which pins every variant's
    round trip, in the same commit.
2. **Leave the broker alone** unless the new capability needs rules beyond
    "the user decides". `browser-core`'s `request_permission`,
    `resolve_permission`, and `grant_permission` already handle any variant:
    they dedupe repeats, reject unknown tabs, and honour the
    `permissions.brokered` toggle identically. Special rules (scope limits,
    persistence, per-origin state) are a policy decision — bring an
    ADR-level discussion first.
3. **Widen the engine seam's mapping.** `map_permission_feature` in
    `crates/browser-engine-servo/src/servo_adapter.rs` is the single place a
    Servo permission feature becomes a protocol `Permission`; features the
    protocol does not model are refused fail-closed at the seam. Add the new
    variant there, and extend the mapping test in
    `crates/browser-engine-servo/src/tests/servo_adapter.rs` in the same
    commit. The rest of the seam — holding requests, capping and deduplicating
    repeats, answering decisions, dropping them when a view closes — is
    variant-agnostic and needs no change.
4. **Name it in both shells.** Both matches are exhaustive, so the compiler
    finds every site:
    - `shell-iced`: the prompt label — `permission_label` in
      `crates/shell-iced/src/ui.rs`. The prompt itself renders automatically
      from the broker's pending list; nothing else in the UI changes.
    - `shell-cli`: the REPL name pair `parse_permission` /
      `permission_name` in `crates/shell-cli/src/repl.rs`; the round-trip
      test pins the pairing against drift, and the `allow <id> <permission>`
      / `deny <id> <permission>` commands accept the new name.
5. **No sandbox change.** Inbound validation matches on event kind
    (`Event::PermissionRequested { id, .. }`), not on the variant: unknown-view
    rejection and payload ceilings apply unchanged.
6. **Test both toggle paths** (the AGENTS.md convention): brokered on — a
    request lands pending, `allow` grants it through the broker, `deny` clears
    the request without granting; brokering off — the request grants itself
    (with the documented downgrade warning), and a decision on a stale prompt
    reports stale instead of touching state that is no longer pending. The
    `browser-core` brokered-permissions tests are the model.
7. **Verify**: `cargo test --workspace` plus `cargo clippy --workspace
    --all-targets`.

The security posture is unchanged by construction (threat model): content can
only ever *request*; only the broker records grants, and only for tabs it
issued. A new permission widens what content may ask for — never what it can
take.
