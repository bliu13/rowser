use super::*;

/// Windows must name itself truthfully and claim nothing it cannot drive.
#[test]
fn windows_reports_honest_posture() {
  let p = WindowsPlatform;
  assert_eq!(p.name(), "windows");
  assert_eq!(p.sandbox_primitive(), None);
  assert!(!p.process_spawn_support().reduced_privilege_spawn);
  assert!(!p.process_spawn_support().confine_at_spawn);
  // Servo's matrix offers nothing on Windows: no engine containment.
  assert_eq!(p.engine_sandbox_primitive(), None);
}

/// The unsupported fallback must stay distinct from a truthful Windows
/// report: "unsupported" means no OS module was selected, which is no
/// longer the case on this target.
#[test]
fn windows_is_not_the_unsupported_fallback() {
  let p = WindowsPlatform;
  assert_ne!(p.name(), "unsupported");
}
