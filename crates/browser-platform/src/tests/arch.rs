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
