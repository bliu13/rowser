# 3. Fuzzing deferred until an engine-level harness exists

**Status:** accepted (deferred)

## Context

`browser-sandbox` validates hostile input (event bounds, sizes, view ids),
which is a natural `cargo-fuzz`/libFuzzer target. But the standard fuzzing
toolchain requires nightly Rust (`-Z sanitizer`, libFuzzer runtime), and
ADR-0002 commits the workspace to stable-only.

## Decision

Defer fuzzing. When it lands:

1. The harness targets the **deserialization + validation boundary**
    (`browser-protocol` codecs feeding `browser-sandbox::validate_event`),
    not individual parsers — that is where hostile input actually arrives.
2. It runs as a **separate nightly-only job in CI**, never in the stable
    build; the shipped code stays stable-only.
3. Seed corpus comes from the wire-format test vectors.

## Consequences

**Positive:** the stable-only rule stays absolute; no half-fuzzing setup
that implies nightly is "allowed".

**Negative:** validation bugs in size/edge handling go unfound until real
adversarial traffic or the harness lands. Mitigated today by exhaustive
branch testing of the validators (workspace coverage ~96% regions / ~97%
functions, and the validator limit edges are pinned by explicit tests).
