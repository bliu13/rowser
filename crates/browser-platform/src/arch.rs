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
//!   Unlike `os/` (whose modules are gated by `target_os`), every ISA module
//!   compiles on every host — each one's pin is a compile-time assertion in
//!   its test module, enforced wherever the crate is tested — and selection
//!   is a flat `cfg!(target_arch = ...)` chain in [`engine_sandbox_supported`]:
//!   the unselected branches fold away at compile time, so no constant is
//!   dead code on any target.
//! - Contents are facts, not policy: cache-line size, atomic operation
//!   widths, hardware feature detection (e.g. ARMv8 vs v9, RISC-V RVA22 vs
//!   RVA23). Anything security- or behavior-related belongs in `os/` or in
//!   the crate that owns the decision.
//! - No `unsafe` here. Feature detection that requires CPU instructions
//!   must go through a crate or runtime query that is already audited;
//!   the workspace forbids `unsafe` outright.
//!
//! The first ISA facts have landed: each per-ISA module answers whether the
//! engine's content-process containment machinery (Servo's gaol/Seatbelt
//! profiles) supports that instruction set, selected by the flat table in
//! this file. The workspace otherwise remains portable Rust with fixed-width
//! types and no ISA assumptions; further facts get their own homes here.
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

mod aarch64;
mod riscv64;
mod x86_64;

/// Whether the engine's content-process containment machinery supports this
/// instruction set — the ISA axis of the engine-containment matrix mirrored
/// from Servo (`engine_sandbox_support` at the crate root).
///
/// This is a fact selection, not policy: the per-ISA modules state what the
/// engine covers, and the combination with the OS axis happens in plain code
/// at the crate root. The two axes never mix into one cfg predicate here or
/// anywhere else — each `target_arch` selection lives in this module only.
pub(crate) fn engine_sandbox_supported() -> bool {
  // `cfg!` branches, not `#[cfg]`: every ISA module compiles on every host,
  // so each module's pin test runs wherever the workspace is tested, and no
  // constant is ever dead code — the unselected branches fold away at compile
  // time. Selection stays single-axis: only `target_arch`, only here.
  if cfg!(target_arch = "x86_64") {
    x86_64::ENGINE_SANDBOX_SUPPORTED
  } else if cfg!(target_arch = "aarch64") {
    aarch64::ENGINE_SANDBOX_SUPPORTED
  } else if cfg!(target_arch = "riscv64") {
    riscv64::ENGINE_SANDBOX_SUPPORTED
  } else {
    // Every other ISA (32-bit ARM and friends): Servo's content-process
    // machinery has no profile there, so containment fails closed.
    false
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  // Each pin is a single-axis cfg: OS facts never appear here, and ISA
  // facts never mix with them (see the module docs).

  #[cfg(target_arch = "x86_64")]
  #[test]
  fn x86_64_supports_engine_containment() {
    assert!(engine_sandbox_supported());
  }

  /// Apple Silicon and ARM Linux are shipped CI target rows but outside
  /// Servo's containment matrix: the build runs, the report claims nothing.
  #[cfg(target_arch = "aarch64")]
  #[test]
  fn aarch64_reports_no_engine_containment() {
    assert!(!engine_sandbox_supported());
  }

  /// RISC-V is a shipped CI target row but outside Servo's containment
  /// matrix: the build runs, the report claims nothing.
  #[cfg(target_arch = "riscv64")]
  #[test]
  fn riscv64_reports_no_engine_containment() {
    assert!(!engine_sandbox_supported());
  }
}
