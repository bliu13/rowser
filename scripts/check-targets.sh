#!/usr/bin/env bash
# Check that every crate still compiles for the supported architectures.
#
#   ./scripts/check-targets.sh          # all targets
#   ./scripts/check-targets.sh aarch64  # filter by substring
#
# Library crates only. Linking a binary needs a cross-linker and target libc,
# which most dev machines do not have; the Rust front end and type checking are
# what actually catch portability regressions.
set -euo pipefail

cd "$(dirname "$0")/.."

# Library crates, the same list CI builds per target (ci.yml cross-targets).
# browser-frames rides along transitively (shell-iced depends on it); the bin
# crates shell-cli and browser-entry are built and exercised by `cargo test
# --workspace` on the host instead.
CRATES=(browser-protocol browser-config browser-platform browser-core browser-sandbox browser-engine-servo shell-iced)
FILTER="${1:-}"

# Architecture and OS targets, verified by `scripts/check-targets.sh`.
#
# ARM: ARMv8-A and ARMv9-A are both served by aarch64 (v9 code is a superset
# of the v8 baseline for what we use).
#
# RISC-V: checked once, as `riscv64a23-unknown-linux-gnu` (the RVA23
# profile: vector, hypervisor, and the RVA22 profile extensions). RVA23 is
# the forward-looking superset of RVA22, so a single build covers both the
# baseline and the future profile; the RVA22-specific `riscv64gc-*`
# targets are deliberately not duplicated.
#
# musl: static-linked glibc alternative for all three architectures. OpenBSD
# is deliberately absent: rustup does not distribute its std on stable
# (Tier 3, would need `-Z build-std` = nightly). Source support stays in
# browser-platform, untested; see the OpenBSD note in AGENTS.md.
#
# macOS: aarch64 only. Intel Macs are end-of-life hardware, releases ship
# the ARM binary only, and x86_64 coverage would run under Rosetta on the
# ARM CI runners.
TARGETS=(
  x86_64-unknown-linux-gnu
  aarch64-unknown-linux-gnu
  riscv64a23-unknown-linux-gnu
  x86_64-unknown-linux-musl
  aarch64-unknown-linux-musl
  x86_64-unknown-freebsd
  aarch64-unknown-freebsd
  x86_64-unknown-netbsd
  x86_64-unknown-redox
  aarch64-apple-darwin
  x86_64-pc-windows-msvc
  aarch64-pc-windows-msvc
)

failed=0
for target in "${TARGETS[@]}"; do
  [[ -n "$FILTER" && "$target" != *"$FILTER"* ]] && continue
  printf '== %s ==\n' "$target"
  # Two distinct skip cases, told apart on purpose: a triple rustc does not
  # know at all, and a known target whose std is not installed. `rustc
  # --print target-list` lists every triple the compiler knows whether or not
  # its std is present, so it cannot answer "installed" by itself; when
  # rustup manages the toolchain, ask it instead. Without rustup the
  # known-target check is all we have, and a missing std surfaces as a build
  # failure.
  if ! rustc --print target-list 2>/dev/null | grep -qx "$target"; then
    echo "   skipped: target unknown to this rustc"
    continue
  fi
  if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx "$target"; then
    echo "   skipped: std not installed for it (rustup target add $target)"
    continue
  fi
  for crate in "${CRATES[@]}"; do
    if ! cargo build --release --target "$target" -p "$crate" >/dev/null 2>&1; then
      echo "   FAIL $crate"
      cargo build --release --target "$target" -p "$crate" 2>&1 | grep -E "^error" | head -3
      failed=1
    else
      echo "   ok   $crate"
    fi
  done
done

exit "$failed"
