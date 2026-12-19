//! RISC-V (rv64) ISA facts.
//!
//! Servo has no RISC-V containment: its content-process machinery carries no
//! profile there (the same as on Windows, Android, and every aarch64
//! target), so content would run unsandboxed. The engine containment matrix
//! therefore answers "no" for this ISA regardless of OS — the workspace
//! still builds and runs for RISC-V (it is a CI target row), it simply
//! reports no containment instead of claiming some.
//!
//! See [`super::engine_sandbox_supported`] for how the two axes combine;
//! this module states the ISA half only.

/// Whether Servo's content-process sandbox machinery supports this ISA.
pub(crate) const ENGINE_SANDBOX_SUPPORTED: bool = false;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn riscv64_is_outside_the_engine_matrix() {
    // Compile-time pin rather than a runtime check: `assert!` on a constant
    // folds to const-eval (clippy's `assertions_on_constants` fix), so
    // flipping this constant without confronting the assertion breaks every
    // test build — on every host, since this module compiles everywhere.
    const {
      assert!(!ENGINE_SANDBOX_SUPPORTED);
    }
  }
}
