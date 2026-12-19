//! x86-64 ISA facts.
//!
//! The engine content-process containment machinery (Servo's gaol-backed
//! kernel sandbox on Linux, Seatbelt profile on macOS) covers x86-64 on the
//! operating systems Servo supports; see [`super::engine_sandbox_supported`]
//! for how the two axes combine. This module states the ISA half of that
//! answer and nothing else — OS facts live in `os/`, and the combination is
//! plain code, never a mixed cfg predicate.

/// Whether Servo's content-process sandbox machinery supports this ISA.
pub(crate) const ENGINE_SANDBOX_SUPPORTED: bool = true;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn x86_64_is_within_the_engine_matrix() {
    // Compile-time pin rather than a runtime check: `assert!` on a constant
    // folds to const-eval (clippy's `assertions_on_constants` fix), so
    // flipping this constant without confronting the assertion breaks every
    // test build — on every host, since this module compiles everywhere.
    const {
      assert!(ENGINE_SANDBOX_SUPPORTED);
    }
  }
}
