//! Process/OS isolation support.
//!
//! Two deployment modes share one protocol:
//! - InProcess: commands/events pass over channels; no OS isolation claimed.
//! - Split: content runs apart from the broker — a thread in stub builds,
//!   Servo's real content process with the engine feature on. Kernel
//!   enforcement is not applied by this workspace at all: it belongs to the
//!   engine, which contains content only where its matrix covers it
//!   (x86-64 Linux gaol, x86-64 macOS Seatbelt); elsewhere content runs
//!   uncontained. So never assume enforcement: this crate reports what the
//!   OS can contain with (`sandbox_status`, `engine_sandbox_support`) and
//!   ANDs that availability with user intent *and* the platform's
//!   chain-health answer (`content_confinement`). Reporting coherence is
//!   tested on every platform; the per-OS facts are pinned in
//!   `browser-platform`.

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
/// [`validate_event`]: the driver is untrusted by default, and unknown views
/// are always rejected. No [`Request`] variant carries a bounded payload
/// today, so there is no size ceiling to apply here; a variant that grows
/// one must validate it the way the event path does.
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
/// own gate: [`content_confinement`] combines this answer with the
/// `sandbox.os_policy` toggle and the platform's chain-health answer;
/// reports must keep availability, intent, health, and enforcement distinct.
pub fn engine_sandbox_support() -> Option<browser_platform::SandboxPrimitive> {
  browser_platform::engine_sandbox_support()
}

/// Whether this session should ask the engine to confine its content
/// processes with kernel policy.
///
/// Three independent gates, all required — fail-closed in every direction:
/// - the `sandbox.os_policy` toggle is on (user intent),
/// - this OS+ISA pair actually has a containment primitive (the mirrored
///   engine matrix answers `Some` — availability), and
/// - the platform's containment chain is safe to *activate* here
///   (`browser_platform::engine_sandbox_activatable`) — or the operator
///   forces it with `ROWSER_CONTENT_SANDBOX=1`.
///
/// Intent alone would be dangerous: Servo's content process panics at
/// sandbox activation on platforms outside its gaol-backed profile set, so
/// enabling there trades a contained session for a dead one. Availability
/// alone would overstate: the toggle is the user's decision to make. And
/// availability is not health either — x86-64 Linux's chain is known to
/// kill content at activation (mechanism in `browser_platform`'s `os/unix`,
/// evidence in ADR-0001's revision history), so activation is declined
/// there unless forced. The availability answer is passed in rather than
/// queried here so tests can exercise the intent and availability gates on
/// every platform.
pub fn content_confinement(config: &FeatureConfig, support: Option<browser_platform::SandboxPrimitive>) -> bool {
  let intent = config.is_enabled(keys::OS_POLICY);
  let available = support.is_some();
  let activatable = browser_platform::engine_sandbox_activatable();
  let forced = content_sandbox_forced();
  if intent && available && !activatable {
    // Security-relevant state transition, said out loud exactly once per
    // decision: declining (or forcing) containment changes what runs
    // uncontained, and reports must never imply otherwise.
    if forced {
      log::warn!(
        "content confinement FORCED via ROWSER_CONTENT_SANDBOX=1 although this platform's engine containment chain is known unhealthy; content processes may die at activation (see ADR-0001)"
      );
    } else {
      log::warn!(
        "content confinement DECLINED: this platform's engine containment chain is known unhealthy (see ADR-0001); content runs unsandboxed. ROWSER_CONTENT_SANDBOX=1 forces it anyway"
      );
    }
  }
  intent && available && (activatable || forced)
}

/// Pure core of the containment-force decision: `ROWSER_CONTENT_SANDBOX=1`
/// forces engine content confinement even where this platform's chain is
/// known unhealthy — an explicit operator override for debugging or for
/// platforms whose health answer has not caught up with reality.
///
/// Split from [`content_sandbox_forced`] so the logic is testable without
/// touching the process environment (the env is shared across parallel
/// tests; mutating it there would be racy).
fn content_sandbox_forced_from(content_sandbox_env: Option<String>) -> bool {
  content_sandbox_env.as_deref() == Some("1")
}

/// Thin environment wrapper around [`content_sandbox_forced_from`], named
/// after the `ROWSER_HEADLESS` convention in `browser-entry`.
fn content_sandbox_forced() -> bool {
  content_sandbox_forced_from(std::env::var("ROWSER_CONTENT_SANDBOX").ok())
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
/// Widths are fixed-width — `u64` for sizes, `u32` for strides — to match
/// the wire protocol rather than `usize`, so comparisons never depend on
/// the target pointer width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
  pub max_shared_memory: u64,
  pub max_stride: u32,
  pub max_string: u64,
}

/// The most items a context menu may carry. Servo's own menus are small (a
/// handful of entries); the cap exists so a hostile content process cannot
/// grow broker memory with an unbounded menu — generous, not tight.
pub const MAX_CONTEXT_MENU_ITEMS: u64 = 64;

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
    Event::FaviconChanged { id, handle } => {
      if !known_views(*id) {
        log::warn!("dropped FaviconChanged for unknown view {id}");
        return false;
      }
      match handle {
        // Same ceilings as a frame handle: the icon rides the same seam and
        // gets the same bounds — content-supplied text, fixed-width sizes.
        Some(browser_protocol::FrameHandle::SharedMemory { name, size }) => {
          if (name.len() as u64) > limits.max_string {
            log::warn!("dropped FaviconChanged for view {id} with an oversized store name");
            return false;
          }
          if *size > limits.max_shared_memory {
            log::warn!("dropped oversized favicon handle ({size} bytes) for view {id}");
            return false;
          }
          true
        }
        Some(browser_protocol::FrameHandle::GpuTexture { stride, .. }) => {
          if *stride > limits.max_stride {
            log::warn!("dropped oversized favicon stride ({stride}) for view {id}");
            return false;
          }
          true
        }
        // "No icon any more" carries no payload; only the view check applies.
        None => true,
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
    // The IME context report carries no payload — a bool rides the view
    // check alone; composition text travels the other direction, as an
    // input event (broker-originated, not validated here).
    Event::ImeContext { id, .. } => {
      if !known_views(*id) {
        log::warn!("dropped ImeContext for unknown view {id}");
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
    // The status text is content-supplied like a title — and hover/status
    // churn can arrive at any size, so it rides the same string ceiling.
    Event::StatusTextChanged { id, text } => {
      if !known_views(*id) {
        log::warn!("dropped StatusTextChanged for unknown view {id}");
        return false;
      }
      if (text.len() as u64) > limits.max_string {
        log::warn!("dropped oversized StatusTextChanged for view {id}");
        return false;
      }
      true
    }
    Event::ConsoleMessage { id, text, .. } => {
      if !known_views(*id) {
        log::warn!("dropped ConsoleMessage for unknown view {id}");
        return false;
      }
      // The text is content-supplied like titles and URLs — and a page
      // printing in a loop can produce it at any size, so this ceiling is
      // what keeps the broker's memory bounded. Rejections never echo the
      // payload: console output can carry anything, including secrets.
      if (text.len() as u64) > limits.max_string {
        log::warn!("dropped oversized ConsoleMessage for view {id}");
        return false;
      }
      true
    }
    Event::DialogRequested {
      id,
      message,
      default_value,
      ..
    } => {
      if !known_views(*id) {
        log::warn!("dropped DialogRequested for unknown view {id}");
        return false;
      }
      // Both strings are content-supplied and may carry anything the page
      // put there — never echo them into logs. A page raising dialogs in a
      // loop can produce them at any size, so both ride the string ceiling.
      for field in [message, default_value] {
        if (field.len() as u64) > limits.max_string {
          log::warn!("dropped oversized DialogRequested for view {id}");
          return false;
        }
      }
      true
    }
    Event::NotificationRequested { id, title, body, .. } => {
      if !known_views(*id) {
        log::warn!("dropped NotificationRequested for unknown view {id}");
        return false;
      }
      // Both strings are content-supplied and may carry anything the page
      // put there — never echo them into logs. A page minting notifications
      // in a loop can produce them at any size, so both ride the string
      // ceiling; one oversized field sinks the whole event.
      for field in [title, body] {
        if (field.len() as u64) > limits.max_string {
          log::warn!("dropped oversized NotificationRequested for view {id}");
          return false;
        }
      }
      true
    }
    Event::AuthenticationRequested { id, url, .. } => {
      if !known_views(*id) {
        log::warn!("dropped AuthenticationRequested for unknown view {id}");
        return false;
      }
      // The url is content-supplied text like UrlChanged and gets the same
      // ceiling; rejections never echo the payload — an auth url can carry
      // anything the page put there.
      if (url.len() as u64) > limits.max_string {
        log::warn!("dropped oversized AuthenticationRequested for view {id}");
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
    // The menu's item labels are engine-authored text (page titles and
    // URLs among them) — bounded like every other string here, and the
    // item count is bounded too so a hostile content process cannot grow
    // broker memory with an unbounded menu. Rejections never echo labels.
    Event::ContextMenuOpened { id, items, .. } => {
      if !known_views(*id) {
        log::warn!("dropped ContextMenuOpened for unknown view {id}");
        return false;
      }
      if items.len() as u64 > MAX_CONTEXT_MENU_ITEMS {
        log::warn!("dropped oversized context menu ({}) for view {id}", items.len());
        return false;
      }
      for item in items {
        let label = match item {
          browser_protocol::ContextMenuItem::Item { label, .. } => label,
          browser_protocol::ContextMenuItem::Separator => continue,
        };
        if (label.len() as u64) > limits.max_string {
          log::warn!("dropped oversized context menu label for view {id}");
          return false;
        }
      }
      true
    }
    Event::LoadState { id, .. }
    | Event::FullscreenChanged { id, .. }
    | Event::Crashed { id }
    | Event::HistoryState { id, .. }
    | Event::PermissionRequested { id, .. }
    | Event::MediaPlaybackState { id, .. }
    | Event::ContextMenuDismissed { id, .. }
    | Event::DialogDismissed { id, .. } => {
      // These carry no bounded payload (HistoryState's flags are fixed-width
      // bools), but every inbound event must still name a view this broker
      // issued, so a hostile content process cannot forge events for ids it
      // never received.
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
mod tests;
