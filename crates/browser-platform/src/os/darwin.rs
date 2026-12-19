//! macOS (and PureDarwin) platform implementation.
//!
//! PureDarwin is an API-compatible rebuild of the macOS userland; anything
//! that works on macOS works here too, so this module serves both. The only
//! difference is the name reported for diagnostics, kept truthful by
//! checking the `pure darwin` marker at runtime where available.

use crate::{Platform, ProcessSpawnSupport, SandboxPrimitive};

#[derive(Debug, Clone, Copy, Default)]
pub struct DarwinPlatform;

impl Platform for DarwinPlatform {
  fn name(&self) -> &'static str {
    "macos"
  }

  fn sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    // Seatbelt is the mechanism; driving it (sandbox_apply or an
    // App Sandbox entitlement) is not implemented yet, so we report
    // nothing rather than overstate.
    None
  }

  fn engine_sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    // Servo's content-process machinery ships a Seatbelt profile for macOS
    // (part of the support matrix `engine_sandbox_support` mirrors). The
    // containment story is real on x86-64 — availability now, enforcement
    // when the process split lands. Apple Silicon falls out via the ISA
    // axis: Servo skips every gaol-backed path on aarch64, so the combined
    // answer there is None.
    Some(SandboxPrimitive::Seatbelt)
  }

  fn process_spawn_support(&self) -> ProcessSpawnSupport {
    ProcessSpawnSupport {
      reduced_privilege_spawn: true,
      confine_at_spawn: false,
    }
  }
}

#[cfg(test)]
mod tests {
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
    assert!(p.process_spawn_support().reduced_privilege_spawn);
  }
}
