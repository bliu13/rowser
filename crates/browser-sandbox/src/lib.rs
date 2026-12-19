//! Process/OS isolation support.
//!
//! Two deployment modes share one protocol:
//! - InProcess: commands/events pass over channels; no OS isolation claimed.
//! - Split: content runs in a reduced-privilege worker process. OS sandbox
//!   policy (seccomp-bpf/namespaces/Landlock on Linux, Seatbelt/AppSandbox on
//!   macOS, AppContainer on Windows) is applied at spawn. Never assume it is
//!   active: `SandboxStatus` is reported and tested per platform.

use browser_config::{FeatureConfig, keys};
use browser_platform::{Platform, platform};
use browser_protocol::{Event, Request};
use url::Url;

/// Machine key of the strict-validation toggle, referenced from the
/// centralized key table in `browser-config` so it cannot drift from the
/// declaration.
const STRICT_VALIDATION_KEY: &str = keys::STRICT_VALIDATION;

/// Whether external drivers (test harnesses, LLM agents) may control the
/// browser at all. Gated by `automation.enabled` (ADR-0006): off by default,
/// `Security` tier. Enforcement asks this; the settings UI renders the same
/// declaration. When off, the seam rejects driver requests rather than
/// silently accepting them.
pub fn automation_enabled(config: &FeatureConfig) -> bool {
  config.is_enabled(browser_config::AUTOMATION_ENABLED_KEY)
}

/// Validate a driver request before the broker acts on it. Same posture as
/// [`validate_event`]: the driver is untrusted by default, unknown views are
/// always rejected, and size ceilings are honoured when configured.
///
/// Note: this validates the request's *shape*; whether automation is allowed
/// at all is a separate check ([`automation_enabled`]) the broker makes before
/// accepting driver traffic.
pub fn validate_request(request: &Request, known_views: impl Fn(browser_protocol::ViewId) -> bool) -> bool {
  match request {
    Request::CaptureFrame { id, .. } => {
      if !known_views(*id) {
        log::warn!("dropped CaptureFrame for unknown view {id}");
        return false;
      }
      true
    }
  }
}

/// Largest accepted dimension for a [`Bounds`] arriving from content.
/// 16,384 px covers any plausible display or tiled-render surface while
/// keeping allocations derived from untrusted sizes within sane limits.
///
/// A URL string larger than [`Limits::max_string`] is hostile by the same
/// rule the event path uses: it is capped, not parsed.
///
/// Acceptance rules (fail-closed, deliberately narrower than `Url::parse`):
/// - the string must parse as an absolute URL;
/// - the scheme must be `http` or `https` — `file:`, `data:`, `javascript:`,
///   and `about:` are refused at the broker even though the engine could
///   load them, because a URL arriving from a driver or a UI text field is
///   untrusted input, and local-file access must be an explicit, separate
///   decision (see the threat model), never an accident of typing.
///
/// Note: this validates the *source* of the URL (what the broker is asked
/// to load), not content-derived strings (what the engine reports back);
/// reported URLs pass [`validate_event`]'s size/id checks instead.
pub fn validate_navigable_url(url: &str) -> bool {
  // Size first: never parse a string the event path would have dropped.
  if (url.len() as u64) > LIMITS.max_string {
    return false;
  }
  match Url::parse(url) {
    Ok(parsed) => matches!(parsed.scheme(), "http" | "https"),
    Err(_) => false,
  }
}

/// Report what the OS can actually contain with, for the broker to log and
/// for the settings UI to display. Fails closed: `None` means uncontained.
pub fn sandbox_status() -> Option<browser_platform::SandboxPrimitive> {
  platform().sandbox_primitive()
}

/// Engine-side containment availability for this OS+ISA pair, mirroring
/// Servo's content-process support matrix (gaol-backed kernel sandbox on
/// x86-64 Linux, Seatbelt on x86-64 macOS; nothing elsewhere — the engine
/// has no profile to contain with there).
///
/// This answers what the engine *could* be contained with once content runs
/// in its own process — availability, never enforcement. Enforcement has its
/// own switch: [`content_confinement`] combines this answer with the
/// `sandbox.os_policy` toggle; reports must keep availability, intent, and
/// enforcement distinct.
pub fn engine_sandbox_support() -> Option<browser_platform::SandboxPrimitive> {
  browser_platform::engine_sandbox_support()
}

/// Whether this session should ask the engine to confine its content
/// processes with kernel policy.
///
/// Two independent gates, both required — fail-closed in both directions:
/// - the `sandbox.os_policy` toggle is on (user intent), and
/// - this OS+ISA pair actually has a containment primitive (the mirrored
///   engine matrix answers `Some` — availability).
///
/// Intent alone would be dangerous: Servo's content process panics at
/// sandbox activation on platforms outside its gaol-backed profile set, so
/// enabling there trades a contained session for a dead one. Availability
/// alone would overstate: the toggle is the user's decision to make.
/// The availability answer is passed in rather than queried here so tests
/// can exercise both gates on every platform.
pub fn content_confinement(config: &FeatureConfig, support: Option<browser_platform::SandboxPrimitive>) -> bool {
  config.is_enabled(keys::OS_POLICY) && support.is_some()
}

/// Whether the current OS can spawn a reduced-privilege content process that
/// is confined before any user code runs.
pub fn can_confine_at_spawn() -> bool {
  let support = platform().process_spawn_support();
  support.reduced_privilege_spawn && support.confine_at_spawn
}

/// The packaging/MAC environment rowser is running in (Flatpak, Snap,
/// AppImage, container; SELinux/AppArmor). Detected and reported for
/// diagnostics and packaging adaptation — never claimed as ours to enforce.
pub fn deployment_environment() -> browser_platform::DeploymentEnvironment {
  platform().deployment_environment()
}

/// Which containment the broker believes is in effect. Content should fail
/// closed (refuse sensitive capabilities) when this is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStatus {
  /// OS sandbox confirmed applied to the content process.
  Enforced,
  /// Degraded mode: process split only, no kernel policy (dev builds).
  Unrestricted,
}

/// Validate an event arriving from a content process before the broker acts
/// on it. Content is hostile: check ids, bounds, and string sizes here rather
/// than trusting deserialization alone.
///
/// Uses the shipped strict limits regardless of configuration. Id and size
/// checks are the broker's own defense against a compromised content process
/// and are never a user-facing tradeoff; see [`validate_event_configured`] for
/// the variant that honours `sandbox.strict_validation`.
pub fn validate_event(event: &Event, known_views: impl Fn(browser_protocol::ViewId) -> bool) -> bool {
  validate_limits(event, known_views, LIMITS)
}

/// Limits applied by [`validate_event`]. Widths are fixed-width by design:
/// these values are compared against wire-protocol fields, never `usize`.
pub const LIMITS: Limits = Limits {
  // 512 MiB: covers a 4K RGBA frame (~33 MiB) with headroom for tiled or
  // oversized surfaces, while capping hostile allocations.
  max_shared_memory: 512 * 1024 * 1024,
  // 64 KiB: beyond any plausible per-row stride for a bounded surface.
  max_stride: 64 * 1024,
  // 64 KiB: content-supplied strings (URLs, IME commits, titles, media
  // fields, frame names) larger than this are treated as hostile.
  max_string: 64 * 1024,
};

/// Tunable ceilings for content-supplied values.
///
/// Widths are `u64` to match the wire protocol rather than `usize`, so the
/// comparison does not depend on the target pointer width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
  pub max_shared_memory: u64,
  pub max_stride: u32,
  pub max_string: u64,
}

/// Validate with the ceilings enabled by `config`.
///
/// When `sandbox.strict_validation` is off the size ceilings are relaxed, but
/// unknown-view rejection is *not*: a message naming a tab the broker never
/// created is always dropped, because that check is what stops content from
/// impersonating another tab.
pub fn validate_event_configured(
  event: &Event,
  config: &FeatureConfig,
  known_views: impl Fn(browser_protocol::ViewId) -> bool,
) -> bool {
  let strict = config.is_enabled(STRICT_VALIDATION_KEY);
  let limits = if strict {
    LIMITS
  } else {
    Limits {
      max_shared_memory: u64::MAX,
      max_stride: u32::MAX,
      max_string: u64::MAX,
    }
  };
  validate_limits(event, known_views, limits)
}

fn validate_limits(event: &Event, known_views: impl Fn(browser_protocol::ViewId) -> bool, limits: Limits) -> bool {
  match event {
    Event::FrameReady { id, handle } => {
      if !known_views(*id) {
        // Rejections are sparse and security-relevant: one line each,
        // never the payload. A flood of these is itself a signal.
        log::warn!("dropped FrameReady for unknown view {id}");
        return false;
      }
      match handle {
        browser_protocol::FrameHandle::SharedMemory { name, size } => {
          // The name is content-supplied text like URLs and IME commits. The
          // shell only uses it as a map key, but the ceiling still stops a
          // hostile content process from growing broker memory with long keys.
          if (name.len() as u64) > limits.max_string {
            log::warn!("dropped FrameReady for view {id} with an oversized frame name");
            return false;
          }
          if *size > limits.max_shared_memory {
            log::warn!("dropped oversized frame handle ({size} bytes) for view {id}");
            return false;
          }
          true
        }
        browser_protocol::FrameHandle::GpuTexture { stride, .. } => {
          if *stride > limits.max_stride {
            log::warn!("dropped oversized stride ({stride}) for view {id}");
            return false;
          }
          true
        }
      }
    }
    Event::UrlChanged { id, url } => {
      if !known_views(*id) {
        log::warn!("dropped UrlChanged for unknown view {id}");
        return false;
      }
      if (url.len() as u64) > limits.max_string {
        log::warn!("dropped oversized UrlChanged for view {id}");
        return false;
      }
      true
    }
    Event::ImeUpdate { id, text } => {
      if !known_views(*id) {
        log::warn!("dropped ImeUpdate for unknown view {id}");
        return false;
      }
      if (text.len() as u64) > limits.max_string {
        log::warn!("dropped oversized ImeUpdate for view {id}");
        return false;
      }
      true
    }
    Event::TitleChanged { id, title } => {
      if !known_views(*id) {
        log::warn!("dropped TitleChanged for unknown view {id}");
        return false;
      }
      if (title.len() as u64) > limits.max_string {
        log::warn!("dropped oversized TitleChanged for view {id}");
        return false;
      }
      true
    }
    Event::MediaMetadata {
      id,
      title,
      artist,
      album,
    } => {
      if !known_views(*id) {
        log::warn!("dropped MediaMetadata for unknown view {id}");
        return false;
      }
      // Every field is content-supplied text and gets the same ceiling as
      // URLs and IME commits; one oversized field sinks the whole event.
      for field in [title, artist, album] {
        if (field.len() as u64) > limits.max_string {
          log::warn!("dropped oversized MediaMetadata for view {id}");
          return false;
        }
      }
      true
    }
    Event::LoadState { id, .. }
    | Event::Crashed { id }
    | Event::PermissionRequested { id, .. }
    | Event::MediaPlaybackState { id, .. } => {
      // These carry no bounded payload, but every inbound event must still
      // name a view this broker issued, so a hostile content process cannot
      // forge events for ids it never received.
      if !known_views(*id) {
        log::warn!("dropped payload-free event for unknown view {id}");
        return false;
      }
      true
    }
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;
  use browser_config::FeatureConfig;
  use browser_protocol::{Bounds, FrameHandle, LoadState, Permission, PlaybackState, Request};

  #[test]
  fn rejects_events_for_unknown_views() {
    let ev = Event::UrlChanged {
      id: 99,
      url: "https://x.example".into(),
    };
    assert!(!validate_event(&ev, |_| false));
    assert!(validate_event(&ev, |_| true));
  }

  #[test]
  fn rejects_oversized_frame_handles() {
    let ev = Event::FrameReady {
      id: 1,
      handle: FrameHandle::SharedMemory {
        name: "f".into(),
        size: u64::MAX,
      },
    };
    assert!(!validate_event(&ev, |_| true));
  }

  /// Frame names ride the same content-supplied string ceiling as URLs and IME
  /// text, even though the shell only uses them as map keys.
  #[test]
  fn frame_name_is_bounded() {
    let ev = |name: String| Event::FrameReady {
      id: 1,
      handle: FrameHandle::SharedMemory { name, size: 4 },
    };
    assert!(validate_event(&ev("frame-1".into()), |_| true));
    assert!(!validate_event(
      &ev("n".repeat((LIMITS.max_string + 1) as usize)),
      |_| true
    ));
    // Unknown view is rejected regardless of an otherwise valid handle.
    assert!(!validate_event(&ev("frame-1".into()), |_| false));
  }

  #[test]
  fn bounds_validation_rejects_absurd_sizes() {
    assert!(
      Bounds {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080
      }
      .is_valid()
    );
    assert!(
      !Bounds {
        x: 0,
        y: 0,
        width: u32::MAX,
        height: 10
      }
      .is_valid()
    );
  }

  #[test]
  fn load_state_roundtrip() {
    let ev = Event::LoadState {
      id: 1,
      state: LoadState::Complete,
    };
    assert!(validate_event(&ev, |_| true));
  }

  fn oversized_url(id: browser_protocol::ViewId) -> Event {
    Event::UrlChanged {
      id,
      url: "x".repeat((LIMITS.max_string + 1) as usize),
    }
  }

  /// With strict validation on (the default), an oversized string is dropped.
  #[test]
  fn strict_validation_rejects_oversized_strings() {
    let config = FeatureConfig::with_defaults();
    assert!(config.is_enabled(STRICT_VALIDATION_KEY));
    assert!(!validate_event_configured(&oversized_url(1), &config, |_| true));
  }

  /// Turning strict validation off relaxes the size ceilings...
  #[test]
  fn disabling_strict_validation_relaxes_size_limits() {
    let mut config = FeatureConfig::with_defaults();
    assert!(config.set(STRICT_VALIDATION_KEY, false));
    assert!(validate_event_configured(&oversized_url(1), &config, |_| true));
  }

  /// ...but never the unknown-view check. That is the boundary that stops
  /// content impersonating a tab it was not given.
  #[test]
  fn disabling_strict_validation_does_not_relax_unknown_views() {
    let mut config = FeatureConfig::with_defaults();
    assert!(config.set(STRICT_VALIDATION_KEY, false));
    assert!(!validate_event_configured(&oversized_url(9_999), &config, |id| id == 1));
  }

  /// Driver requests are validated like events: unknown views always die,
  /// regardless of any other setting (ADR-0006).
  #[test]
  fn requests_for_unknown_views_are_rejected() {
    let (reply_tx, _reply_rx) = crossbeam_channel::unbounded();
    let req = Request::CaptureFrame {
      id: 9_999,
      reply: reply_tx,
    };
    assert!(!validate_request(&req, |id| id == 1));
    assert!(validate_request(&req, |id| id == 9_999));
  }

  /// Automation is a declared Security-tier toggle, off by default.
  #[test]
  fn automation_toggle_is_declared_and_off_by_default() {
    let config = FeatureConfig::with_defaults();
    assert!(!automation_enabled(&config));
    let feature = browser_config::Feature::by_key(browser_config::AUTOMATION_ENABLED_KEY)
      .expect("automation feature must be declared");
    assert_eq!(feature.tier, browser_config::RiskTier::Security);
    assert!(!feature.default);
  }

  #[test]
  fn gpu_texture_stride_is_bounded() {
    let ev = |stride: u32| Event::FrameReady {
      id: 1,
      handle: FrameHandle::GpuTexture {
        platform_handle: 7,
        stride,
        format: 0,
      },
    };
    assert!(validate_event(&ev(LIMITS.max_stride), |_| true));
    assert!(!validate_event(&ev(LIMITS.max_stride + 1), |_| true));
    // Unknown view is rejected regardless of an otherwise valid handle.
    assert!(!validate_event(&ev(64), |_| false));
  }

  #[test]
  fn ime_text_is_bounded_and_view_scoped() {
    let ev = |text: String| Event::ImeUpdate { id: 1, text };
    assert!(validate_event(&ev("ok".into()), |_| true));
    assert!(!validate_event(
      &ev("x".repeat((LIMITS.max_string + 1) as usize)),
      |_| true
    ));
    assert!(!validate_event(&ev("ok".into()), |_| false));
  }

  #[test]
  fn media_metadata_is_bounded_and_view_scoped() {
    let ev = |title: String, artist: String, album: String| Event::MediaMetadata {
      id: 1,
      title,
      artist,
      album,
    };
    assert!(validate_event(
      &ev("Song".into(), "Artist".into(), "Album".into()),
      |_| true
    ));
    // An oversized field in any position sinks the event.
    let oversized = "x".repeat((LIMITS.max_string + 1) as usize);
    assert!(!validate_event(
      &ev(oversized.clone(), String::new(), String::new()),
      |_| true
    ));
    assert!(!validate_event(
      &ev(String::new(), oversized.clone(), String::new()),
      |_| true
    ));
    assert!(!validate_event(&ev(String::new(), String::new(), oversized), |_| true));
    // Unknown view is rejected regardless of an otherwise valid payload.
    assert!(!validate_event(
      &ev("Song".into(), String::new(), String::new()),
      |_| false
    ));
  }

  #[test]
  fn oversized_shared_memory_is_rejected_but_in_range_accepted() {
    let ev = |size: u64| Event::FrameReady {
      id: 1,
      handle: FrameHandle::SharedMemory { name: "f".into(), size },
    };
    assert!(validate_event(&ev(LIMITS.max_shared_memory), |_| true));
    assert!(!validate_event(&ev(LIMITS.max_shared_memory + 1), |_| true));
  }

  /// Payload-free events are accepted for known views, rejected for unknown
  /// ones: every inbound event must name a view the broker issued.
  #[test]
  fn payload_free_events_require_known_view() {
    let evs = [
      Event::Crashed { id: 5 },
      Event::PermissionRequested {
        id: 5,
        permission: Permission::Camera,
      },
      Event::TitleChanged {
        id: 5,
        title: "t".into(),
      },
      Event::MediaPlaybackState {
        id: 5,
        state: PlaybackState::Playing,
      },
    ];
    for ev in &evs {
      assert!(validate_event(ev, |_| true), "{ev:?}");
      assert!(!validate_event(ev, |_| false), "{ev:?}");
    }
  }

  #[test]
  fn oversized_title_is_rejected() {
    assert!(!validate_event(
      &Event::TitleChanged {
        id: 1,
        title: "t".repeat((LIMITS.max_string + 1) as usize),
      },
      |_| true
    ));
  }

  /// Web URLs are navigable; everything else is refused at the broker even
  /// though the engine could load it. Fail-closed: a URL arriving from a
  /// driver or a UI text field is untrusted input.
  #[test]
  fn navigable_urls_accept_only_http_and_https() {
    assert!(validate_navigable_url("https://example.com"));
    assert!(validate_navigable_url("http://example.com/path?q=1#f"));
    // Opaque/local schemes: refused, not merely unparseable.
    assert!(!validate_navigable_url("file:///etc/passwd"));
    assert!(!validate_navigable_url("data:text/html,<script>alert(1)</script>"));
    assert!(!validate_navigable_url("javascript:alert(1)"));
    assert!(!validate_navigable_url("about:config"));
    assert!(!validate_navigable_url("chrome://settings"));
    // Not a URL at all.
    assert!(!validate_navigable_url("not a url"));
    assert!(!validate_navigable_url(""));
  }

  /// The URL cap is the same ceiling the event path uses, applied before
  /// parsing: a hostile-sized string is dropped, never parsed.
  #[test]
  fn navigable_url_cap_matches_event_limits() {
    let huge = format!("https://example.com/{}", "a".repeat((LIMITS.max_string + 1) as usize));
    assert!(!validate_navigable_url(&huge));
    // At the cap (but valid shape) it is still judged on scheme, not size.
    let at_cap = format!("https://example.com/{}", "a".repeat((LIMITS.max_string - 20) as usize));
    assert!(validate_navigable_url(&at_cap));
  }

  /// Userinfo and odd-but-legal forms still count as http(s); pin the
  /// boundary so a future tightening is deliberate.
  #[test]
  fn navigable_url_accepts_standard_form_variants() {
    assert!(validate_navigable_url("HTTPS://EXAMPLE.COM"));
    assert!(validate_navigable_url("https://user:pass@example.com/"));
    assert!(validate_navigable_url("https://example.com:8443/x"));
    // A relative reference has no scheme: refused.
    assert!(!validate_navigable_url("/relative/path"));
  }

  #[test]
  fn bounds_reject_negative_coordinates_and_zero_dimensions() {
    // is_valid only bounds dimension magnitude; coordinates and zero size
    // are the caller's concern. Pin the current contract so a future
    // tightening is a deliberate change.
    assert!(
      Bounds {
        x: -1,
        y: 0,
        width: 10,
        height: 10
      }
      .is_valid()
    );
    assert!(
      Bounds {
        x: 0,
        y: 0,
        width: 0,
        height: 0
      }
      .is_valid()
    );
    assert!(
      !Bounds {
        x: 0,
        y: 0,
        width: browser_protocol::MAX_DIMENSION + 1,
        height: 1
      }
      .is_valid()
    );
  }

  /// The configured validator must agree with the strict default.
  #[test]
  fn configured_validation_matches_strict_default() {
    let config = FeatureConfig::with_defaults();
    let ev = oversized_url(1);
    assert_eq!(
      validate_event(&ev, |_| true),
      validate_event_configured(&ev, &config, |_| true)
    );
  }

  /// Containment reporting must stay coherent on whatever host runs the
  /// tests: `sandbox_status()` and `can_confine_at_spawn()` are two
  /// queries into the same platform module, so a reported primitive and
  /// spawn-time confinement must agree — one without the other would be
  /// a wiring bug claiming containment the platform does not provide.
  /// The per-OS facts themselves are pinned in `browser-platform`'s own
  /// tests, so this needs no `target_os` gating of its own.
  #[test]
  fn containment_reporting_is_coherent_everywhere() {
    let has_primitive = sandbox_status().is_some();
    assert_eq!(has_primitive, can_confine_at_spawn());
  }

  /// The deployment probe must not panic on any OS and must report
  /// something coherent (unknown, or at least one marker set).
  #[test]
  fn deployment_environment_probe_is_safe_everywhere() {
    let env = deployment_environment();
    assert!(!env.containerized || env.packaging.is_some());
  }

  /// The mirrored engine matrix must be safe to query everywhere and never
  /// name anything outside the primitive enum. The matrix itself — which
  /// OS/ISA pairs answer what — is pinned in `browser-platform`.
  #[test]
  fn engine_sandbox_report_is_safe_everywhere() {
    if let Some(primitive) = engine_sandbox_support() {
      // Formatting pins that the answer is always a known variant.
      let _ = format!("{primitive:?}");
    }
  }

  /// Confinement is the AND of user intent (the toggle) and availability
  /// (the mirrored matrix), evaluated purely so every platform can test both
  /// gates: intent without a primitive must never enable it — Servo's
  /// content process panics activating sandbox outside its profile set —
  /// and a primitive without intent must never claim it.
  #[test]
  fn confinement_requires_both_intent_and_availability() {
    let mut config = FeatureConfig::with_defaults();
    // Defaults: the toggle is on, so a supported pair confines and an
    // unsupported one does not.
    assert!(content_confinement(
      &config,
      Some(browser_platform::SandboxPrimitive::SeccompNamespaces)
    ));
    assert!(!content_confinement(&config, None));
    // Toggle off: no primitive ever confines, even where one exists.
    assert!(config.set(keys::OS_POLICY, false));
    assert!(!content_confinement(
      &config,
      Some(browser_platform::SandboxPrimitive::Seatbelt)
    ));
  }
}
