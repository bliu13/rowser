use super::*;

#[test]
fn darwin_reports_honest_posture_on_both_axes() {
  let p = DarwinPlatform;
  assert_eq!(p.name(), "macos");
  // Pin the current honest state: self-driven sandbox not yet implemented;
  // the engine axis names Seatbelt because Servo's matrix covers x86-64
  // macOS (aarch64 falls out via the ISA axis in `engine_sandbox_support`).
  assert_eq!(p.sandbox_primitive(), None);
  assert_eq!(p.engine_sandbox_primitive(), Some(SandboxPrimitive::Seatbelt));
  // The Seatbelt chain is not declined here: no known breakage, even
  // though this workspace's CI never exercises a macOS servo build.
  assert!(p.engine_sandbox_activatable());
  assert!(p.process_spawn_support().reduced_privilege_spawn);
}
