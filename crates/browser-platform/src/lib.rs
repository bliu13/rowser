//! OS-specific capabilities behind one small, auditable interface.
//!
//! # Organization
//!
//! This crate separates two orthogonal axes:
//!
//! - **Operating system** — `os/<name>.rs`, one file per OS
//!   (`os/unix.rs`, `os/darwin.rs`, `os/windows.rs`), selected by the flat
//!   `#[cfg]` table in this file.
//! - **Instruction set** — the `arch` module, one submodule per ISA
//!   (`arch/x86_64.rs`, `arch/aarch64.rs`, `arch/riscv64.rs` as they are
//!   needed). Architecture facts are CPU properties (cache lines, atomic
//!   widths, feature detection); they never mix into OS modules.
//!
//! The rule for auditing: anything OS- or architecture-specific must be
//! importable by reading exactly one module. Generic logic never contains
//! `cfg(target_os)` or `cfg(target_arch)` inline — it calls a trait method
//! and lets this layer decide.
//!
//! This mirrors the pattern used by Servo (`ports/servoshell/platform/` with
//! per-OS submodules) and by Chromium (`sandbox/` policies split per platform),
//! with one simplification: we use plain `#[cfg]` attributes instead of the
//! `cfg-if` macro, because the branches here are few and flat. Reach for
//! `cfg-if` only when branch structure grows nested.
//!
//! # Adding an OS
//!
//! 1. Create `os/<name>.rs` implementing [`Platform`] (or re-exporting a
//!    close relative's implementation when the OS is a close relative, e.g.
//!    PureDarwin reuses the macOS module).
//! 2. Add one `#[cfg]` selector below.
//! 3. Nothing else in the workspace changes.
//!
//! Unsupported OSes compile to [`Unsupported`], which reports honestly at
//! runtime instead of failing to build on machines we have not tested.

mod arch;
mod os;

#[cfg(any(
  target_os = "linux",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "redox"
))]
pub use os::unix::UnixPlatform;

#[cfg(target_os = "macos")]
pub use os::darwin::DarwinPlatform;

#[cfg(target_os = "windows")]
pub use os::windows::WindowsPlatform;

/// Capabilities that vary by operating system.
///
/// Deliberately tiny. Every method must be trivially explainable in a review;
/// if an implementation needs more than a screen of code, it belongs in a
/// dedicated crate with its own tests, not here.
pub trait Platform {
  /// Canonical name of the OS this implementation targets, e.g. `"linux"`.
  fn name(&self) -> &'static str;

  /// The kernel-enforced sandbox primitive available for content processes.
  ///
  /// Returning `None` means no sandbox is available; callers must treat the
  /// session as uncontained and surface that to the user rather than
  /// silently proceeding.
  fn sandbox_primitive(&self) -> Option<SandboxPrimitive>;

  /// The kernel containment primitive the *engine's* content-process machinery
  /// can drive on this OS — Servo's gaol-backed kernel sandbox on x86-64
  /// Linux, its Seatbelt profile on x86-64 macOS; elsewhere the engine has
  /// nothing to contain with and content would run unsandboxed. The ISA axis
  /// narrows this further — see [`engine_sandbox_support`].
  ///
  /// This mirrors Servo's support matrix, not ours: it answers what the
  /// engine *could* be contained with once content runs in its own process,
  /// which is why it differs from [`Platform::sandbox_primitive`] (what we
  /// drive ourselves). Combined with the ISA axis by
  /// [`engine_sandbox_support`]. Like every method here, it reports
  /// availability — never an enforced session; enforcement is a separate
  /// gated decision (`browser_sandbox::content_confinement` combines this
  /// answer with the user's toggle).
  fn engine_sandbox_primitive(&self) -> Option<SandboxPrimitive>;

  /// The mechanism for spawning a reduced-privilege content process.
  fn process_spawn_support(&self) -> ProcessSpawnSupport;

  /// The packaging/MAC environment this process is running in.
  ///
  /// Default: nothing detected. OS modules override where they have a
  /// reliable detection path (Linux: MAC + container markers).
  fn deployment_environment(&self) -> DeploymentEnvironment {
    DeploymentEnvironment::unknown()
  }
}

/// Kernel sandboxing mechanisms we know how to drive.
///
/// Variants may be declared before the driving code exists: a platform module
/// must never report `Some(...)` until it can actually enforce the mechanism,
/// so unused variants today are forward declarations, not overstatements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxPrimitive {
  /// seccomp-bpf syscall filter plus namespaces (Linux).
  SeccompNamespaces,
  /// Landlock access control (Linux, additive to seccomp).
  Landlock,
  /// Seatbelt / App Sandbox (macOS).
  Seatbelt,
  /// AppContainer (Windows).
  ///
  /// Not driven; see `os/windows.rs`. Servo's content-process machinery has
  /// no Windows profile at all, so neither axis reports it today.
  AppContainer,
  /// Capsicum capability mode: `cap_enter(2)` restricts the process to
  /// operations on explicitly granted descriptors (`cap_rights_limit(2)`),
  /// cutting off global namespaces. FreeBSD.
  ///
  /// Not yet driven; see `os/unix.rs`.
  Capsicum,
  /// pledge(2): an irreversible allowlist of syscall classes (`stdio`,
  /// `rpath`, `inet`, ...) that can only be reduced, never regained.
  /// OpenBSD 5.9+.
  ///
  /// Not yet driven; see `os/unix.rs`. OpenBSD source support is untested:
  /// rustup does not distribute the target on stable, so it is never
  /// compile-verified.
  Pledge,
  /// unveil(2): per-path filesystem visibility, designed to pair with
  /// pledge(2). OpenBSD.
  ///
  /// Not yet driven; see `os/unix.rs`. Untested like `Pledge`.
  Unveil,
}

/// What the OS gives us for launching a restricted child process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessSpawnSupport {
  /// Whether a child can be started with reduced privileges directly.
  pub reduced_privilege_spawn: bool,
  /// Whether the child can be confined immediately at spawn (before any
  /// user code runs) rather than after a handshake.
  pub confine_at_spawn: bool,
}

/// Packaging/distribution environment rowser is running inside.
///
/// Orthogonal to [`SandboxPrimitive`]: the kernel primitive is something we
/// drive ourselves; these are enforced by the *distribution or runtime* we
/// were packaged into. We detect and report them (Chromium and Firefox both
/// adapt to their packaging environment) but never claim to enforce them.
///
/// Detection is best-effort and environment-probed; an empty report means
/// "no known environment detected", not "no environment exists".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeploymentEnvironment {
  /// Mandatory access control profile active on Linux.
  pub mac: Option<MacPolicy>,
  /// Package/runtime environment rowser was launched from.
  pub packaging: Option<Packaging>,
  /// Whether we are running inside a container (namespace-isolated).
  pub containerized: bool,
}

impl DeploymentEnvironment {
  /// An empty environment: nothing detected.
  pub const fn unknown() -> Self {
    Self {
      mac: None,
      packaging: None,
      containerized: false,
    }
  }

  /// Whether anything at all was detected.
  pub const fn is_unknown(&self) -> bool {
    self.mac.is_none() && self.packaging.is_none() && !self.containerized
  }
}

/// Linux mandatory access control policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacPolicy {
  /// SELinux (Fedora, RHEL, Alpine-with-grsec-style deployments).
  Selinux,
  /// AppArmor (Debian, Ubuntu, SUSE).
  Apparmor,
  /// Smack (Tizen and a few embedded deployments).
  Smack,
}

/// Package/runtime environment rowser was launched from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packaging {
  /// Flatpak (xdg-desktop-portal sandbox, per-app policy).
  Flatpak,
  /// Snap (classic confinement is weak; strict confinement is a real
  /// sandbox with its own apparmor profile and interface policy).
  Snap,
  /// AppImage. **Not** a confinement technology — a portable archive
  /// format. Reported so diagnostics do not mistake it for a sandbox.
  AppImage,
  /// Container runtime (Docker, Podman, or any OCI runtime).
  Container,
}

/// Fallback for operating systems we have not implemented yet.
///
/// Reports `None` on both containment axes (self-driven and engine) and no
/// reduced-privilege spawn, so the broker fails closed and the user sees an
/// honest "uncontained" state.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unsupported;

impl Platform for Unsupported {
  fn name(&self) -> &'static str {
    "unsupported"
  }

  fn sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    None
  }

  fn engine_sandbox_primitive(&self) -> Option<SandboxPrimitive> {
    None
  }

  fn process_spawn_support(&self) -> ProcessSpawnSupport {
    ProcessSpawnSupport {
      reduced_privilege_spawn: false,
      confine_at_spawn: false,
    }
  }
}

/// Whether engine-side content-process containment can be driven on this
/// OS+ISA combination — Servo's support matrix, mirrored honestly.
///
/// The two axes stay separate until here: the OS axis is the selected
/// [`Platform`]'s [`Platform::engine_sandbox_primitive`], the ISA axis is the
/// `arch` module's `engine_sandbox_supported`. Where either says no —
/// Windows, the BSDs, Redox, RISC-V, and every non-x86-64 ISA (aarch64
/// included) — the answer is `None` and the caller reports no containment
/// rather than claiming some.
///
/// This is *availability*, not enforcement: it answers "could Servo's
/// machinery confine content here if it ran in its own process?".
/// Enforcement is a separate gated decision: `browser_sandbox::content_confinement`
/// ANDs this answer with the `sandbox.os_policy` toggle, and the engine
/// applies it only where content really runs in its own process; reports
/// must never blur those lines (hard rule: never claim a security capability
/// that is not enforced).
pub fn engine_sandbox_support() -> Option<SandboxPrimitive> {
  platform()
    .engine_sandbox_primitive()
    .filter(|_| arch::engine_sandbox_supported())
}

/// The platform implementation for the OS being compiled for.
///
/// Every selector below is one line and reads like a table; the implementations
/// live in `os/`.
#[cfg(target_os = "linux")]
pub fn platform() -> UnixPlatform {
  UnixPlatform::linux()
}

#[cfg(target_os = "freebsd")]
pub fn platform() -> UnixPlatform {
  UnixPlatform::freebsd()
}

#[cfg(target_os = "netbsd")]
pub fn platform() -> UnixPlatform {
  UnixPlatform::netbsd()
}

// OpenBSD selector. Present for source compatibility, but the target is not
// compile-verified: rustup does not distribute `*-unknown-openbsd` std on
// stable (Tier-3), and `-Z build-std` is nightly, which the stable-only rule
// forbids.
#[cfg(target_os = "openbsd")]
pub fn platform() -> UnixPlatform {
  UnixPlatform::openbsd()
}

#[cfg(target_os = "redox")]
pub fn platform() -> UnixPlatform {
  UnixPlatform::redox()
}

#[cfg(target_os = "macos")]
pub fn platform() -> os::darwin::DarwinPlatform {
  os::darwin::DarwinPlatform
}

// Windows is deliberately NOT emulated in CI. GitHub Actions runs the
// Windows matrix rows on real `windows-latest` runners, so the code is
// compiled natively for `*-pc-windows-msvc` (a Tier 1 target with host
// tools). Wine would only ever add an *execution* layer on top of a build
// that already runs natively, and it cannot validate Windows containment
// anyway: AppContainer is enforced by the Windows kernel, which Wine does
// not implement. Running here would prove less than the native build does.
#[cfg(target_os = "windows")]
pub fn platform() -> os::windows::WindowsPlatform {
  os::windows::WindowsPlatform
}

/// Compile-time answer to "what OS are we on", for tests and diagnostics.
pub const fn current_os_name() -> &'static str {
  #[cfg(target_os = "linux")]
  {
    "linux"
  }
  #[cfg(target_os = "macos")]
  {
    "macos"
  }
  #[cfg(target_os = "windows")]
  {
    "windows"
  }
  #[cfg(target_os = "freebsd")]
  {
    "freebsd"
  }
  #[cfg(target_os = "openbsd")]
  {
    "openbsd"
  }
  #[cfg(target_os = "netbsd")]
  {
    "netbsd"
  }
  #[cfg(target_os = "redox")]
  {
    "redox"
  }
  #[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "redox"
  )))]
  {
    "other"
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;

  /// The selected platform must name itself consistently with the cfg table.
  #[test]
  fn selected_platform_matches_compile_time_os() {
    let p = platform();
    // Unsupported reports "unsupported"; everything else must agree with
    // current_os_name(), which is derived from the same cfg conditions.
    if p.name() != "unsupported" {
      assert_eq!(p.name(), current_os_name());
    }
  }

  #[test]
  fn unsupported_fails_closed() {
    let u = Unsupported;
    assert_eq!(u.sandbox_primitive(), None);
    assert_eq!(u.engine_sandbox_primitive(), None);
    assert!(!u.process_spawn_support().reduced_privilege_spawn);
    assert!(!u.process_spawn_support().confine_at_spawn);
  }

  /// The combined answer must be the product of the two axes, whatever they
  /// say on this host: the OS axis from the selected platform, the ISA axis
  /// from the arch module. No cfg mixes the axes — the combination is plain
  /// code over both facts.
  #[test]
  fn engine_support_is_the_product_of_both_axes() {
    let os_axis = platform().engine_sandbox_primitive();
    let isa_axis = arch::engine_sandbox_supported();
    assert_eq!(engine_sandbox_support(), os_axis.filter(|_| isa_axis));
  }

  /// Linux's OS axis names the seccomp+namespaces stack (the ISA axis is
  /// pinned separately in `arch`'s tests; this one never looks at it).
  #[cfg(target_os = "linux")]
  #[test]
  fn linux_engine_axis_is_seccomp_namespaces() {
    assert_eq!(
      platform().engine_sandbox_primitive(),
      Some(SandboxPrimitive::SeccompNamespaces)
    );
  }

  /// macOS's OS axis names Seatbelt — even though `sandbox_primitive`
  /// (what we drive ourselves) is `None` there: the two questions are
  /// different, and both answers must stay distinct.
  #[cfg(target_os = "macos")]
  #[test]
  fn macos_engine_axis_is_seatbelt() {
    let p = platform();
    assert_eq!(p.sandbox_primitive(), None);
    assert_eq!(p.engine_sandbox_primitive(), Some(SandboxPrimitive::Seatbelt));
  }

  /// Linux must select seccomp; this pins the selector table.
  #[cfg(target_os = "linux")]
  #[test]
  fn linux_selects_seccomp() {
    let p = platform();
    assert_eq!(p.name(), "linux");
    assert!(p.sandbox_primitive().is_some());
  }

  /// BSDs and Redox currently share the Unix module but must still report
  /// distinct names so diagnostics are truthful.
  #[cfg(any(
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "redox"
  ))]
  #[test]
  fn bsd_family_reports_its_own_name() {
    let p = platform();
    assert_ne!(p.name(), "unsupported");
    assert_eq!(p.name(), current_os_name());
  }

  /// Every Unix family member must expose the same trait surface, with
  /// sandbox availability differing only where documented.
  #[test]
  fn unix_family_members_agree_on_interface() {
    let linux = UnixPlatform::linux();
    let freebsd = UnixPlatform::freebsd();
    let netbsd = UnixPlatform::netbsd();
    let openbsd = UnixPlatform::openbsd();
    let redox = UnixPlatform::redox();
    assert_ne!(linux.name(), freebsd.name());
    assert_ne!(freebsd.name(), netbsd.name());
    assert_ne!(netbsd.name(), openbsd.name());
    assert_ne!(openbsd.name(), redox.name());
    assert!(linux.sandbox_primitive().is_some());
    // BSDs and Redox declare no sandbox until the driving code exists.
    assert_eq!(freebsd.sandbox_primitive(), None);
    assert_eq!(netbsd.sandbox_primitive(), None);
    assert_eq!(openbsd.sandbox_primitive(), None);
    assert_eq!(redox.sandbox_primitive(), None);
  }

  /// The unsupported fallback is always compilable, on any OS.
  #[test]
  fn unsupported_is_available_everywhere() {
    let u = Unsupported;
    assert_eq!(u.name(), "unsupported");
  }

  /// The `Platform` trait's default `deployment_environment` reports
  /// nothing detected: a platform that does not override it must fail
  /// closed, never guess. Also pins `is_unknown` for the empty env —
  /// the only honest value on an OS without a detection path.
  #[test]
  fn default_deployment_environment_reports_unknown() {
    // `Unsupported` does not override the default method, so this covers
    // the trait default itself (lines that OS modules never reach).
    let env = Unsupported.deployment_environment();
    assert!(env.is_unknown());
    assert!(env.mac.is_none());
    assert!(env.packaging.is_none());
    assert!(!env.containerized);
  }
}
