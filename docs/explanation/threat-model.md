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
| **Remote web content** (malicious page/script) | Runs arbitrary JS/Wasm in the engine                   | Engine (Servo) memory safety + hostile-input validation on every inbound event + process isolation (split mode) + kernel sandboxing once enforced                                                              |
| **Compromised content process**                | Full control of engine code                            | Broker treats all content as hostile: unknown-view rejection, bounds/size limits, permission grants only via broker, kernel sandbox confines the blast radius                                                  |
| **Compromised broker/shell**                   | UI code execution                                      | Out of scope for containment (we defend _from_ it structurally: policy lives in small audited crates, shell holds no secrets)                                                                                  |
| **Network attacker**                           | MITM, spoofed servers                                  | Standard TLS/cert validation (engine's job); HTTP/3 is a feature toggle, not a security boundary                                                                                                               |
| **Local attacker / other apps**                | Same-user processes                                    | Deployment environment matters: Flatpak/Snap/container confinement is the distro's layer, detected and reported, not provided by us                                                                            |
| **Supply chain**                               | Malicious dependency                                   | cargo-deny (advisories, licenses, sources); minimal popular deps; `Cargo.lock` committed                                                                                                                       |
| **Codec / GPU driver bugs**                    | Malicious media bitstream reaching a decoder or driver | Decode runs inside the sandboxed content process, never in the broker; hardware and software decode paths are both contained by the same kernel sandbox ([media delegation](architecture.md#media-delegation)) |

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
  event before `browser-core` applies it; limits are u64 fixed-width.
- **Permissions are brokered**: content requests, user decides, broker
  records; disabling brokering is a visible downgrade, not a silent one.
- **One contract crate**: if any component is compromised, the damage is
  bounded by what the typed protocol allows — nothing else crosses.
- **URLs are untrusted inputs**: the address bar and any automation request
  pass `browser-sandbox::validate_navigable_url` before a tab opens or
  navigates — only absolute `http`/`https` URLs pass, so `file:`, `data:`,
  `javascript:`, and `about:` never reach the engine by accident. Local-file
  access must be a deliberate, separate decision, never a side effect of
  typing or a driver payload.
- **Logs never carry content**: validation rejections log view ids and event
  kinds, never URLs or payloads — a log file must not become a user-data
  leak.
- **Media is contained, not trusted**: codecs and GPU drivers run on
  content-derived bitstreams inside the sandboxed content process; the
  broker never touches decode state.
