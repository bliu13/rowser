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
//!   (`arch/x86_64.rs`, `arch/aarch64.rs`, `arch/riscv64.rs`). Architecture
//!   facts are CPU properties (cache lines, atomic widths, feature
//!   detection); they never mix into OS modules.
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
//! Create the module in `os/`, gate it in `os.rs`, and add its selector to
//! the flat table below. The full procedure — `Platform` requirements, the
//! negated-list update, verification — lives in
//! `docs/how-to/add-an-operating-system.md`.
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

  /// Whether the engine's content-containment chain can be safely
  /// *activated* on this OS.
  ///
  /// [`Platform::engine_sandbox_primitive`] answers what exists
  /// (availability); this answers whether switching it on here actually
  /// works — a separate question with its own evidence base, and one the
  /// two axes can answer differently. Only meaningful where the
  /// availability answer is `Some`; where there is nothing to contain
  /// with, the honest answer is no.
  ///
  /// Consumers must keep the two apart: a platform may offer a primitive
  /// while declining to activate it — x86-64 Linux today, whose gaol chain
  /// deterministically kills content processes (evidence in ADR-0001's
  /// revision history). [`crate::engine_sandbox_activatable`] is the root
  /// accessor; `browser_sandbox::content_confinement` combines this answer
  /// with availability and the user's toggle.
  fn engine_sandbox_activatable(&self) -> bool;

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
  ///
  /// Not yet driven; see `os/unix.rs`.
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

  fn engine_sandbox_activatable(&self) -> bool {
    // No primitive to activate; fails closed like every other answer here.
    false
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

/// Whether the engine's content-containment chain can be safely activated
/// on this OS — the second, separate question behind
/// [`engine_sandbox_support`].
///
/// Availability says what Servo's matrix offers here; activation says
/// whether switching it on actually works. The two diverge on x86-64
/// Linux, where the gaol chain is known to kill content deterministically
/// (mechanism documented in `os/unix.rs`; evidence in ADR-0001's revision
/// history), so availability stands while activation is declined. Only
/// meaningful where [`engine_sandbox_support`] answers `Some`; enforcement
/// combines this answer with availability and the toggle in
/// `browser_sandbox::content_confinement`.
pub fn engine_sandbox_activatable() -> bool {
  platform().engine_sandbox_activatable()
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

// Windows CI runs natively on `windows-latest`, no Wine layer; rationale
// in `os::windows`.
#[cfg(target_os = "windows")]
pub fn platform() -> os::windows::WindowsPlatform {
  os::windows::WindowsPlatform
}

// Fallback selector for OSes the table above does not name: it compiles to
// [`Unsupported`], which reports honestly at runtime instead of failing to
// build on machines we have not tested (the module doc's promise; the
// fail-closed row in docs/explanation/safety-model.md). The negated list
// must stay in sync with every selector above — and with the fallback arm
// of `current_os_name` below.
#[cfg(not(any(
  target_os = "linux",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "redox",
  target_os = "macos",
  target_os = "windows"
)))]
pub fn platform() -> Unsupported {
  Unsupported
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
mod tests;
