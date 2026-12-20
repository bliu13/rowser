//! Typed command/event contract between the privileged broker (shell + core)
//! and content (engine) processes.
//!
//! Everything crossing an IPC boundary MUST be defined here and validated
//! on receipt: content processes are treated as hostile.

use serde::{Deserialize, Serialize};

/// Identifies a tab/view. Allocated by the broker; content must never invent one.
pub type ViewId = u64;

/// Broker -> Content commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
  CreateView {
    id: ViewId,
    bounds: Bounds,
    url: String,
  },
  CloseView {
    id: ViewId,
  },
  Navigate {
    id: ViewId,
    url: String,
  },
  /// History step: load the previous entry in the view's session history.
  /// Carries no URL — content keeps its own session history, so the broker
  /// cannot know whether a step exists; the engine decides (and emits
  /// nothing when there is nothing to step through).
  GoBack {
    id: ViewId,
  },
  /// History step: load the next entry. See [`Command::GoBack`].
  GoForward {
    id: ViewId,
  },
  /// Reload: ask the engine to re-load the view's current document. Carries
  /// no URL — what is "current" is the engine's session state, not the
  /// broker's; the engine decides (and an unknown view produces nothing).
  Reload {
    id: ViewId,
  },
  /// Set a view's page zoom to an absolute scale factor (`1.0` is the
  /// document's natural size). Absolute, not a step: the engine owns the
  /// current zoom and applies the factor as given. The factor must pass
  /// [`is_valid_page_zoom`] at the broker's edge; the engine re-checks on
  /// receipt, and an unknown view produces nothing.
  SetPageZoom {
    id: ViewId,
    zoom: f32,
  },
  /// Act on a view's media session (play/pause/track controls …) — the
  /// embedder side of the W3C MediaSession action set. Fire-and-forget:
  /// whether anything happens is the content's decision (a page with a
  /// registered handler for the action hears it; without one, only play
  /// and pause have a default effect), and an unknown view produces
  /// nothing.
  MediaAction {
    id: ViewId,
    action: MediaAction,
  },
  Resize {
    id: ViewId,
    bounds: Bounds,
  },
  InputEvent {
    id: ViewId,
    event: InputEvent,
  },
  /// Broker grants a capability to a specific view after user approval.
  GrantPermission {
    id: ViewId,
    permission: Permission,
  },
  RevokePermission {
    id: ViewId,
    permission: Permission,
  },
  /// Supply credentials for a held HTTP authentication request in a view.
  /// The engine answers every held request matching `(id, url, for_proxy)`;
  /// an unknown view or a stale answer produces nothing (the engine logs it
  /// sparsely, without the payload). Both strings must pass
  /// [`is_valid_credentials`] at the broker's edge; the engine re-checks on
  /// receipt.
  SupplyCredentials {
    id: ViewId,
    url: String,
    for_proxy: bool,
    username: String,
    password: String,
  },
  /// Cancel a held HTTP authentication request without credentials. The
  /// engine drops the held request, which its seam treats as "no
  /// credentials" — fail-closed, and never a hang. Correlated like
  /// [`Command::SupplyCredentials`]: `(id, url, for_proxy)`; an unknown
  /// view or stale answer produces nothing.
  CancelAuthentication {
    id: ViewId,
    url: String,
    for_proxy: bool,
  },
}

/// Content -> Broker events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
  UrlChanged {
    id: ViewId,
    url: String,
  },
  TitleChanged {
    id: ViewId,
    title: String,
  },
  LoadState {
    id: ViewId,
    state: LoadState,
  },
  PermissionRequested {
    id: ViewId,
    permission: Permission,
  },
  /// Content needs credentials for HTTP authentication at a view's URL
  /// (`for_proxy` distinguishes a proxy's `407` challenge from the origin's
  /// `401`). Like [`Event::PermissionRequested`], repeats of the same
  /// request do not re-fire: the engine holds every request under its key
  /// (view, url, proxy) and one broker answer responds to all of them. The
  /// url is content-supplied text, bounded like the other strings — and it
  /// must never be echoed back into logs.
  AuthenticationRequested {
    id: ViewId,
    url: String,
    for_proxy: bool,
  },
  ImeUpdate {
    id: ViewId,
    text: String,
  },
  /// Media session metadata reported by a view's content: the
  /// `navigator.mediaSession` API, or a media element updating its title.
  /// Empty fields are legitimate — W3C MediaSession allows metadata with
  /// only a title. Like every content-supplied string, each field is
  /// bounded by `browser_sandbox`'s strict validation.
  ///
  /// Position state deliberately does not ride this family: it updates at
  /// the media clock's rate and would flood the bounded event queue with a
  /// freshest-wins value. A seek-UI milestone decides how to coalesce it;
  /// until then the engine drops it (see `servo_adapter.rs`).
  MediaMetadata {
    id: ViewId,
    title: String,
    artist: String,
    album: String,
  },
  /// Playback state of a view's active media session, as reported by
  /// content. [`PlaybackState::None`] is the W3C "none": the page does not
  /// say whether it is playing — it is not "no media".
  MediaPlaybackState {
    id: ViewId,
    state: PlaybackState,
  },
  /// A render frame is ready. `handle` is an opaque shared-GPU-handle
  /// descriptor (or shared-memory fallback), never raw pixels in-band.
  FrameReady {
    id: ViewId,
    handle: FrameHandle,
  },
  /// A view's favicon changed. Like [`Event::FrameReady`], pixels never ride
  /// the channel in-band: `handle` names the store entry holding the icon's
  /// RGBA bytes (same [`FrameHandle`] shape and size rules); `None` means the
  /// page has no icon any more and any cached one should be dropped.
  FaviconChanged {
    id: ViewId,
    handle: Option<FrameHandle>,
  },
  Crashed {
    id: ViewId,
  },
}

// `Progress(f32)` rules out `Eq`: floats are not equatable by trait.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum LoadState {
  Started,
  Progress(f32),
  Complete,
  Failed,
}

/// The playback state of a media session, from the W3C MediaSession
/// `playbackState` enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackState {
  /// The browsing context does not specify whether it is playing or paused.
  None,
  /// The browsing context is currently playing media and it can be paused.
  Playing,
  /// The browsing context has paused media and it can be resumed.
  Paused,
}

/// A media-session action to direct at a view, from the W3C MediaSession
/// action set. The variant names mirror the specification (and Servo's own
/// `MediaSessionActionType`), so a handler a page registers under a spec
/// name is the one this fires.
///
/// Deliberately incomplete: the specification's `seekto` needs a position
/// the embedder API cannot carry, so it is not offered — exposing an action
/// that cannot do its job would be worse than omitting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaAction {
  /// Resume playback.
  Play,
  /// Pause the active playback.
  Pause,
  /// Move playback time backward by a short period.
  SeekBackward,
  /// Move playback time forward by a short period.
  SeekForward,
  /// Start over, or move to the previous item in a playlist.
  PreviousTrack,
  /// Move to the next item in a playlist.
  NextTrack,
  /// Skip the advertisement that is currently playing.
  SkipAd,
  /// Stop playback and clear the state where appropriate.
  Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permission {
  Geolocation,
  ClipboardRead,
  Camera,
  Microphone,
  Notifications,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Bounds {
  pub x: i32,
  pub y: i32,
  pub width: u32,
  pub height: u32,
}

/// Largest accepted dimension for a [`Bounds`] crossing the protocol seam.
/// 16,384 px covers any plausible display or tiled-render surface while
/// keeping allocations derived from untrusted sizes within sane limits.
pub const MAX_DIMENSION: u32 = 16_384;

/// Page-zoom factor range accepted across the seam. Declared here — next to
/// the other seam-range rules — so broker-side validation and the engine's
/// receipt check agree on one definition; it mirrors the renderer's own
/// internal clamp, which the broker must not rely on alone (see
/// [`is_valid_page_zoom`]).
pub const MIN_PAGE_ZOOM: f32 = 0.1;
pub const MAX_PAGE_ZOOM: f32 = 10.0;

/// Whether a page-zoom factor may cross the seam: finite, and within
/// [`MIN_PAGE_ZOOM`]..=[`MAX_PAGE_ZOOM`]. Non-finite values are refused here
/// rather than clamped: the renderer's clamp would let NaN through (its
/// comparisons are all false), and an approximation of a bad input is worse
/// than a refusal — the same posture as [`Bounds::is_valid`], checked at
/// every hop, sender and receipt alike.
pub fn is_valid_page_zoom(zoom: f32) -> bool {
  zoom.is_finite() && (MIN_PAGE_ZOOM..=MAX_PAGE_ZOOM).contains(&zoom)
}

/// Largest accepted length of a single credential field crossing the seam,
/// in bytes. A 256-byte username and password base64-encode to under 1 KiB,
/// which fits every server header budget HTTP authentication spends them
/// in; longer fields are a bug or a hostile sender, not a plausible secret.
/// The check is length-only (bytes, so multi-byte characters count fully):
/// empty passes — the shell grammars decide what an empty field means, and
/// truncating one would hand content wrong credentials instead of refusing.
pub const MAX_CREDENTIAL_LEN: usize = 256;

/// Whether credential strings may cross the seam: each bounded by
/// [`MAX_CREDENTIAL_LEN`]. Same posture as [`is_valid_page_zoom`] — refuse
/// rather than clamp, checked at every hop, sender and receipt alike.
pub fn is_valid_credentials(username: &str, password: &str) -> bool {
  username.len() <= MAX_CREDENTIAL_LEN && password.len() <= MAX_CREDENTIAL_LEN
}

/// Default view size before the shell window manager measures the real
/// surface: a 16:9 720p size, the same default most browsers open new
/// windows at. Shared by every caller (broker, engine adapter) so a view
/// created without an explicit resize matches the size the broker expects;
/// one definition, no drift.
pub const DEFAULT_VIEW_WIDTH: u32 = 1280;
pub const DEFAULT_VIEW_HEIGHT: u32 = 720;

/// The [`Bounds`] a newly opened view starts with, before the window
/// manager measures the real surface.
pub const DEFAULT_BOUNDS: Bounds = Bounds {
  x: 0,
  y: 0,
  width: DEFAULT_VIEW_WIDTH,
  height: DEFAULT_VIEW_HEIGHT,
};

impl Bounds {
  /// Bounds are untrusted on receipt: reject absurd dimensions rather than
  /// trusting them (today they travel broker→content in `Command`;
  /// validating at receipt guards any direction). Only the dimension
  /// magnitude is checked (≤ [`MAX_DIMENSION`]); coordinates and zero sizes
  /// are the caller's concern. This crate's tests pin the boundary and the
  /// scope, so a future tightening is a deliberate change.
  pub fn is_valid(&self) -> bool {
    self.width <= MAX_DIMENSION && self.height <= MAX_DIMENSION
  }
}

/// An input event destined for a view's page content. Like every protocol
/// message the field types are fixed-width (String/u32/f64/u8/bool); the
/// coordinates are CSS pixels in the view's page space, and events that
/// land outside the rendered page never reach this layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InputEvent {
  /// A key state change. `key` is a keyboard-types key string: the single
  /// character produced ("a", " ") or a named key ("Enter", "ArrowLeft").
  /// `modifiers` carries keyboard-types bit flags (alt 0x1, control 0x8,
  /// meta 0x40, shift 0x200); the receiver rebuilds its own bitflags from
  /// them. `repeat` marks an auto-repeated key press.
  Key {
    key: String,
    pressed: bool,
    modifiers: u32,
    repeat: bool,
  },
  /// A pointer button state change. `button`: 0 left, 1 middle, 2 right.
  Pointer { x: f64, y: f64, button: u8, pressed: bool },
  /// Pointer movement (hover). No button state: the page only tracks where
  /// the pointer is.
  PointerMoved { x: f64, y: f64 },
  /// A wheel scroll at the page coordinate `(x, y)`. The deltas are in the
  /// unit `lines` selects: `true` for line-based scrolling (the common
  /// mouse wheel), `false` for pixel-based (trackpads).
  Scroll {
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
    lines: bool,
  },
}

/// Zero-copy frame handoff descriptor. Platform-specific; the in-process
/// fallback uses shared memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameHandle {
  SharedMemory {
    name: String,
    /// Wire width is fixed at `u64` rather than `usize`: this crosses an
    /// IPC boundary, so its layout must not depend on the target pointer
    /// width. Allocating still uses the platform's native size.
    size: u64,
  },
  GpuTexture {
    platform_handle: u64,
    stride: u32,
    format: u32,
  },
}

/// Driver -> Broker requests that need a *response or state read*. Actions
/// that are fire-and-forget (open, navigate, input) stay plain [`Command`]s
/// through the same seam; this type exists only where the automation surface
/// (ADR-0006) requires an answer, e.g. screenshot capture.
///
/// Like every inbound message, requests are validated on receipt: a driver is
/// untrusted by default, gated by the `automation.enabled` feature.
///
/// **A request that needs an answer carries its own reply channel**
/// (ADR-0006), following Servo's embedder pattern: responding commands carry
/// a dedicated reply sender — `WebDriverCommandMsg::TakeScreenshot` takes a
/// plain crossbeam one, several siblings a cross-process
/// `GenericOneshotSender`. The channel *is* the correlation, so no request id
/// or response-matching bookkeeping is needed, and the same shape works over
/// threads and processes. The reply type is the payload; whether the answer
/// was produced at all is carried by [`Reply`].
#[derive(Debug)]
pub enum Request {
  /// Capture the current frame of a view. The response is a [`FrameHandle`]
  /// descriptor, never raw pixels in-band (zero-copy rule applies to
  /// automation output too).
  ///
  /// The sender is the reply channel: the broker answers exactly once, with
  /// [`Reply::Ok`] when a frame was described or [`Reply::Refused`]/
  /// [`Reply::Unavailable`] otherwise. Drop it to abandon the request; the
  /// broker's send then fails and nothing is reported to a driver that has
  /// gone away.
  CaptureFrame {
    id: ViewId,
    reply: crossbeam_channel::Sender<Reply<FrameHandle>>,
  },
}

/// How a driver request ended. Absence is not an outcome (ADR-0006): a driver
/// must be able to tell "you may not do this" from "there was nothing to do
/// it to", and both are answers rather than a missing value.
///
/// Serializes because this is the half of a request that *does* travel: the
/// channel carries the value, but its payload must still be a stable wire
/// shape, so the encoding is pinned by the same tests as every other message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply<T> {
  /// The request was accepted and the answer is attached.
  Ok(T),
  /// Refused: the automation gate is off, or the request named a view the
  /// broker never issued. Fail-closed, and logged sparsely — never with the
  /// payload.
  Refused,
  /// Accepted, but nothing could be reported: for a capture, the view has not
  /// painted a frame yet (still loading), or its frame was already captured.
  /// Distinct from [`Reply::Refused`]: the driver was allowed to ask.
  Unavailable,
}

impl Request {
  /// The view this request names, for validation. Every request variant must
  /// name a view the broker issued; a driver cannot address one it did not
  /// create.
  pub fn view_id(&self) -> ViewId {
    match self {
      Request::CaptureFrame { id, .. } => *id,
    }
  }
}

#[cfg(test)]
mod tests;
