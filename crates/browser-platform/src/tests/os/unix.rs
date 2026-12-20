use super::*;

#[test]
fn linux_reports_seccomp_and_confinement() {
  let p = UnixPlatform::linux();
  assert_eq!(p.name(), "linux");
  assert_eq!(p.sandbox_primitive(), Some(SandboxPrimitive::SeccompNamespaces));
  // The engine axis names the same stack: Servo's gaol profiles drive
  // seccomp-bpf + namespaces for content processes on Linux.
  assert_eq!(p.engine_sandbox_primitive(), Some(SandboxPrimitive::SeccompNamespaces));
  // ...while activation is declined: the gaol chain is known to kill
  // content deterministically on this OS (mechanism and evidence: see
  // `UnixPlatform::linux`'s comment; ADR-0001 revision history).
  // Availability and activatability are separate facts — pin the
  // divergence, so a future change to either must be deliberate in both
  // places.
  assert!(!p.engine_sandbox_activatable());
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
    assert!(!p.engine_sandbox_activatable()); // nothing to activate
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

/// Marker-oracle probe: drives the deployment probe's branches without
/// touching the host filesystem, so coverage does not depend on where the
/// tests run.
#[cfg(target_os = "linux")]
fn probe(markers: &[&str], appimage: bool, cgroup: Option<&str>) -> DeploymentEnvironment {
  deployment_from_markers(|path| markers.contains(&path), appimage, || cgroup.map(str::to_string))
}

/// Every MAC branch: each marker alone reports its policy, and SELinux wins
/// when both subsystems are present.
#[cfg(target_os = "linux")]
#[test]
fn mac_probe_reports_each_policy_and_precedence() {
  assert_eq!(
    probe(&["/sys/fs/selinux/enforce"], false, None).mac,
    Some(MacPolicy::Selinux)
  );
  assert_eq!(
    probe(&["/sys/kernel/security/apparmor/profiles"], false, None).mac,
    Some(MacPolicy::Apparmor)
  );
  assert_eq!(
    probe(&["/sys/module/apparmor/parameters/enabled"], false, None).mac,
    Some(MacPolicy::Apparmor)
  );
  // Both compiled in: the selinux marker is checked first.
  let both = ["/sys/fs/selinux/enforce", "/sys/kernel/security/apparmor/profiles"];
  assert_eq!(probe(&both, false, None).mac, Some(MacPolicy::Selinux));
}

/// Every packaging branch in isolation: each marker set alone reports its
/// environment, and only the container branch sets `containerized`.
#[cfg(target_os = "linux")]
#[test]
fn packaging_probe_reports_each_environment() {
  assert_eq!(
    probe(&["/.flatpak-info"], false, None).packaging,
    Some(Packaging::Flatpak)
  );
  assert_eq!(probe(&["/app/bin"], false, None).packaging, Some(Packaging::Flatpak));
  assert_eq!(probe(&["/run/snapd"], false, None).packaging, Some(Packaging::Snap));
  assert_eq!(probe(&["/snap"], false, None).packaging, Some(Packaging::Snap));

  // AppImage: the runtime's env var, with no file markers.
  let appimage = probe(&[], true, None);
  assert_eq!(appimage.packaging, Some(Packaging::AppImage));
  assert!(!appimage.containerized, "an AppImage is a format, not a sandbox");

  // Container: either marker file, or a runtime named in the cgroup.
  let podman = probe(&["/run/.containerenv"], false, None);
  assert_eq!(podman.packaging, Some(Packaging::Container));
  assert!(podman.containerized);
  assert_eq!(
    probe(&["/.dockerenv"], false, None).packaging,
    Some(Packaging::Container)
  );
  let cgroup = probe(&[], false, Some("12:pids:/kubepods/besteffort/pod1234"));
  assert_eq!(cgroup.packaging, Some(Packaging::Container));
  assert!(cgroup.containerized);
}

/// The packaging chain is checked in order: flatpak over snap over
/// appimage over container.
#[cfg(target_os = "linux")]
#[test]
fn packaging_markers_are_checked_in_order() {
  // Everything present at once: flatpak is the first match.
  let everything = ["/.flatpak-info", "/run/snapd", "/snap", "/run/.containerenv"];
  assert_eq!(
    probe(&everything, true, Some("0::/docker/x")).packaging,
    Some(Packaging::Flatpak)
  );
  // Without flatpak: snap wins over appimage and container.
  assert_eq!(
    probe(&["/run/snapd", "/run/.containerenv"], true, None).packaging,
    Some(Packaging::Snap)
  );
  // Without snap either: the APPIMAGE env var beats the container markers.
  assert_eq!(
    probe(&["/run/.containerenv"], true, None).packaging,
    Some(Packaging::AppImage)
  );
}

/// No markers at all: nothing is reported. An empty report means "no known
/// environment detected", never a guess — including when the cgroup was
/// readable but named no runtime.
#[cfg(target_os = "linux")]
#[test]
fn no_markers_reports_an_unknown_environment() {
  assert!(probe(&[], false, None).is_unknown());
  assert!(probe(&[], false, Some("0::/user.slice/user-1000.slice")).is_unknown());
}
