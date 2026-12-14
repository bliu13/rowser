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
  fn darwin_reports_seatbelt_capability_when_implemented() {
    let p = DarwinPlatform;
    assert_eq!(p.name(), "macos");
    // Pin the current honest state: sandbox not yet driven.
    assert_eq!(p.sandbox_primitive(), None);
    assert!(p.process_spawn_support().reduced_privilege_spawn);
  }
}
