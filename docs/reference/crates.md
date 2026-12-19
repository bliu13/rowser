# Reference: crates

Dependencies flow inward (verified against each crate's `Cargo.toml`):

```mermaid
graph TD
    entry["browser-entry (bin) — installs the logging backend (env_logger)"]
    cli["shell-cli (bin) — console REPL; no logging backend"]
    shell["shell-iced"]
    core["browser-core"]
    sandbox["browser-sandbox"]
    engine["browser-engine-servo"]
    frames["browser-frames (leaf)"]
    protocol["browser-protocol (leaf)"]
    config["browser-config (leaf)"]
    platform["browser-platform (leaf)"]
    log["log (facade)"]
    envlogger["env_logger (backend installed here only)"]

    entry --> shell
    entry --> core
    entry --> sandbox
    entry --> engine
    entry --> frames
    entry --> protocol
    entry --> config
    entry --> log
    entry --> envlogger

    shell --> core
    shell --> sandbox
    shell --> engine
    shell --> frames
    shell --> protocol
    shell --> config
    shell --> log

    cli --> core
    cli --> sandbox
    cli --> engine
    cli --> protocol
    cli --> config
    cli --> log

    core --> protocol
    core --> config
    core --> log

    sandbox --> protocol
    sandbox --> config
    sandbox --> platform
    sandbox --> log

    engine --> protocol
    engine --> config
    engine --> frames
    engine --> log
```

The shells and the binaries each depend on several crates directly — that is
composition, not a layering violation: policy still lives in the inner
crates, and nothing points outward.

| Crate                  | Role                                                                                                                         | May depend on                                                          | Must never                                       |
|:-----------------------|:-----------------------------------------------------------------------------------------------------------------------------|:-----------------------------------------------------------------------|:-------------------------------------------------|
| `browser-protocol`     | Typed IPC contract; all cross-boundary data                                                                                  | serde, crossbeam (the reply channel a request carries)                 | allocate state, enforce policy, import UI/engine |
| `browser-config`       | Declared feature table + resolved config + machine-key constants (`keys`) + theme preference + display name (`BROWSER_NAME`) | (nothing internal)                                                     | enforce anything                                 |
| `browser-platform`     | OS/ISA facts behind `Platform` + `SandboxPrimitive`; `os/` + `arch/` modules; mirrors Servo's engine containment matrix      | (nothing internal)                                                     | claim unenforced capabilities; `unsafe`          |
| `browser-frames`       | Process-wide render-frame store: engine publishes RGBA pixels, shell and entry read them back by name                        | (nothing internal; `log` facade + `bytes` — refcounted pixel buffers)  | hold policy; carry pixels over the event channel |
| `browser-core`         | Tabs, permission broker, session config                                                                                      | protocol, config, log                                                  | depend on UI or engine internals                 |
| `browser-sandbox`      | Hostile-input validation (incl. `validate_navigable_url`: http/https only); sandbox + deployment status                      | protocol, config, platform, log, url (+ crossbeam in tests only)       | relax unknown-view rejection via config          |
| `browser-engine-servo` | Servo adapter: stub (default) + real engine behind `servo`; all FFI lives here                                               | protocol, config, frames, log, crossbeam (+ Servo deps behind `servo`) | depend on sandbox (shell validates inbound)      |
| `shell-iced`           | Presentation, input forwarding; validates inbound events; design tokens in `theme.rs`                                        | core, sandbox, engine, frames, protocol, config, log, crossbeam, iced  | hold secrets or policy                           |
| `shell-cli` (bin)      | Console REPL shell over the broker seam; validates inbound events; no frames, no driver hosting                              | core, sandbox, engine, protocol, config, log, crossbeam                | hold secrets or policy                           |
| `browser-entry` (bin)  | Thin entry point + startup report; installs the logging backend                                                              | shell-iced + every crate above directly; log, env_logger, crossbeam    | contain logic worth auditing                     |

**Invariants:** fixed-width wire types only (no `usize`);
`LoadState::Progress(f32)` ⇒ `PartialEq`, never `Eq` — pinned by
`browser-protocol/tests/wire_format.rs`.
