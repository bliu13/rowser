# Reference: crates

Dependencies flow inward (verified against each crate's `Cargo.toml`):

```mermaid
graph TD
    entry["browser-entry (bin) — installs the logging backend (env_logger)"]
    shell["shell-iced"]
    core["browser-core"]
    sandbox["browser-sandbox"]
    engine["browser-engine-servo"]
    protocol["browser-protocol (leaf)"]
    config["browser-config (leaf)"]
    platform["browser-platform (leaf)"]
    log["log (facade)"]
    envlogger["env_logger (backend installed here only)"]

    entry --> shell
    entry --> core
    entry --> sandbox
    entry --> engine
    entry --> protocol
    entry --> config
    entry --> envlogger

    shell --> core
    shell --> sandbox
    shell --> engine
    shell --> protocol
    shell --> config
    shell --> log

    core --> protocol
    core --> config
    core --> log

    sandbox --> protocol
    sandbox --> config
    sandbox --> platform
    sandbox --> log

    engine --> protocol
    engine --> config
    engine --> log
```

The shell and the binary each depend on several crates directly — that is
composition, not a layering violation: policy still lives in the inner
crates, and nothing points outward.

| Crate                  | Role                                                                                                                         | May depend on                                                       | Must never                                       |
|:-----------------------|:-----------------------------------------------------------------------------------------------------------------------------|:--------------------------------------------------------------------|:-------------------------------------------------|
| `browser-protocol`     | Typed IPC contract; all cross-boundary data                                                                                  | (serde)                                                             | allocate state, enforce policy, import UI/engine |
| `browser-config`       | Declared feature table + resolved config + machine-key constants (`keys`) + theme preference + display name (`BROWSER_NAME`) | (nothing internal)                                                  | enforce anything                                 |
| `browser-platform`     | OS/ISA facts behind `Platform` + `SandboxPrimitive`; `os/` + `arch/` modules                                                 | (nothing internal)                                                  | claim unenforced capabilities; `unsafe`          |
| `browser-core`         | Tabs, permission broker, session config                                                                                      | protocol, config, log                                               | depend on UI or engine internals                 |
| `browser-sandbox`      | Hostile-input validation; sandbox + deployment status                                                                        | protocol, config, platform, log                                     | relax unknown-view rejection via config          |
| `browser-engine-servo` | Servo adapter (stub; all FFI/GC lives here)                                                                                  | protocol, config, log                                               | depend on sandbox (shell validates inbound)      |
| `shell-iced`           | Presentation, input forwarding; validates inbound events; design tokens in `theme.rs`                                        | core, sandbox, engine, protocol, config, log, iced                  | hold secrets or policy                           |
| `browser-entry` (bin)  | Thin entry point + startup report; installs the logging backend                                                              | shell-iced + every crate above, composed directly; log + env_logger | contain logic worth auditing                     |

**Invariants:** fixed-width wire types only (no `usize`);
`LoadState::Progress(f32)` ⇒ `PartialEq`, never `Eq` — pinned by
`browser-protocol/tests/wire_format.rs`.
