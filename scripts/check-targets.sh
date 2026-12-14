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

CRATES=(browser-protocol browser-config browser-platform browser-core browser-sandbox browser-engine-servo shell-iced)
FILTER="${1:-}"

# Architecture and OS targets, verified by `scripts/check-targets.sh`.
#
# ARM: ARMv8-A and ARMv9-A are both served by aarch64 (v9 code is a superset
# of the v8 baseline for what we use).
#
# RISC-V: `riscv64gc-unknown-linux-gnu` carries features `+m,+a,+f,+d,+c`
# (RV64GC = RVA22S base minus the vector/crypto/profile extensions, i.e.
# RVA22-compatible scalar code), which meets the RVA22 minimum. The RVA23
# target (`riscv64a23-unknown-linux-gnu`) is included as the forward-looking
# profile; both must keep building.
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
    riscv64gc-unknown-linux-gnu
    x86_64-unknown-linux-musl
    aarch64-unknown-linux-musl
    riscv64gc-unknown-linux-musl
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
    if ! rustc --print target-list 2>/dev/null | grep -qx "$target"; then
        echo "   skipped: target not installed (rustup target add $target)"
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
