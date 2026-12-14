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
  ImeUpdate {
    id: ViewId,
    text: String,
  },
  /// A render frame is ready. `handle` is an opaque shared-GPU-handle
  /// descriptor (or shared-memory fallback), never raw pixels in-band.
  FrameReady {
    id: ViewId,
    handle: FrameHandle,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// Largest accepted dimension for a [`Bounds`] arriving from content.
/// 16,384 px covers any plausible display or tiled-render surface while
/// keeping allocations derived from untrusted sizes within sane limits.
pub const MAX_DIMENSION: u32 = 16_384;

impl Bounds {
  /// Bounds arriving from content are untrusted: reject absurd dimensions
  /// rather than trusting them. Only the dimension magnitude is checked
  /// (≤ [`MAX_DIMENSION`]); coordinates and zero sizes are the caller's
  /// concern. `browser-sandbox` pins this contract so a future tightening is
  /// a deliberate change.
  pub fn is_valid(&self) -> bool {
    self.width <= MAX_DIMENSION && self.height <= MAX_DIMENSION
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InputEvent {
  Key { code: u32, pressed: bool },
  Pointer { x: f64, y: f64, button: u8 },
  Scroll { delta_x: f64, delta_y: f64 },
}

/// Zero-copy frame handoff descriptor. Platform-specific; the in-process
/// fallback uses shared memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
  /// Capture the current frame of a view. The response is a [`FrameHandle`]
  /// descriptor, never raw pixels in-band (zero-copy rule applies to
  /// automation output too).
  CaptureFrame { id: ViewId },
}
