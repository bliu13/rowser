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
  /// cannot know whether a step exists; the engine decides. Availability is
  /// reported separately via [`Event::HistoryState`]; an un-takeable step
  /// produces no navigation, but the engine re-reports current availability
  /// so a stale UI resyncs.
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
  /// Answer a held JavaScript dialog in a view. `dialog_id` must name a
  /// dialog the engine still holds for this view (the id it allocated with
  /// [`Event::DialogRequested`]); an unknown view or a stale id produces
  /// nothing — the engine logs it sparsely, without the payload.
  /// `accepted` is the user's Ok/Cancel choice, and its meaning depends on
  /// the dialog's kind: an alert has no Cancel (a decision that cancels is
  /// refused, not translated into an answer), a confirm pairs the choice
  /// with nothing, and a prompt's accept must carry `text` — the entry to
  /// submit. An accept without text is refused fail-closed rather than
  /// answered with a fabricated value, leaving the dialog held so the
  /// shell can correct itself. The text must pass [`is_valid_prompt_text`]
  /// at the broker's edge; the engine re-checks on receipt.
  DialogDecision {
    id: ViewId,
    dialog_id: u64,
    accepted: bool,
    text: Option<String>,
  },
  /// Resolve the view's context menu with one of the engine's actions
  /// (the selection the shell's menu was drawn from — the engine knows the
  /// full set and validates it). `menu_id` must name a menu the engine
  /// still holds for this view; an unknown view or a stale id produces
  /// nothing — the engine logs it sparsely, without the payload.
  ContextMenuAction {
    id: ViewId,
    menu_id: u64,
    action: ContextMenuAction,
  },
  /// Dismiss the view's context menu with no selection — what closing the
  /// menu or clicking away communicates. Correlated like
  /// [`Command::ContextMenuAction`]; a stale id produces nothing.
  ContextMenuDismissed {
    id: ViewId,
    menu_id: u64,
  },
}

/// The actions a context menu can carry, mirroring Servo's embedder set
/// minus the editing actions (copy/cut/paste/select-all) that need a
/// clipboard seam this build does not have yet — those items are filtered
/// out where the menu is drawn. The engine owns which actions apply (its
/// own list can differ by release); the broker validates membership and
/// the engine re-checks on receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextMenuAction {
  GoBack,
  GoForward,
  Reload,
  CopyLink,
  OpenLinkInNewTab,
  CopyImageLink,
  OpenImageInNewTab,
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
  /// A view's status text changed, as set by `window.status` or a link
  /// hover. The classic embedder signal the shells show as a status line.
  /// An empty string means the page set no status text (the engine's
  /// "no status" unwrap, like [`Event::TitleChanged`]'s); the text is
  /// content-supplied and bounded like every other string here — never
  /// echo it into logs.
  StatusTextChanged {
    id: ViewId,
    text: String,
  },
  /// A view's fullscreen state changed, as requested by content (a video
  /// going fullscreen) or driven by the shell. Servo forwards the engine's
  /// signal unconditionally; the bool is the whole truth — Servo exposes no
  /// "is fullscreen" getter to query afterwards. False is the rest state.
  FullscreenChanged {
    id: ViewId,
    fullscreen: bool,
  },
  LoadState {
    id: ViewId,
    state: LoadState,
  },
  /// Whether a view's session history has steps in each direction, so the
  /// UI can enable/disable back-forward controls. The engine owns history
  /// and reports availability (the broker cannot derive it); unchanged
  /// repeats are suppressed at the source. Both fields default to false —
  /// "no steps" is the safe rest state.
  HistoryState {
    id: ViewId,
    can_go_back: bool,
    can_go_forward: bool,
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
  /// An editable element in the view gained or lost focus, so the engine
  /// reports the input-method context state: with `focused` true the page
  /// has a focused editable field and the shell should offer its input
  /// method (the OS IME candidate window) for that view; with false the
  /// field blurred and the context ended. The engine signals this through
  /// Servo's embedder-control seam (shown when an editable element takes
  /// focus, hidden when it loses it); composition text itself travels the
  /// other way, as [`InputEvent::Ime`]. Focus changes are rare and state-
  /// correlating — a shell that misses one holds a stale IME context until
  /// the next focus change — so they ride the normal queue tier with no
  /// drop-first carve-out.
  ImeContext {
    id: ViewId,
    focused: bool,
  },
  /// A console message reported by a view's content: what `console.log`
  /// and friends (and the engine's structured variants like `dir` and
  /// `table`) produce. The text is content-supplied and bounded like every
  /// other string here, but it may carry anything the page printed —
  /// including secrets — so it must never be echoed into logs; shells
  /// present it only where the user asked for console output (the console
  /// shell streams it to stdout), and the broker records it in a bounded
  /// per-tab ring (`browser_core::BrowserState::apply_console_message`).
  ConsoleMessage {
    id: ViewId,
    level: ConsoleLevel,
    text: String,
  },
  /// Content raised a JavaScript dialog (`alert`, `confirm`, or `prompt`).
  /// The engine holds the dialog until the broker answers with
  /// [`Command::DialogDecision`] — holding is what keeps the page from
  /// auto-answering silently (the engine's behaviour when the embedder
  /// never takes the dialog). `dialog_id` correlates the shell's answer
  /// back to this request within the view; the engine allocates it per
  /// view and it is meaningful only alongside `id`. `message` and
  /// `default_value` are content-supplied text, bounded like every other
  /// string here; `default_value` carries a prompt's initial entry and is
  /// empty for the other kinds. Both may carry anything the page put
  /// there — never echo them into logs.
  DialogRequested {
    id: ViewId,
    dialog_id: u64,
    kind: DialogKind,
    message: String,
    default_value: String,
  },
  /// The engine withdrew a held dialog before the broker answered (a
  /// navigation destroyed it, or the view's control was hidden). No answer
  /// is coming and none is needed: the dialog's own drop semantics already
  /// resolved it (alert → acknowledged, confirm/prompt → cancelled). Shells
  /// forget any UI they raised for it; a late decision for this id finds
  /// nothing held and changes nothing.
  DialogDismissed {
    id: ViewId,
    dialog_id: u64,
  },
  /// Content raised a page notification (`new Notification(...).show()`),
  /// as bounded title and body text. `notification_id` is allocated per
  /// view on the engine side, monotonic for the life of the view — like
  /// [`Event::DialogRequested`]'s `dialog_id` it is meaningful only
  /// alongside `id`, and lets a shell refuse to act on a stale notice (a
  /// close button drawn for an older notification must not clear a newer
  /// one that arrived in between). Both strings are content-supplied and
  /// bounded like every other string here; they may carry anything the
  /// page put there — never echo them into logs.
  ///
  /// This is a display request, not a blocking one: nothing waits on the
  /// shell's answer, so the wire carries only what a shell can actually
  /// present. Servo's richer notification fields are deliberately not
  /// carried — `tag` (replaced here by newest-wins-per-view),
  /// `require_interaction` and `silent` (this seam has no auto-dismiss and
  /// no sound), `language`, the icon/badge/image resources (no resource
  /// seam exists yet), and actions (no button semantics yet). A shell that
  /// grows those surfaces widens this event deliberately.
  NotificationRequested {
    id: ViewId,
    notification_id: u64,
    title: String,
    body: String,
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
  /// The engine opened a context menu over the view (a right-click on web
  /// content). `menu_id` is allocated per view, monotonic — like
  /// [`Event::DialogRequested`]'s `dialog_id` it is meaningful only
  /// alongside `id`, and lets a shell refuse to act on a stale menu (the
  /// engine replaces an open menu with the newest one). The item labels
  /// are engine-authored (page titles and URLs among them) and bounded by
  /// the same ceiling as every other string here — they ride stdout and the
  /// status surfaces where the user reads them, never a log line.
  ContextMenuOpened {
    id: ViewId,
    menu_id: u64,
    items: Vec<ContextMenuItem>,
  },
  /// The engine withdrew the view's context menu before the shell answered
  /// (navigation destroyed it, or a newer menu replaced it). No answer is
  /// coming and none is needed; shells forget any UI they raised for it, and
  /// a late decision for this id finds nothing held and changes nothing.
  ContextMenuDismissed {
    id: ViewId,
    menu_id: u64,
  },
  Crashed {
    id: ViewId,
  },
}

/// One entry of a context menu, as drawn by the shell. `label` is
/// engine-authored text; `action` names what selecting it does (see
/// [`ContextMenuAction`]); `enabled` is false for an action the engine
/// cannot take right now (Servo disables back/forward by availability).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextMenuItem {
  Item {
    label: String,
    action: ContextMenuAction,
    enabled: bool,
  },
  Separator,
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

/// The kind of a JavaScript dialog content raised, from the three the HTML
/// standard defines. The variant names mirror the DOM methods (`alert`,
/// `confirm`, `prompt`), so a shell renders each with its familiar shape:
/// message only; message with Ok/Cancel; message with a text entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DialogKind {
  /// `alert()`: a message the user acknowledges. The page resumes once it
  /// does — there is no Cancel and no answer value.
  Alert,
  /// `confirm()`: a message with Ok and Cancel; the page receives the
  /// choice as a bool.
  Confirm,
  /// `prompt()`: a message with a text entry pre-filled from the page;
  /// the page receives the submitted text (possibly empty) or Cancel if
  /// dismissed.
  Prompt,
}

/// The severity of a console message, mirroring the engine's own console
/// levels: the five `console.*` methods every page script can reach
/// (`log`, `debug`, `info`, `warn`, `error`) plus the DevTools-flavoured
/// `trace`, `dir`, and `table` the engine also reports. Kept as unit
/// variants so the wire spelling is the variant name — the externally
/// tagged encoding pins that shape in `browser-protocol`'s wire tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConsoleLevel {
  /// The default level of `console.log` and its structured siblings.
  Log,
  /// Diagnostic chatter for developers (`console.debug`).
  Debug,
  /// Explicit informational output (`console.info`).
  Info,
  /// Something went wrong, but not fatally (`console.warn`).
  Warn,
  /// An error the page reported (`console.error`, unhandled rejections).
  Error,
  /// Fine-grained tracing output (`console.trace` and friends).
  Trace,
  /// A dumped object or directory-style structure.
  Dir,
  /// A dumped table structure.
  Table,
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

// Deliberately no clipboard variant: Servo's permission feature list has no
// clipboard entry and the engine builds without Servo's clipboard support,
// so a grant could never reach an OS clipboard — a permission that cannot do
// its job would be worse than omitting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Permission {
  Geolocation,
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

/// Largest accepted length of a prompt's answer text crossing the seam,
/// in bytes. A dialog answer is short user input — an address, a name, a
/// fragment — so this is deliberately tighter than the event path's string
/// ceiling (content may print arbitrarily long messages inbound; what the
/// user submits outbound does not need that room). Empty passes: clearing
/// a prompt's field is a legitimate answer (the page receives the empty
/// string), and truncating would hand content a wrong answer instead of
/// refusing.
pub const MAX_PROMPT_TEXT_LEN: usize = 8192;

/// Whether a prompt answer may cross the seam: bounded by
/// [`MAX_PROMPT_TEXT_LEN`]. Same posture as [`is_valid_credentials`] —
/// refuse rather than clamp, checked at every hop, sender and receipt
/// alike.
pub fn is_valid_prompt_text(text: &str) -> bool {
  text.len() <= MAX_PROMPT_TEXT_LEN
}

/// Largest accepted length of input-method composition text crossing the
/// seam, in bytes — the same ceiling and rationale as a prompt answer:
/// user-typed text does not need the event path's room, and the check is
/// length-only so multi-byte scripts count fully. Refuse rather than clamp:
/// truncating a preedit or commit would hand content wrong text instead of
/// dropping it.
pub const MAX_IME_TEXT_LEN: usize = 8192;

/// Whether input-method text may cross the seam: bounded by
/// [`MAX_IME_TEXT_LEN`]. Same posture as [`is_valid_prompt_text`] — checked
/// at every hop, sender and receipt alike.
pub fn is_valid_ime_text(text: &str) -> bool {
  text.len() <= MAX_IME_TEXT_LEN
}

/// Whether a decision may express an answer for a dialog's kind: an alert
/// has no Cancel (only "Ok" is meaningful), a confirm takes either bool
/// (text never matters), and a prompt's accept must carry the submitted
/// text — an accept without one is refused fail-closed rather than
/// answered with a fabricated value. Checked at every hop that can shape a
/// decision — each shell's edge and the engine on receipt — so an invalid
/// decision is refused where it originates instead of stranding the
/// dialog: the engine keeps it held, leaving the page blocked until the
/// shell corrects itself.
pub fn is_valid_dialog_decision(kind: DialogKind, accepted: bool, text: Option<&str>) -> bool {
  match kind {
    DialogKind::Alert => accepted,
    DialogKind::Confirm => true,
    DialogKind::Prompt => !accepted || text.is_some(),
  }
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
  /// Input-method (IME) composition state, mirroring the engine's own
  /// input-event seam one-to-one. The shell owns the OS IME session and
  /// pushes what it composes; see [`ImeEvent`].
  Ime(ImeEvent),
}

/// One input-method event: a composition lifecycle step, a direct commit,
/// or a dismissal. Mirrors Servo's `ImeEvent` (composition / commit /
/// dismissed) so the adapter maps it without loss; the shell synthesizes
/// the lifecycle from its windowing system's IME events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ImeEvent {
  /// A composition step: `state` selects the lifecycle phase and `text`
  /// carries the full current preedit string (an update replaces the
  /// previous one, it does not append). The empty string is meaningful —
  /// a cleared preedit, and a start's initial value.
  Composition { state: ImeCompositionState, text: String },
  /// Text committed outright, without (or outside) an active composition —
  /// what an input method delivers when the user picks a candidate or the
  /// session commits directly. Bounded by [`MAX_IME_TEXT_LEN`].
  Commit(String),
  /// The input method was dismissed (the session ended without committing):
  /// any active composition is abandoned, not committed.
  Dismissed,
}

/// A composition lifecycle phase: start opens the composition, update
/// replaces the preedit text, end commits it. The engine's page-facing
/// semantics (compositionstart/update/end events) key off these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImeCompositionState {
  Start,
  Update,
  End,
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
