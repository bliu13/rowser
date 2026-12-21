# 15. Profile storage: platform-conventional directories, portable mode, and safe deletion

**Status:** proposed

## Context

Nothing persists today. Every engine session gets a fresh `tempfile::tempdir()`
profile (`create_profile_dir` in `browser-engine-servo`), so cookies, HSTS
state, localStorage, and IndexedDB die at exit, and `browser-config` declares
its overrides session-only ("Config-file persistence is future work"). A
browser that forgets every login on restart is not one people can keep; the
question is where persistent state lives, how it is found, deleted, and
recreated.

Four forces shape the answer:

1. **The platform conventions are convergent, and the browsers follow them.**
    Chrome keeps one *user data directory* per installation — `~/.config/google-chrome`
    on Linux (resolved through `$CHROME_CONFIG_HOME`, then `$XDG_CONFIG_HOME`,
    then `~/.config`), `~/Library/Application Support/Google/Chrome` on macOS,
    `%LOCALAPPDATA%\Google\Chrome\User Data` on Windows — with profiles as
    subdirectories, and `--user-data-dir` / `$CHROME_USER_DATA_DIR` overriding
    the location. Firefox keeps its profile tree under `~/.mozilla/firefox` on
    Linux and `~/Library/Application Support/Firefox` on macOS,
    `%APPDATA%\Mozilla\Firefox` on Windows, resolving XDG bases on Unix
    (`$XDG_CONFIG_HOME` / `$XDG_CACHE_HOME`, falling back to `.config` /
    `.cache`), redirecting with `-profile` / `-P`, and enumerating profiles in
    `profiles.ini`. Chrome enforces a single writer over one user data
    directory with a lock in it (`chrome/browser/process_singleton_posix.cc`).
    Neither ships an official portable mode; community portable builds
    relocate through the same redirection seams with a marker file beside the
    binary.

2. **The engine seam is narrow, and its behavior is known.** Servo 0.9 — the
    pinned release — exposes exactly one location knob, `Opts.config_dir`
    (plus a `temporary_storage` flag for ephemeral runs). Everything the
    engine persists — cookie jar, HSTS list, localStorage, HTTP auth cache,
    structured stores — lands under that one directory; there is no separate
    cache directory in the pinned release (a split exists on Servo's `main`,
    unreleased — EG-13). The engine reads its files tolerantly: a missing or
    unreadable profile file logs a warning and falls back to defaults, which
    is why a fresh temp dir works today. Its writes are plain
    create-and-truncate (`write_json_to_file` in `servo-base`), not atomic
    (EG-11): a kill mid-write can leave a truncated JSON file. The engine has
    no profile-lock or singleton mechanism of its own (EG-12) — single-writer
    is the embedder's job.

3. **The security posture depends on where the directory lives.** Profile
    files hold credential-adjacent state (cookies, HSTS, auth cache) in
    plaintext. A persistent browser belongs under a platform-conventional
    root with tight permissions (private home directory, `0700`), where
    users, backups, and distro packaging expect it; the ephemeral `/tmp`
    profile was right for proof-of-life runs and wrong for a browser. Portable
    mode trades location isolation for convenience and must be an explicit
    opt-in.

4. **Deletion must be a first-class, documented operation.** Whatever
    persists can be deleted; the browser must know what is safe to delete any
    time (cache-like state), what resets silently to defaults (config), and
    what is destructive (cookies, IndexedDB — signed-in sessions). "Easy to
    delete" means the browser can say where everything lives, and recreates
    safely afterwards — never wipes on its own.

## Decision

### One profile root, resolved by precedence

A single root directory holds everything: rowser's own config file and the
engine's profile files. Resolution order, highest wins:

1. `--profile-dir <path>` flag;
2. `ROWSER_PROFILE_DIR` environment variable (mirrors Chrome's
    `$CHROME_USER_DATA_DIR`);
3. the portable marker (below);
4. the platform default.

Resolution happens once in the parent process. Split-mode content processes
inherit the root rather than resolving it themselves — the re-exec'd pair
already carries its token, and it must not re-derive or relocate state.

Platform defaults, hand-rolled (a few lines per platform; no new dependency):

- **Linux:** `$XDG_CONFIG_HOME/rowser`, falling back to `~/.config/rowser`
    (XDG Base Directory Spec — the same bases Chrome and Firefox resolve
    through).
- **macOS:** `~/Library/Application Support/rowser`.
- **Windows:** `%APPDATA%\rowser`.

One root rather than an XDG config/cache/data split is deliberate: the pinned
engine cannot separate cache from persistent state, and both major browsers
keep their whole state tree under one user-data root. The deviation from
strict XDG (cache inside the config root) is engine-forced; the reconsideration
triggers below record when to revisit it.

### Layout and ownership

```text
<root>/
  rowser.json        rowser-owned: versioned feature overrides
  lock               rowser-owned: single-writer lock
  cookie_jar.json    engine-written
  hsts_list.json     engine-written
  localstorage.json  engine-written
  auth_cache.json    engine-written
  ...                plus whatever else the pinned engine writes
```

The engine-written list is what the engine happens to write today, not a
contract: rowser never rewrites, relocates, or prunes engine files. It owns
`rowser.json` (the persistence `browser-config` declares as future work) and
`lock`, and nothing else. `rowser.json` carries a schema version; rowser-owned
files are written atomically (temp file plus rename within the root) with
private permissions (`0600`), and the root itself is `0700`. Engine files
inherit whatever permissions the engine gives them — recorded, not controllable,
at this seam.

Recreation semantics: a missing or unparseable `rowser.json` logs one warning,
runs with declared defaults, and leaves the file untouched — no crash-loop, no
silent overwrite of user data. Missing engine files are the engine's own
tolerance: warn, default, recreate on next write.

### Portable mode

A file named `rowser-portable` beside the executable selects portable mode:
the root becomes `<directory containing the executable>/profile`. This is the
convention community portable builds of Chrome and Firefox use — marker beside
the binary, state relocated into the install folder — implemented natively
instead of through a wrapper. No separate flag: the marker is
self-documenting and survives being launched from any working directory.

Rules:

- The portable root must be writable. If it is not (an install under Program
    Files on Windows, say), startup fails loudly with a clear error rather
    than falling back silently to a home-directory location — silent
    relocation would put user state somewhere the user did not choose.
- Portable state travels with the install directory: unencrypted, on whatever
    media it sits on. That is a documented trade-off shared with every
    browser's plaintext profile files, not a rowser-specific weakness.
- The marker is honored only beside the executable — never in the working
    directory or inherited from the environment — so a stray file cannot
    relocate state.

### Single-writer lock

The root carries an exclusive-create lock file (`lock`, holding the holder's
pid). A second instance finding a live holder refuses to start with a clear
error naming the root; a lock whose holder is dead is reclaimed. This is
rowser's substitute for Chrome's singleton — and the engine's silence makes it
mandatory: two writers over non-atomic JSON (EG-11) corrupt state that the
engine then resets to defaults, and the user loses their session with no error
anywhere.
The invariant is enforced before any engine file is touched: at most one live
writer per root. Stale-reclaim details (pid reuse, reclaim races) are bounded
implementation work, not open design.

### Deletion and diagnosis

`--paths` prints the resolved root, which precedence rule selected it, and a
map of what lives inside: engine state files, rowser config, lock. Deletion is
then an informed `rm -rf <root>`, with recreation as above: engine state gone
means logged-out and cache-cold, and the engine recreates everything at
defaults on the next run; `rowser.json` comes back as defaults with one log
line. The browser never deletes or resets any of this on its own — no
automatic wipe, no migration that discards state silently. A user-initiated
"reset profile" action, if ever wanted, gets the same loud logging; it is not
part of this decision.

A second, in-process operation exists for clearing site data without touching
the root or restarting: the engine's `SiteDataManager` clears cookies — all of
them or session-only — plus `localStorage` and `sessionStorage`, globally or
scoped to named sites, through typed calls. rowser uses it in exactly one
place today: the WebDriver protocol's cookie-reset command. A future
user-facing "clear browsing data" operation belongs on that seam rather than
on `rm -rf`, under the same loud-logging rule as any destructive action, with
the root deletion above remaining the full-delete route. Two limits of the
pinned engine shape it honestly: the storage-type bitflags cover cookies and
both web-storage flavours only (IndexedDB is flagged as a future addition
upstream), and the HTTP cache is deliberately outside `SiteDataManager` —
network-layer state lives in the engine's network manager — so such an
operation must say what it does not clear.

### Tests and CI keep the ephemeral hatch

Tests and proof-of-life runs pass `--profile-dir` (or `ROWSER_PROFILE_DIR`) at
a fresh temp dir, reproducing today's behavior exactly: hermetic, no
home-directory reads, no lock contention. Path-resolution tests run against a
controlled environment — `XDG_CONFIG_HOME` pointed at a temp dir — never the
developer's or CI runner's real home.

## Consequences

**Positive:** logins, cookies, and settings survive restarts; state lives where
the platform, users' backups, and distro packaging expect it; deletion is a
documented one-liner with safe recreation; the lock removes a corruption class
that the engine's non-atomic writes would otherwise expose; and a persistent
root under a private home directory is a better posture than an ephemeral
`/tmp` profile for anything that matters across sessions.

**Negative:** per-platform path code to own and test; a lock lifecycle
(acquire, stale reclaim, error paths) that did not exist before; portable mode
adds an opt-in that must stay documented as a trade-off; engine files remain
non-atomic and plaintext no matter what rowser does around them — a kill
mid-write can still truncate one, and the engine will silently reset it to
defaults; the single-root layout deviates from strict XDG until the engine can
split cache from state; and wiring the persistent root through the confinement
chain is extra verification surface — whatever the sandbox grants content
processes must cover the new root, not just the temp-dir path proven today.

## Reconsideration triggers

- **The pinned Servo release gains a cache/storage split** (the
    `cache_directory` / `storage_directory` knobs that exist on `main`): split
    rowser's cache into `$XDG_CACHE_HOME` and revisit the single-root layout.
- **Multi-profile demand becomes real** — a Firefox-style profile manager or a
    Chrome-style profile chooser: the root becomes a parent of profile
    directories. Until then, one root, one instance.
- **The engine grows atomic profile writes or its own locking:** move the
    matching half of the protection upstream and re-evaluate what rowser still
    owes at its seam.
- **Portable mode proves problematic in practice** — state on shared or
    read-only media, sync conflicts across machines: restrict or drop the
    marker, keep the explicit flag/env seams.
