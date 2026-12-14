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
