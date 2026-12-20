//! Unix-family platform implementations: Linux, FreeBSD, NetBSD, OpenBSD,
//! Redox.
//!
//! These share the `Platform` interface but differ in what the kernel offers:
//!
//! - **Linux** — seccomp-bpf + namespaces (driven: reported via
//!   `SeccompNamespaces`). Landlock is a forward-declared primitive only;
//!   the engine axis mirrors Servo's gaol-backed kernel sandbox on x86-64
//!   Linux — aarch64 Linux is excluded by the ISA axis.
//! - **FreeBSD** — Capsicum (`cap_enter(2)` / `cap_rights_limit(2)`) places a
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
  /// Whether the engine containment chain named by `engine_sandbox` can be
  /// safely activated on this OS (see `Platform::engine_sandbox_activatable`).
  /// Distinct from availability: the primitive may exist while activating it
  /// here is known to break content processes.
  engine_activatable: bool,
  spawn: ProcessSpawnSupport,
}

impl UnixPlatform {
  pub fn linux() -> Self {
    Self {
      os: "linux",
      // seccomp-bpf + namespaces are the established containment stack.
      // Landlock is additive to them but forward-declared only — no code
      // detects or drives it (see `SandboxPrimitive::Landlock`).
      sandbox: Some(SandboxPrimitive::SeccompNamespaces),
      // Servo's content-process machinery drives the same stack via its
      // gaol profiles on x86-64 Linux; the ISA axis answers "no" for
      // aarch64 and RISC-V Linux, so neither gets engine containment.
      engine_sandbox: Some(SandboxPrimitive::SeccompNamespaces),
      // ...but activating that chain here is known to break content, so
      // availability stands while activation is declined (ADR-0001,
      // revision history): the gaol fork chain wedges its intermediate when
      // spawned from a GL-active multithreaded parent, and the content
      // seccomp profile omits `prlimit64` (x86_64 syscall 302), so content
      // is SIGSYS-killed by its own filter after the IPC handshake.
      engine_activatable: false,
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
    deployment_from_markers(
      |path| Path::new(path).exists(),
      // AppImage detection: the runtime mounts the payload and sets
      // `APPIMAGE` in the environment of the launched process.
      std::env::var_os("APPIMAGE").is_some(),
      || std::fs::read_to_string("/proc/self/cgroup").ok(),
    )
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
      engine_activatable: false, // nothing to activate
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
      engine_activatable: false, // nothing to activate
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
      engine_activatable: false, // nothing to activate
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
      engine_activatable: false, // nothing to activate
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

  fn engine_sandbox_activatable(&self) -> bool {
    self.engine_activatable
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

/// Deployment environment derived from a marker oracle instead of the host
/// filesystem, so every branch is testable without depending on the machine
/// the tests run on. `exists` answers path presence; `appimage` reports the
/// `APPIMAGE` environment variable; `read_cgroup` supplies this process's
/// cgroup content, consulted only when no packaging marker matched.
#[cfg(target_os = "linux")]
fn deployment_from_markers(
  exists: impl Fn(&str) -> bool,
  appimage: bool,
  read_cgroup: impl Fn() -> Option<String>,
) -> DeploymentEnvironment {
  let mut env = DeploymentEnvironment::unknown();

  // MAC: probe the securityfs/kernel markers for which MAC subsystem is
  // active on this system. SELinux and AppArmor can both be compiled in;
  // a present marker reports that policy — system-level presence, not a
  // per-process confinement check (DeploymentEnvironment documents the
  // best-effort caveat).
  if exists("/sys/fs/selinux/enforce") {
    env.mac = Some(MacPolicy::Selinux);
  } else if exists("/sys/kernel/security/apparmor/profiles") || exists("/sys/module/apparmor/parameters/enabled") {
    env.mac = Some(MacPolicy::Apparmor);
  }

  // Packaging: marker files/dirs the runtimes place in the container.
  if exists("/.flatpak-info") || exists("/app/bin") {
    env.packaging = Some(Packaging::Flatpak);
  } else if exists("/run/snapd") || exists("/snap") {
    env.packaging = Some(Packaging::Snap);
  } else if appimage {
    env.packaging = Some(Packaging::AppImage);
  } else if container_runtime_detected(&exists, read_cgroup) {
    env.packaging = Some(Packaging::Container);
    env.containerized = true;
  }

  env
}

/// Container-runtime detection: the marker files Podman and Docker place,
/// or this process's cgroup naming a runtime.
#[cfg(target_os = "linux")]
fn container_runtime_detected(exists: &impl Fn(&str) -> bool, read_cgroup: impl Fn() -> Option<String>) -> bool {
  exists("/run/.containerenv")
    || exists("/.dockerenv")
    || read_cgroup().is_some_and(|cg| cgroup_indicates_container(&cg))
}

/// Pure parsing half of container detection, so the identifier matching can
/// be tested without depending on the host's cgroup layout.
#[cfg(target_os = "linux")]
fn cgroup_indicates_container(cgroup: &str) -> bool {
  cgroup.contains("docker") || cgroup.contains("podman") || cgroup.contains("kubepods") || cgroup.contains("libpod")
}

#[cfg(test)]
#[path = "../tests/os/unix.rs"]
mod tests;
