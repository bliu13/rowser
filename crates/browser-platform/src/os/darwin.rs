//! macOS (and PureDarwin) platform implementation.
//!
//! PureDarwin is an API-compatible rebuild of the macOS userland; anything
//! that works on macOS works here too, so this module serves both. This
//! workspace implements no runtime distinction between them: PureDarwin
//! reports "macos" — the API-compatible userland it runs — and nothing here
//! depends on knowing which rebuild it is.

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
    // containment story is real on x86-64: this method reports the
    // availability axis only, and enforcement is a runtime-gated decision
    // — split mode plus the os_policy toggle, combined by
    // `browser_sandbox::content_confinement`. Apple Silicon falls out via
    // the ISA axis: Servo skips every gaol-backed path on aarch64, so the
    // combined answer there is None.
    Some(SandboxPrimitive::Seatbelt)
  }

  fn engine_sandbox_activatable(&self) -> bool {
    // The Seatbelt chain is Servo's own upstream-maintained profile; this
    // workspace holds no evidence of breakage here, so availability doubles
    // as activatability. Honest scope: "not declined" is not "verified" —
    // this workspace's CI matrix does not exercise a macOS servo build.
    true
  }

  fn process_spawn_support(&self) -> ProcessSpawnSupport {
    ProcessSpawnSupport {
      reduced_privilege_spawn: true,
      confine_at_spawn: false,
    }
  }
}

#[cfg(test)]
#[path = "../tests/os/darwin.rs"]
mod tests;
