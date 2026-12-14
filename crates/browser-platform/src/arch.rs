//! Architecture-specific facts, one module per instruction set.
//!
//! Architecture is orthogonal to operating system: `os/` answers "what does
//! the kernel offer", this module answers "what does the CPU offer". The two
//! axes must never be mixed into one cfg predicate, or the combination count
//! grows multiplicatively and auditability collapses.
//!
//! Conventions:
//!
//! - One file per ISA: `arch/x86_64.rs`, `arch/aarch64.rs`, `arch/riscv64.rs`.
//!   Selection is a flat `#[cfg(target_arch = ...)]` table, same pattern as
//!   [`crate::os`].
//! - Contents are facts, not policy: cache-line size, atomic operation
//!   widths, hardware feature detection (e.g. ARMv8 vs v9, RISC-V RVA22 vs
//!   RVA23). Anything security- or behavior-related belongs in `os/` or in
//!   the crate that owns the decision.
//! - No `unsafe` here. Feature detection that requires CPU instructions
//!   must go through a crate or runtime query that is already audited;
//!   the workspace forbids `unsafe` outright.
//!
//! No architecture-specific code exists yet — the workspace is portable
//! Rust with fixed-width types and no ISA assumptions. This module is the
//! designated landing zone so the first ISA-specific need has one obvious
//! home instead of scattering `cfg(target_arch)` through other crates.
//!
//! ## Release builds and ISA targets
//!
//! The release workflow builds x86-64 artifacts with
//! `RUSTFLAGS="-C target-cpu=x86-64-v2"` (SSE4.2, popcnt), so LLVM can
//! auto-vectorize with wider instructions. This is compiler-driven SIMD:
//! no `unsafe`, no hand-written `target_feature` blocks, and the binary
//! runs on any x86-64 CPU from ~2009 onward. The CI portability matrix and
//! local tests stay at the portable baseline (`v1`) to keep the 12-target
//! check meaningful; only the shipped artifact raises the ISA.
//!
//! x86-64 stops at v2, not v3 (AVX2): v3 would `SIGILL` on 2009–2012
//! hardware, and runtime dispatch is unavailable because `unsafe` is
//! forbidden. v2 is the safe general-distribution floor.
//!
//! aarch64 stays at its baseline: ARMv8.0-A already includes NEON (Advanced
//! SIMD), so the compiler vectorizes where it can without raising the CPU
//! target. Raising above baseline (armv8.2-a, armv9-a) trades a marginal
//! gain for a `SIGILL` risk on older ARM hardware — a bad trade for a
//! browser.
//!
//! If hand-written SIMD or runtime feature dispatch is ever needed, it
//! requires an `unsafe` exemption in this workspace — that is a policy
//! decision for a dedicated, audited module, not an inline change here.

#[cfg(test)]
mod tests {
  /// The arch module compiles on every supported target even with no
  /// per-ISA submodules yet; this pins that.
  #[test]
  fn arch_module_is_present_on_all_targets() {
    // If this file compiles and this test runs, the module resolved.
    // Nothing else to assert until ISA-specific code lands.
  }
}
