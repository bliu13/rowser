# Reference: command line

Facts about the `rowser` binary (`browser-entry`): its modes, flags, and
environment variables. Arguments are parsed by hand in
`crates/browser-entry/src/main.rs` — exact-match strings, no prefix matching
— and mode selection happens in the order below.

## Modes, in selection order

1. **Content process** — not user-facing. In Servo's split mode the engine
    re-execs this binary with `--content-process <token>` for each content
    process; the entry binaries dispatch that pair before any startup work.
    The stub build hosts no content processes and rejects a stray pair instead
    of starting a session.
2. **Headless report** — `--headless` or `ROWSER_HEADLESS=1`: print the
    opened-tab line and the declared feature table, log the security posture
    at info level (visible with `ROWSER_LOG=info`), then exit. The report
    session opens `https://example.com`; with `--webdriver-port` it stays
    alive afterwards instead — see below.
3. **One-page engine session** — `--servo-url <URL>`: see below.
4. **Windowed UI** — the default; when no display backend is available it
    fails with a hint to re-run headless.

`--webdriver-port` is parsed before mode selection, so an invalid port fails
in every mode rather than only in the ones that would use it.

## Flags

### `--headless`

Selects the text report mode (equivalent to `ROWSER_HEADLESS=1`). Exits 0
after reporting — unless `--webdriver-port` keeps it alive (see below);
exits non-zero if the startup address was refused.

### `--servo-url <URL>`

Loads one page with the real engine and exits. Requires the `servo` feature —
a stub build prints a feature hint and exits 2. The URL must be absolute
http/https (the fail-closed typed-URL rule); anything else is refused before
a session starts. The session drives the engine directly over the protocol
seam (no broker shell), waits for a terminal load state or a hard
wall-clock deadline — after a completed load, a short bounded window lets
the page's paint land before the session ends, so a requested screenshot
shows the loaded page rather than the pre-load blank — then prints; with
`--webdriver-port` it stays alive afterwards instead — see below.

```text
rowser: servo-url session
  requested: <url>
  final url: <url>
  title: <title>
  load: <state>
```

The exit code is 0 only when the load completed (and a requested screenshot
was written). The flag is ignored — with a warning — in headless mode.

### `--screenshot-out <PATH>`

Writes the session's last rendered frame to `PATH` as a binary PPM image.
Requires the `servo` feature (stub build: hint + exit 2) and only applies
alongside `--servo-url`; without it, a warning says the flag is ignored. The
write is attempted even when the load failed — a partially rendered frame is
still diagnostic output; a write failure fails the run, and a session that
never published a frame only warns.

### `--webdriver-port <PORT>`

Hosts Servo's own WebDriver server for the session (ADR-0006). Requires the
`servo` feature (stub build: hint + exit 2). A missing value or a non-port
argument fails loudly in every mode. While the server runs, the declared
automation feature is on, so reports never understate a session.

The windowed UI lives and dies with its session; the two short-lived modes
also persist for a driver. After the headless report prints or the
`--servo-url` page settles, the session stays alive instead of exiting: a
driver can attach, navigate, and inspect while the process runs. It ends when
the driver sends Servo's session shutdown (`DELETE /session/<id>/servo/shutdown`)
or the process receives a termination signal; without either it would run
indefinitely. The engine must have a page open before `NewSession` arrives,
which these modes always guarantee — but upstream, session creation still
attaches to an existing browsing context and cannot create one itself
(EG-09 in [engine-gaps.md](engine-gaps.md)).

## Environment variables

- `ROWSER_LOG` — log filter; falls back to `RUST_LOG`, then to warnings and
  errors only. Logging never carries page content.
- `ROWSER_HEADLESS` — set to `1` to select the headless report mode
  (equivalent to `--headless`).
- `ROWSER_CONTENT_SANDBOX` — set to `1` to force content-process
  confinement where the platform declines it (x86-64 Linux, gaol); see
  ADR-0001.

The console shell (`shell-cli`) is a separate binary with its own REPL
command set; run it and type `help`.
