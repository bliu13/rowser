<!-- markdownlint-disable MD041 -->

## What changed

<!-- One paragraph. What does this PR do, and why? -->

## Checklist

- [ ] `./scripts/test-local.sh` passes (tests + fmt + clippy)
- [ ] No new `unsafe` (workspace lints forbid it mechanically)
- [ ] No `usize`/`isize` across a wire or in persisted data (fixed-width only)
- [ ] No speculative claims in docs (describe current state only)
- [ ] Relevant ADR updated or a new one proposed (if this changes a decision)

## Notes for reviewers

<!-- Anything unusual: trade-offs, follow-ups, things deliberately not done. -->
