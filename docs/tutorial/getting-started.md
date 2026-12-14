# Tutorial: your first rowser session

## Build, test, run

From the workspace root (the directory containing `Cargo.toml`):

```sh
cargo test --workspace     # zero failures, zero warnings
cargo run -p rowser
```

Expected output:

```text
rowser: opened tab 0
  [x] Separate content process       (process.model.split)
  [x] OS-level sandbox               (sandbox.os_policy)
  ...
```

The tab line is the shell→engine→shell round trip (the engine is a stub
today). The table is every declared feature — the same data the settings UI
will render.

To see what the browser is doing under the hood, run with logging on:

```sh
ROWSER_LOG=info cargo run -p rowser
```

Normal runs are silent; the log covers state transitions (topology, sandbox
posture), not page content.

## Trace one event

1. `crates/rowser/src/main.rs` — composes the shell, opens a tab, pumps.
2. `crates/shell-iced/src/lib.rs` — `open_tab` sends `Command::CreateView`;
   `pump_events` validates inbound events through the sandbox.
3. `crates/browser-engine-servo/src/lib.rs` — stub echoes events; real Servo
   replaces this file's internals only.
4. `crates/browser-protocol/src/lib.rs` — the `Command`/`Event` contract
   everything exchanges. The only place cross-process data is defined.

## Next

- [`../how-to/add-a-feature.md`](../how-to/add-a-feature.md)
- [`../explanation/architecture.md`](../explanation/architecture.md)
- [`../reference/crates.md`](../reference/crates.md)
