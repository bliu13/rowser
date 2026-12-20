#!/usr/bin/env bash
# Build rowser with Profile-Guided Optimization.
#
# Stable Rust supports PGO directly via `-C profile-generate` / `-C profile-use`;
# no nightly toolchain is required. Only extra tool is `llvm-profdata`, which
# ships with the system LLVM.
#
#   ./scripts/pgo-build.sh          # train on the test suite, then build
#   ./scripts/pgo-build.sh clean    # discard any previous profile first
#
#   PGO_WORKLOAD=/path/to/binary    # train on this instead of the tests
#   PGO_PROFILE_DIR=/path           # where the profile lives (default: target/pgo)
#
# Why train on tests: the default workspace build runs the stub engine, so
# the test suite is the workload available for it. The `servo`-feature build
# renders real pages; when tuning that binary, point PGO_WORKLOAD at a
# representative browsing session — a profile is only as good as the workload
# that produced it, and a test-suite profile will not tune real rendering well.
set -euo pipefail

cd "$(dirname "$0")/.."

PROFILE_DIR="${PGO_PROFILE_DIR:-$PWD/target/pgo}"
# `-C profile-use` resolves against each compilation unit's working directory,
# and build scripts run from elsewhere, so the path must be absolute.
WORKLOAD="${PGO_WORKLOAD:-}"

if [[ "${1:-}" == "clean" ]]; then
  rm -rf "$PROFILE_DIR" target/pgo-instrumented
  echo "cleared previous profile"
fi

mkdir -p "$PROFILE_DIR/raw"

# --- 1. Instrument ------------------------------------------------------------
# A throwaway target dir keeps instrumented objects out of the normal build.
echo "==> stage 1/3: instrumenting with profile-generate"
RUSTFLAGS="-Cprofile-generate=$PROFILE_DIR/raw" \
  cargo build --release --target-dir target/pgo-instrumented --workspace

# --- 2. Train -----------------------------------------------------------------
echo "==> stage 2/3: collecting profile"
rm -f "$PROFILE_DIR/raw"/*.profraw

if [[ -n "$WORKLOAD" ]]; then
  echo "    running custom workload: $WORKLOAD"
  "$WORKLOAD" || echo "    workload exited non-zero; keeping partial profile"
else
  echo "    building and running test suite as training workload"
  RUSTFLAGS="-Cprofile-generate=$PROFILE_DIR/raw" \
    cargo test --release --no-run --target-dir target/pgo-instrumented
  # `cargo test --no-run` places test executables under release/build/<crate>/
  # <hash>/out/, not deps/, so search the whole tree rather than assuming.
  # Lib-test harnesses are named after the crate (hyphens become underscores);
  # integration-test harnesses are named after their test file instead, which
  # is why the file-based entries below are needed. browser-entry and the
  # shell-cli bin are deliberately absent: bin-test harness naming was never
  # verified against a real build, so guessing would risk a spurious warning
  # or a wrong pattern. shell-cli's lib harness still covers src/lib.rs and
  # src/repl.rs; browser-entry's unit tests stay unprofiled until someone
  # confirms the harness name locally (`cargo test -p browser-entry --no-run`).
  for crate in browser-protocol browser-config browser-core \
    browser-sandbox browser-engine-servo shell-iced \
    browser-platform browser-frames shell-cli \
    wire_format headless_smoke console_smoke; do
    found=0
    while IFS= read -r bin; do
      found=1
      "$bin" --test-threads=1 >/dev/null 2>&1 || true
    done < <(find target/pgo-instrumented -type f -perm -u+x \
      -name "${crate//-/_}-*" 2>/dev/null)
    [[ "$found" -eq 1 ]] || echo "    warning: no test binary found for $crate" >&2
  done
fi

raw_count=$(find "$PROFILE_DIR/raw" -name '*.profraw' 2>/dev/null | wc -l)
if [[ "$raw_count" -eq 0 ]]; then
  echo "    no .profraw produced; run with PGO_WORKLOAD set" >&2
  exit 1
fi
echo "    collected $raw_count raw profile file(s)"

# --- 3. Merge and optimize ----------------------------------------------------
echo "==> stage 3/3: merging and building with profile-use"
llvm-profdata merge -output="$PROFILE_DIR/merged.profdata" "$PROFILE_DIR/raw"/*.profraw

# The flag is passed through RUSTFLAGS only (never via --config, which would
# also apply it to proc-macro and build-script units that carry no profile).
RUSTFLAGS="-Cprofile-use=$PROFILE_DIR/merged.profdata" \
  cargo build --release --workspace

echo
echo "done. profile: $PROFILE_DIR/merged.profdata"
echo "rebuild later with:"
echo "  RUSTFLAGS=\"-Cprofile-use=$PROFILE_DIR/merged.profdata\" cargo build --release"
