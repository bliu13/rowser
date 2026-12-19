//! aarch64 (ARMv8-A / ARMv9-A 64-bit) ISA facts.
//!
//! Servo's content-process containment machinery excludes 64-bit ARM on every
//! OS: its gaol-backed profiles, sandboxed spawn path, and sandbox activation
//! all skip `aarch64`, so content there would run unsandboxed — Apple
//! Silicon Macs and ARM Linux alike are outside the engine's containment
//! matrix. See [`super::engine_sandbox_supported`] for how the two axes
//! combine; this module states the ISA half only.

/// Whether Servo's content-process sandbox machinery supports this ISA.
///
/// It does not: every gaol-backed path skips `aarch64` on every OS, so
/// there is no containment to mirror here. 32-bit `arm` and RISC-V fall
/// through to the unsupported fallback in [`super`] for the same reason.
pub(crate) const ENGINE_SANDBOX_SUPPORTED: bool = false;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn aarch64_is_outside_the_engine_matrix() {
    assert!(!ENGINE_SANDBOX_SUPPORTED);
  }
}
