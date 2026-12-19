//! Unix-family platform implementations: Linux, FreeBSD, NetBSD, OpenBSD,
//! Redox.
//!
//! These share the `Platform` interface but differ in what the kernel offers:
//!
//! - **Linux** — seccomp-bpf, namespaces, Landlock (driven: reported via
//!   `SeccompNamespaces`; the engine axis mirrors Servo's gaol-backed kernel
//!   sandbox on x86-64 Linux — aarch64 Linux is excluded by the ISA axis).
//! - **FreeBSD** — Capsicum (`cap_enter(2)` / `cap_rights_limit(3)`) places a
//!   process into capability mode, restricting it to explicitly granted
//!   descriptors; jails add a second, external layer. Not yet driven.
//! - **OpenBSD** — pledge(2) is an irreversible syscall-class allowlist
//!   (`stdio`, `rpath`, `inet`, `dns`, ...) that pairs with unveil(2) for
//!   per-path visibility; a violation is an uncatchable SIGABRT, and
//!   privileges can only be reduced. Not yet driven. Note: this module's
//!   OpenBSD support is source-only and never compile-verified (rustup does
//!   not distribute the target on stable).
//! - **NetBSD** — no pledge (OpenBSD-originated); rlimits and systrace are
//!   the available containment tools. Not yet driven.
//! - **Redox** — a capability microkernel with a different model again.
//!
//! The implementations below report what is *verified available* and nothing
//! more. Where we cannot yet confine a process, `sandbox_primitive` returns
//! `None` and the broker fails closed.
//!
//! Event loops differ too (kqueue on the BSDs, epoll/io_uring on Linux);
//! those are engine-level choices, recorded here as future work rather than
//! speculatively implemented.

use std::path::Path;

use crate::{DeploymentEnvironment, MacPolicy, Packaging, Platform, ProcessSpawnSupport, SandboxPrimitive};

/// Unix-family platform, parameterized by OS name and capabilities.
#[derive(Debug, Clone, Copy)]
pub struct UnixPlatform {
  os: &'static str,
  sandbox: Option<SandboxPrimitive>,
  engine_sandbox: Option<SandboxPrimitive>,
  spawn: ProcessSpawnSupport,
}

impl UnixPlatform {
  pub fn linux() -> Self {
    Self {
      os: "linux",
      // seccomp-bpf + namespaces are the established containment stack;
      // Landlock is additive and detected separately at runtime.
      sandbox: Some(SandboxPrimitive::SeccompNamespaces),
      // Servo's content-process machinery drives the same stack via its
      // gaol profiles on x86-64 Linux; the ISA axis answers "no" for
      // aarch64 and RISC-V Linux, so neither gets engine containment.
      engine_sandbox: Some(SandboxPrimitive::SeccompNamespaces),
      spawn: ProcessSpawnSupport {
        reduced_privilege_spawn: true,
        confine_at_spawn: true,
      },
    }
  }

  /// Linux deployment environment, probed from the filesystem. Read-only
  /// and best-effort: markers that do not exist simply go unreported.
  ///
  /// These are environments the *distribution or runtime* enforces, not
  /// ones we drive — we adapt to them (Chromium and Firefox do the same)
  /// rather than claiming to provide them.
  #[cfg(target_os = "linux")]
  fn linux_deployment(&self) -> DeploymentEnvironment {
    let mut env = DeploymentEnvironment::unknown();

    // MAC: check the securityfs labels. SELinux and AppArmor can both be
    // compiled in; we report the one actually enforcing this process.
    if Path::new("/sys/fs/selinux/enforce").exists() {
      env.mac = Some(MacPolicy::Selinux);
    } else if Path::new("/sys/kernel/security/apparmor/profiles").exists()
      || Path::new("/sys/module/apparmor/parameters/enabled").exists()
    {
      env.mac = Some(MacPolicy::Apparmor);
    }

    // Packaging: marker files/dirs the runtimes place in the container.
    if Path::new("/.flatpak-info").exists() || Path::new("/app/bin").exists() {
      env.packaging = Some(Packaging::Flatpak);
    } else if Path::new("/run/snapd").exists() || Path::new("/snap").exists() {
      env.packaging = Some(Packaging::Snap);
    } else if is_appimage() {
      env.packaging = Some(Packaging::AppImage);
    } else if container_marker_present() {
      env.packaging = Some(Packaging::Container);
      env.containerized = true;
    }

    env
  }

  pub fn freebsd() -> Self {
    Self {
      os: "freebsd",
      // TODO: drive Capsicum (cap_enter + cap_rights_limit) or a jail.
      // Not yet enforced, so we report no sandbox rather than overstate.
      sandbox: None,
      // gaol's FreeBSD backend cannot enforce Servo's profile (no rights
      // transfer at spawn; Servo's file-access operations are all
      // unsupported there), so there is no containment to mirror.
      engine_sandbox: None,
      spawn: ProcessSpawnSupport {
        reduced_privilege_spawn: true,
        confine_at_spawn: false,
      },
    }
  }

  pub fn netbsd() -> Self {
    Self {
      os: "netbsd",
      // TODO: no pledge(2) on NetBSD (OpenBSD-originated). rlimits and
      // systrace are the available tools; not yet driven.
      sandbox: None,
      // gaol ships no backend for this OS, so Servo's machinery has
      // nothing to drive here — no containment to mirror.
      engine_sandbox: None,
      spawn: ProcessSpawnSupport {
        reduced_privilege_spawn: true,
        confine_at_spawn: false,
      },
    }
  }

  pub fn openbsd() -> Self {
    Self {
      os: "openbsd",
      // TODO: drive pledge(2) + unveil(2). Violating a pledge is an
      // uncatchable SIGABRT, so the promise set must be right before
      // the first pledge() call — it can only be reduced afterwards.
      // This constructor is untested on a real OpenBSD target: rustup
      // does not distribute the std on stable.
      sandbox: None,
      // gaol ships no backend for this OS, so Servo's machinery has
      // nothing to drive here — no containment to mirror.
      engine_sandbox: None,
      spawn: ProcessSpawnSupport {
        reduced_privilege_spawn: true,
        confine_at_spawn: false,
      },
    }
  }

  pub fn redox() -> Self {
    Self {
      os: "redox",
      // Redox containment is capability-based at the kernel level; the
      // driving code is not written yet.
      sandbox: None,
      // gaol ships no backend for Redox either, and its kernel capability
      // model differs from Unix entirely — any containment here would need
      // its own design pass before any work.
      engine_sandbox: None,
      spawn: ProcessSpawnSupport {
        reduced_privilege_spawn: false,
        confine_at_spawn: false,
      },
    }
  }
}

impl Platform for UnixPlatform {
  fn name(&self) -> &'static str {
    self.os
  }

  fn sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    self.sandbox
  }

  fn engine_sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    self.engine_sandbox
  }

  fn process_spawn_support(&self) -> ProcessSpawnSupport {
    self.spawn
  }

  fn deployment_environment(&self) -> DeploymentEnvironment {
    // Only Linux has the MAC/packaging marker ecosystem; other Unix
    // members report nothing detected rather than guess.
    #[cfg(target_os = "linux")]
    {
      self.linux_deployment()
    }
    #[cfg(not(target_os = "linux"))]
    {
      let _ = self;
      DeploymentEnvironment::unknown()
    }
  }
}

/// AppImage detection: the runtime mounts the payload and sets
/// `APPIMAGE` in the environment of the launched process.
#[cfg(target_os = "linux")]
fn is_appimage() -> bool {
  std::env::var_os("APPIMAGE").is_some()
}

/// Container detection via the standard markers: `/run/.containerenv`
/// (Podman), `/.dockerenv` (Docker), or a cgroup mentioning a runtime.
#[cfg(target_os = "linux")]
fn container_marker_present() -> bool {
  if Path::new("/run/.containerenv").exists() || Path::new("/.dockerenv").exists() {
    return true;
  }
  // Fallback: read our own cgroup for a runtime identifier.
  std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|cgroup| cgroup_indicates_container(&cgroup))
}

/// Pure parsing half of container detection, so the identifier matching can
/// be tested without depending on the host's cgroup layout.
#[cfg(target_os = "linux")]
fn cgroup_indicates_container(cgroup: &str) -> bool {
  cgroup.contains("docker") || cgroup.contains("podman") || cgroup.contains("kubepods") || cgroup.contains("libpod")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn linux_reports_seccomp_and_confinement() {
    let p = UnixPlatform::linux();
    assert_eq!(p.name(), "linux");
    assert_eq!(p.sandbox_primitive(), Some(SandboxPrimitive::SeccompNamespaces));
    // The engine axis names the same stack: Servo's gaol profiles drive
    // seccomp-bpf + namespaces for content processes on Linux.
    assert_eq!(p.engine_sandbox_primitive(), Some(SandboxPrimitive::SeccompNamespaces));
    assert!(p.process_spawn_support().confine_at_spawn);
  }

  /// FreeBSD must not claim a sandbox it cannot yet enforce.
  #[test]
  fn freebsd_reports_no_sandbox_yet() {
    let p = UnixPlatform::freebsd();
    assert_eq!(p.name(), "freebsd");
    assert_eq!(p.sandbox_primitive(), None);
    assert_eq!(p.engine_sandbox_primitive(), None);
    assert!(p.process_spawn_support().reduced_privilege_spawn);
    assert!(!p.process_spawn_support().confine_at_spawn);
  }

  /// NetBSD and OpenBSD report truthful names and no sandbox yet. The
  /// OpenBSD arm is exercised in unit tests on the host; the compiled
  /// OpenBSD target itself is never verified.
  #[test]
  fn bsd_variants_report_their_own_names() {
    for (p, name) in [(UnixPlatform::netbsd(), "netbsd"), (UnixPlatform::openbsd(), "openbsd")] {
      assert_eq!(p.name(), name);
      assert_eq!(p.sandbox_primitive(), None);
      assert_eq!(p.engine_sandbox_primitive(), None);
      assert!(p.process_spawn_support().reduced_privilege_spawn);
      assert!(!p.process_spawn_support().confine_at_spawn);
    }
  }

  #[test]
  fn redox_reports_minimal_support() {
    let p = UnixPlatform::redox();
    assert_eq!(p.name(), "redox");
    assert_eq!(p.sandbox_primitive(), None);
    assert_eq!(p.engine_sandbox_primitive(), None);
    assert!(!p.process_spawn_support().reduced_privilege_spawn);
  }

  /// The deployment probe must never panic and must report something
  /// coherent: either nothing detected, or at least one marker.
  #[test]
  fn deployment_environment_is_coherent() {
    let env = UnixPlatform::linux().deployment_environment();
    // Coherence: containerized implies a packaging marker.
    assert!(!env.containerized || env.packaging.is_some());
    // MAC and packaging are independent axes; at most one MAC policy.
    // (Type system already enforces Option<MacPolicy>; pin the shape.)
    let _ = env.mac;
  }

  /// Non-Linux Unix members must report nothing detected rather than
  /// guess at Linux markers.
  #[test]
  fn non_linux_unix_reports_unknown_deployment() {
    #[cfg(not(target_os = "linux"))]
    {
      let env = UnixPlatform::freebsd().deployment_environment();
      assert!(env.is_unknown());
    }
    #[cfg(target_os = "linux")]
    {
      // On Linux the probe runs against real markers; coherence is
      // checked by deployment_environment_is_coherent instead.
      let _ = UnixPlatform::freebsd;
    }
  }

  /// Pure cgroup matching: known runtimes match, ordinary cgroups do not.
  #[cfg(target_os = "linux")]
  #[test]
  fn cgroup_matching_covers_known_runtimes() {
    assert!(cgroup_indicates_container("0::/docker/abc123\n0::/podman/def456"));
    assert!(cgroup_indicates_container("12:pids:/kubepods/besteffort/pod1234"));
    assert!(cgroup_indicates_container("0::/libpod-abc"));
    assert!(!cgroup_indicates_container("0::/user.slice/user-1000.slice"));
    assert!(!cgroup_indicates_container(""));
  }
}
