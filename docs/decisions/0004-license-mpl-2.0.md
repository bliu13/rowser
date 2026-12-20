# 4. License: MPL-2.0, matching Servo

**Status:** accepted

## Context

The project embeds Servo (consumed from the crates.io release, MPL-2.0) and
its crates will link against it. Servo's own policy — recorded in its
workspace manifest — is MPL-2.0 for all published packages.

## Decision

Adopt **MPL-2.0** for every crate in this workspace, matching Servo:

1. Each crate's manifest sets `license = "MPL-2.0"`.
2. The full license text lives in `LICENSE` (the standard Mozilla Public
    License, Version 2.0).
3. `deny.toml` allows `MPL-2.0` alongside the existing permissive licenses;
    MPL-2.0 is file-level copyleft, so it does not infect permissively
    licensed dependencies, but other copyleft licenses still require an ADR.

## Consequences

**Positive:** one license across the engine boundary — no dual-license
ambiguity when `browser-engine-servo` links Servo; file-level copyleft means
modifications to a covered file must be shared, while new files may carry
different terms within the same project.

**Negative / costs:** MPL-2.0 is stricter than MIT/Apache-2.0 for consumers
who expect permissive terms; some enterprises avoid it. Dependencies that
are copyleft-only (e.g. GPL/LGPL) remain disallowed by `deny.toml`.
