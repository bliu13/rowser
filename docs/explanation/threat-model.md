# Explanation: threat model

What rowser defends against, and what it deliberately does not. A threat
model is a contract: decisions outside its scope are out of scope, and
saying so is what keeps security work honest.

## Assets (what we protect)

1. **User data** — browsing history, cookies, credentials, form contents.
2. **User identity and actions** — permissions (camera, geolocation, ...)
    are granted per tab by the user, never by content.
3. **System integrity** — the host OS and its processes must not be
    reachable from rendered web content.
4. **Availability of the browser UI** — a crashed tab must not take the
    whole session down.

## Adversaries (who we defend against)

| Adversary                                      | Capability                                             | Our response                                                                                                                                                                                                   |
|:-----------------------------------------------|:-------------------------------------------------------|:---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **Remote web content** (malicious page/script) | Runs arbitrary JS/Wasm in the engine                   | Engine (Servo) memory safety + hostile-input validation on every inbound event + process isolation (split mode) + kernel sandboxing where supported (gated on toggle, availability, and chain health)          |
| **Compromised content process**                | Full control of engine code                            | Broker treats all content as hostile: unknown-view rejection, oversized payloads, permission grants only via broker, the kernel sandbox (where available) confines the blast radius                            |
| **Compromised broker/shell**                   | UI code execution                                      | Out of scope for containment (we defend _from_ it structurally: policy lives in small audited crates, shell holds no secrets)                                                                                  |
| **Network attacker**                           | MITM, spoofed servers                                  | Standard TLS/cert validation (engine's job); HTTP/3 is a feature toggle, not a security boundary                                                                                                               |
| **Local attacker / other apps**                | Same-user processes                                    | Deployment environment matters: Flatpak/Snap/container confinement is the distro's layer, detected and exposed for reporting, not provided by us                                                               |
| **Supply chain**                               | Malicious dependency                                   | cargo-deny (advisories, licenses, bans, sources); minimal popular deps; `Cargo.lock` committed                                                                                                                 |
| **Codec / GPU driver bugs**                    | Malicious media bitstream reaching a decoder or driver | Design intent (media opt-in and unverified): decode runs in the content process, never the broker, confined by the same kernel sandbox where supported ([media delegation](architecture.md#media-delegation))  |

## Explicitly out of scope

- **Malicious extensions/add-ons** — rowser has no extension system yet;
  when one lands, it gets its own threat model and isolation story first.
- **Physical access attacks** — disk encryption and lock screens are the
  OS's job.
- **Side channels** (Spectre-class) — mitigated by the engine and OS, not
  re-implemented here.
- **Trusting the engine's memory safety** — that is Servo's contract; our
  boundary assumes it can be compromised and validates everything crossing
  it anyway (defense in depth, not trust).

## Design consequences (why the code looks like this)

- **Fail closed everywhere**: unknown tab → reject; no sandbox → report
  "uncontained", never pretend.
- **The wire is hostile by default**: `browser-sandbox` validates every
  event before `browser-core` applies it; its limits are fixed-width
  integers (`u64` sizes, `u32` strides), never pointer-width `usize`.
- **Permissions are brokered**: content requests, user decides, broker
  records; disabling brokering is a visible downgrade, not a silent one.
- **One contract crate**: if any component is compromised, the damage is
  bounded by what the typed protocol allows — nothing else crosses.
- **URLs are untrusted inputs**: every tab open and navigate that rowser
  itself performs — address bar, REPL, headless entry — passes
  `browser-sandbox::validate_navigable_url` first: only absolute
  `http`/`https` URLs pass, so `file:`, `data:`, `javascript:`, and
  `about:` never reach the engine by accident of typing. The WebDriver
  seam is no exception either: because the server binds every interface,
  its `LoadUrl` goes through the same check — a reachable driver cannot
  point the browser at `file:` or `data:` URLs. This deliberately narrows
  standard W3C driver traffic ("navigate to" accepts any absolute URL);
  the server still starts only on the explicit `--webdriver-port` flag
  and warns about its every-interface bind at startup. Local-file access
  remains a deliberate, separate decision: never a side effect of typing,
  and never available unless the user asked for a driver session.
- **Rejection logs never carry content**: validation rejections log view ids
  and event kinds, never URLs or payloads — rejected traffic must not leak
  through a log file. (The `servo` adapter does log the navigation URLs it
  is told to load at `info` level — broker-commanded intents useful for
  diagnostics, not content-derived strings.)
- **Media is contained, not trusted**: media playback is an opt-in,
  unverified feature (the `media` cargo feature switches Servo to
  its GStreamer stack), but the design confines it — codecs and GPU
  drivers run on content-derived bitstreams inside the content process,
  kernel-confined where the platform supports it; the broker never
  touches decode state.
