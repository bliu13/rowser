# Tutorial: your first rowser session

## Build, test, run

From the workspace root (the directory containing `Cargo.toml`):

```sh
cargo test --workspace     # zero failures, zero warnings
cargo run -p browser-entry -- --headless
```

Expected output:

```text
rowser: opened tab 0
  [ ] Experimental web platform features (experimental.web_platform planned)
  [ ] HTTP/3                       (network.http3 planned)
  [ ] Zero-copy frame handoff      (render.zero_copy planned)
  [x] Brokered permissions         (permissions.brokered)
  ...
```

The tab line is the shell→engine→shell round trip (the default build runs
the stub engine). The table is every declared feature — the same data the
settings UI renders.

A checked box means the switch is **enforced**: some code path reads that key
and acting on it. An unchecked box labelled `planned` means the feature is
declared, but nothing reads it yet — flipping it changes no behaviour
(overrides are session-only). Read that column as a promise, not a claim:
enforcement is also gated by platform
and build — the split-process and OS-sandbox rows are enforced where
Servo's machinery and the mirrored availability matrix allow, and reports
keep availability and enforcement distinct
([architecture.md §Known gaps](../explanation/architecture.md#known-gaps),
[ADR-0001](../decisions/0001-process-model.md)). The declaration itself is
the source of truth for which rows are `planned` (`Feature::status` in
`crates/browser-config/src/lib.rs`); a test fails if the two drift.

To see what the browser is doing under the hood, run with logging on:

```sh
ROWSER_LOG=info cargo run -p browser-entry
```

Normal runs are silent; the log covers state transitions (topology, sandbox
posture), not page content.

## Trace one event

1. `crates/browser-entry/src/main.rs` — composes the shell, opens a tab, pumps.
2. `crates/shell-iced/src/lib.rs` — `open_tab` sends `Command::CreateView`;
    `pump_events` validates inbound events through the sandbox.
3. `crates/browser-engine-servo/src/lib.rs` — stub echoes events; the real
    engine is `src/servo_adapter.rs` (plus `src/webdriver.rs`), swapped in
    behind the `servo` feature while lib.rs keeps the seam and the stub.
4. `crates/browser-protocol/src/lib.rs` — the `Command`/`Event` contract
    everything exchanges; every typed value crossing the seam is defined
    here. Rendered pixels are the one exception: they ride the
    `browser-frames` side channel, keyed by each `FrameReady`'s name.

The UI itself lives in `crates/shell-iced/src/ui.rs` (tab strip, toolbar,
permission prompt, viewport) and its visual constants in
`crates/shell-iced/src/theme.rs` (design tokens; see
[ADR-0009](../decisions/0009-ui-design-tokens.md)).

## Next

- [`../how-to/add-a-feature.md`](../how-to/add-a-feature.md)
- [`../explanation/architecture.md`](../explanation/architecture.md)
- [`../reference/crates.md`](../reference/crates.md)
