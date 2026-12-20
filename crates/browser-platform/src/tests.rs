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
  assert!(!u.engine_sandbox_activatable());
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

/// The root activation accessor is plain delegation to the selected
/// platform's own fact — no second combination lives here.
#[test]
fn activatable_follows_the_selected_platform() {
  assert_eq!(engine_sandbox_activatable(), platform().engine_sandbox_activatable());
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
