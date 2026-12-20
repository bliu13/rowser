#!/usr/bin/env bash
# Local development test loop: fast, host architecture only.
#
# This machine's architecture (currently x86-64) is the development target.
# Cross-architecture and cross-OS portability is verified in CI
# (.github/workflows/ci.yml) and, when needed locally, via
# scripts/check-targets.sh. The code must stay portable at all times; CI is
# what proves it, this script is what keeps iteration fast.
#
#   ./scripts/test-local.sh          # tests + fmt + clippy
#   ./scripts/test-local.sh cov      # tests + fmt + clippy + coverage
set -euo pipefail

cd "$(dirname "$0")/.."

echo "== tests (host) =="
cargo test --workspace

echo "== format (rustfmt must stay clean, matching CI) =="
# `--all` mirrors CI exactly and selects every workspace member explicitly;
# this root is a virtual manifest, so there is no single current package to
# default to. `cargo fmt` only ever formats workspace sources — external
# dependencies are never touched by any flag.
cargo fmt --all -- --check

echo "== clippy (must stay warning-free, matching CI) =="
cargo clippy --workspace --all-targets -- -D warnings -D clippy::incompatible_msrv

if [[ "${1:-}" == "cov" ]]; then
  echo "== coverage =="
  cargo llvm-cov --workspace --summary-only
fi

echo "local checks passed (host arch only; CI covers the full matrix)"
