//! aarch64 (ARMv8-A / ARMv9-A 64-bit) ISA facts.
//!
//! The engine content-process containment machinery (Servo's gaol-backed
//! kernel sandbox on Linux, Seatbelt profile on macOS) covers aarch64 on the
//! operating systems Servo supports — including Apple Silicon Macs and the
//! ARM server/embedded Linux fleet. See [`super::engine_sandbox_supported`]
//! for how the two axes combine; this module states the ISA half only.

/// Whether Servo's content-process sandbox machinery supports this ISA.
///
/// Note this is 64-bit ARM only: 32-bit `arm` targets fall through to the
/// unsupported fallback in [`super`], which reports no containment (Servo
/// hard-exits there like it does on RISC-V).
pub(crate) const ENGINE_SANDBOX_SUPPORTED: bool = true;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn aarch64_is_within_the_engine_matrix() {
    assert!(ENGINE_SANDBOX_SUPPORTED);
  }
}
