//! Windows platform implementation.
//!
//! AppContainer is the Windows containment primitive: a kernel-enforced,
//! least-privilege profile a process is launched into (the mechanism UWP and
//! browser child processes use). Driving it from scratch means creating a
//! container profile and launching content with a restricted token — but
//! content processes are Servo's job (ADR-0001), and Servo's own support
//! matrix offers nothing on Windows: its content-process machinery has no
//! Windows profile, so content would run unsandboxed there.
//!
//! So both containment answers are `None` here, and that is the honest state
//! rather than a gap to paper over:
//!
//! - [`Platform::sandbox_primitive`] — we drive nothing ourselves; reporting
//!   AppContainer would claim a capability the session does not have (hard
//!   rule: never overstate security).
//! - [`Platform::engine_sandbox_primitive`] — Servo cannot contain content
//!   on Windows at all, so mirroring its matrix means reporting no engine
//!   containment either.
//!
//! When a real Windows content-process story exists (Servo growing a profile,
//! or us driving AppContainer directly), this module is where it lands: the
//! selector in `lib.rs` already routes `target_os = "windows"` here instead
//! of [`crate::Unsupported`], so diagnostics name the OS truthfully in the
//! meantime.
//!
//! CI note: GitHub Actions compiles the Windows matrix rows natively on
//! `windows-latest` (a Tier 1 target with host tools). Wine would add nothing:
//! AppContainer is enforced by the Windows kernel, which Wine does not
//! implement, so it could only ever validate a build, never containment.

use crate::{Platform, ProcessSpawnSupport, SandboxPrimitive};

#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsPlatform;

impl Platform for WindowsPlatform {
  fn name(&self) -> &'static str {
    "windows"
  }

  fn sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    // AppContainer exists as a mechanism but is not driven here: content
    // processes are Servo's responsibility, and we launch nothing reduced-
    // privilege ourselves. Report no sandbox rather than overstate.
    None
  }

  fn process_spawn_support(&self) -> ProcessSpawnSupport {
    // Nothing to report as driven: a restricted-token spawn is possible in
    // principle, but no code in this workspace performs one on Windows.
    ProcessSpawnSupport {
      reduced_privilege_spawn: false,
      confine_at_spawn: false,
    }
  }

  fn engine_sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    // Servo has no Windows content-process profile: content would run
    // unsandboxed there. Mirroring its matrix means reporting no engine
    // containment — never implying parity.
    None
  }
}

#[cfg(test)]
mod tests {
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
}
