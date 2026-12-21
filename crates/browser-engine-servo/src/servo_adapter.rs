//! Real Servo integration behind the `servo` feature.
//!
//! This module owns everything Servo-specific: the `Rc`-bound event loop,
//! the rendering context, and the delegate that turns Servo's callbacks into
//! [`Event`]s for the broker. Nothing outside this module may name a Servo
//! type — the rest of the workspace talks to the engine purely through
//! `browser-protocol`.
//!
//! Threading model (ADR-0005): Servo's API is single-threaded (`Rc`, no
//! `Send`), so the whole engine — `Servo`, every `WebView`, and the
//! rendering context — lives on one dedicated worker thread. That thread
//! multiplexes two inputs with `crossbeam_channel::select!`: broker commands
//! and Servo's event-loop waker. It blocks on the select (zero CPU when idle)
//! and never busy-spins. There is no async runtime: Servo's loop is
//! synchronous, and wrapping it in a future would add an executor to contain
//! non-async code while fighting the `Rc` bound.
//!
//! Rendering: a [`SoftwareRenderingContext`] per view. Despite the name this
//! is not a CPU rasterizer: it is a surfman-backed *software OpenGL* context
//! (Servo creates it from `Connection::create_software_adapter`), so headless
//! runs need no GPU and no window.
//! Each view owns its context — Servo's `resize` resizes every webview
//! sharing one. Frames are exported through [`browser_frames`]: after every
//! loop iteration each live view is painted and read back with
//! `read_to_image` (which, per the double-buffered contract, returns the
//! results even before `present()`), stored under the view's stable
//! frame-store name, and announced to the broker as `Event::FrameReady`.
//! The pixels themselves never cross the protocol channel — only the name
//! and size do. Favicons ride the same seam: Servo's favicon callback
//! normalizes the icon to RGBA, stores it under the view's `favicon-{id}`
//! name, and announces it as `Event::FaviconChanged`.

use super::webdriver;
use super::{EVENT_QUEUE_CAPACITY, SpawnMode, push_with_backpressure};
use browser_protocol::{
  Command, ConsoleLevel, DEFAULT_VIEW_HEIGHT, DEFAULT_VIEW_WIDTH, DialogKind, Event, LoadState, Permission,
  PlaybackState, ViewId, is_valid_dialog_decision,
};
use crossbeam_channel::{Receiver, Sender, select};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;

use dpi::PhysicalSize;
use euclid::Point2D;
use servo::{
  AuthenticationRequest, Code, CompositionEvent, CompositionState, ConsoleLogLevel, CreateNewWebViewRequest, Cursor,
  DeviceIntPoint, DeviceIntRect, EmbedderControl, EmbedderControlId, EventLoopWaker, Image, ImeEvent as ServoImeEvent,
  InputEvent as ServoInputEvent, InputEventId, InputEventResult, KeyState, KeyboardEvent, LoadStatus, Location,
  MediaSessionActionType, MediaSessionEvent, MediaSessionPlaybackState, Modifiers, MouseButton, MouseButtonAction,
  MouseButtonEvent, MouseMoveEvent, NavigationRequest, Notification, PermissionFeature, PermissionRequest, PixelFormat,
  RenderingContext, Servo, ServoBuilder, ServoDelegate, ServoError, SimpleDialog, SoftwareRenderingContext,
  TraversalId, WebView, WebViewBuilder, WebViewDelegate, WebViewId, WebViewPoint, WheelDelta, WheelEvent, WheelMode,
  opts::Opts,
};
use url::Url;

/// Install rustls' default crypto provider (aws-lc-rs) before Servo starts.
///
/// Servo expects the embedder to do this (its own example does); when it is
/// missing, servo-net warns and quietly falls back to constructing the
/// provider itself. Installing it here keeps the TLS path explicit.
///
/// `install_default` fails only when a provider is already installed (the
/// process-wide singleton was set first) — which is the state we want, so
/// both outcomes are silent.
fn install_crypto_provider() {
  if rustls::crypto::aws_lc_rs::default_provider().install_default().is_err() {
    // A provider is already installed; nothing to do.
  }
}

/// A profile directory for one engine session: cookies, HSTS, cache, and
/// localStorage live there instead of in a fresh unmanaged temp dir per run.
///
/// Servo falls back to `tempfile::tempdir()` when no config dir is given, and
/// a fresh dir every run also means nothing persists between sessions. The
/// handle owns the directory: it is deleted when the session ends, which is
/// the right lifecycle for a proof-of-life run. A real browser window would
/// point `config_dir` at a persistent profile path instead.
fn create_profile_dir() -> Option<tempfile::TempDir> {
  match tempfile::tempdir() {
    Ok(dir) => {
      log::debug!("engine profile dir: {}", dir.path().display());
      Some(dir)
    }
    Err(error) => {
      log::warn!("could not create a profile directory: {error}; running with Servo's temp-dir fallback");
      None
    }
  }
}

/// Per-view rendering context state: the surface a view owns and the view
/// serving it. A view must own its context — Servo's `resize` resizes *every*
/// webview sharing a context (`Painter::resize_rendering_context`), so one
/// shared surface would make resizing one tab resize all of them.
pub(crate) struct ViewSurface {
  /// Kept alive so the view's surface survives: the `WebView` holds only a
  /// weak interest in the context, so dropping this `Rc` would destroy the
  /// surface the view is rendering into. Also read back each iteration to
  /// export the view's rendered frame (`paint_views`).
  pub(crate) context: Rc<SoftwareRenderingContext>,
  pub(crate) webview: WebView,
  /// Whether the first frame has already been exported and logged. The log
  /// proves the render -> readback -> store chain works for this view once,
  /// without flooding the log on every repaint after it.
  exported_first_frame: bool,
  /// Whether the "nothing rendered yet" skip has already been logged for
  /// this view. The export loop spins continuously, so an un-latched log
  /// would flood; once per view is enough to tell an operator (at debug
  /// level) that rendering has not produced a frame yet. If this appears
  /// but "exported first frame" never does, the page never drew.
  logged_missing_render: bool,
}

/// Create the rendering context for one view at `size`, failing closed like
/// the worker's other per-view failures: the caller reports a terminal load
/// failure rather than crashing the worker.
fn create_context(size: PhysicalSize<u32>) -> Result<Rc<SoftwareRenderingContext>, ()> {
  match SoftwareRenderingContext::new(size) {
    Ok(context) => Ok(Rc::new(context)),
    Err(_) => Err(()),
  }
}

/// Waker: Servo calls this from any thread when it wants the event loop
/// poked. The loop lives on the worker thread, so the waker cannot touch it
/// directly; it sends a unit message that the `select!` picks up.
struct ChannelWaker(Sender<()>);

impl EventLoopWaker for ChannelWaker {
  fn clone_box(&self) -> Box<dyn EventLoopWaker> {
    Box::new(ChannelWaker(self.0.clone()))
  }

  fn wake(&self) {
    // A failed send means the worker is gone; dropping the wake is correct.
    let _ = self.0.send(());
  }
}

/// Bound on how many unanswered permission requests one view may hold for a
/// single permission before further arrivals are refused at the seam.
///
/// While a prompt is pending, content can re-call a permission-gated API in
/// a loop — geolocation, for one, sends a fresh request per call until the
/// decision lands — and Servo forwards every one to the embedder. The cap
/// bounds that growth so a misbehaving page cannot expand engine memory
/// without limit (ADR-0005's backpressure principle, applied to held
/// requests rather than the event queue). Overflow is refused, never
/// queued: the caller answers it with Servo's default, which is deny.
const MAX_PENDING_PERMISSIONS_PER_KEY: usize = 16;

/// What holding a newly arrived request (permission or authentication)
/// decided.
enum Hold<R> {
  /// Held as the first request for its key: the broker should prompt (one
  /// [`Event::PermissionRequested`] / [`Event::AuthenticationRequested`]).
  Prompted,
  /// Held behind an already-pending decision for the same key: no second
  /// prompt — the broker's single decision answers every held request.
  Queued,
  /// Not held: the cap is reached. The request comes back so the caller can
  /// refuse it (deny for permissions, cancel for authentication) rather
  /// than have the store drop it silently.
  Refused(R),
}

/// Unanswered permission requests held between Servo and the broker.
///
/// Servo hands the embedder one [`PermissionRequest`] per content request
/// and expects exactly one answer per request — the synchronous prompt path
/// even blocks the page's script thread until the answer arrives. The
/// broker's decision can take arbitrarily long (the user is thinking), so
/// requests are held here until `GrantPermission`/`RevokePermission`
/// resolves them, or the view closes and they are forgotten: dropping a
/// request answers it with Servo's default, which is deny. Every path that
/// cannot reach a decision is fail-closed by construction.
///
/// Every request held under one `(view, permission)` key is answered
/// together, in arrival order: a page that called a gated API repeatedly
/// while the prompt was pending gets every call answered by the single
/// decision, matching browser behavior (and the broker's no-second-prompt
/// contract).
///
/// Generic over the request type so the hold/dedupe/cap/prune policy is
/// unit-testable without Servo's internals — [`PermissionRequest`] cannot
/// be constructed outside the `servo` crate.
struct PermissionStore<R> {
  held: HashMap<(ViewId, Permission), Vec<R>>,
}

impl<R> Default for PermissionStore<R> {
  fn default() -> Self {
    Self { held: HashMap::new() }
  }
}

impl<R> PermissionStore<R> {
  /// Hold `request` under its key, enforcing [`MAX_PENDING_PERMISSIONS_PER_KEY`].
  fn hold(&mut self, view: ViewId, permission: Permission, request: R) -> Hold<R> {
    if self.held.get(&(view, permission)).map_or(0, Vec::len) >= MAX_PENDING_PERMISSIONS_PER_KEY {
      return Hold::Refused(request);
    }
    let entry = self.held.entry((view, permission)).or_default();
    let first = entry.is_empty();
    entry.push(request);
    if first { Hold::Prompted } else { Hold::Queued }
  }

  /// Take every held request for `(view, permission)`, in arrival order, and
  /// remove the key. An empty result means nothing was pending: the
  /// decision was stale.
  fn resolve(&mut self, view: ViewId, permission: Permission) -> Vec<R> {
    self.held.remove(&(view, permission)).unwrap_or_default()
  }

  /// Discard every held request for `view` — the view is gone, so its
  /// requests can never be decided. They are returned so the caller drops
  /// them (for Servo requests, dropping answers with the default: deny).
  fn forget_view(&mut self, view: ViewId) -> Vec<R> {
    let mut forgotten = Vec::new();
    self.held.retain(|(held_view, _), requests| {
      if *held_view == view {
        forgotten.append(requests);
        false
      } else {
        true
      }
    });
    forgotten
  }
}

/// Bound on how many unanswered authentication requests one view may hold
/// *in total* — across every url and proxy flag — before further arrivals
/// are refused at the seam.
///
/// Permissions get a per-key cap because their vocabulary is closed: five
/// variants, so five keys per view at most. Authentication keys are open
/// urls — an iframe farm of 401-ing hosts mints a fresh key for every host
/// — so the bound has to be per-view or a hostile page grows engine memory
/// without limit. Overflow is refused, never queued: the caller drops the
/// request, which answers it with "no credentials" (fail-closed).
const MAX_PENDING_AUTHENTICATIONS_PER_VIEW: usize = 16;

/// Unanswered authentication requests held between Servo and the broker.
///
/// Structurally a [`PermissionStore`] with one difference that matters for
/// security: the cap is per view *in total*, not per key (see
/// [`MAX_PENDING_AUTHENTICATIONS_PER_VIEW`]). Servo's contract for
/// [`AuthenticationRequest`] mirrors permissions — dropping a request
/// answers it with "no credentials", never a hang — so every path that
/// cannot reach a decision (overflow, close) fails closed by construction.
///
/// Generic over the request type so the hold/dedupe/cap/prune policy is
/// unit-testable without Servo's internals — [`AuthenticationRequest`]
/// cannot be constructed outside the `servo` crate.
struct AuthenticationStore<R> {
  /// Requests grouped per view, keyed by `(url, for_proxy)` within it.
  held: HashMap<ViewId, HashMap<(String, bool), Vec<R>>>,
}

impl<R> Default for AuthenticationStore<R> {
  fn default() -> Self {
    Self { held: HashMap::new() }
  }
}

impl<R> AuthenticationStore<R> {
  /// Total held requests across every key of one view.
  fn view_total(&self, view: ViewId) -> usize {
    self.held.get(&view).map_or(0, |keys| keys.values().map(Vec::len).sum())
  }

  /// Hold `request` under its `(view, (url, for_proxy))` key, enforcing
  /// [`MAX_PENDING_AUTHENTICATIONS_PER_VIEW`] on the view's total.
  fn hold(&mut self, view: ViewId, url: String, for_proxy: bool, request: R) -> Hold<R> {
    if self.view_total(view) >= MAX_PENDING_AUTHENTICATIONS_PER_VIEW {
      return Hold::Refused(request);
    }
    let entry = self.held.entry(view).or_default().entry((url, for_proxy)).or_default();
    let first = entry.is_empty();
    entry.push(request);
    if first { Hold::Prompted } else { Hold::Queued }
  }

  /// Take every held request for `(view, url, for_proxy)`, in arrival order,
  /// and remove the key. An empty result means nothing was pending: the
  /// answer was stale.
  fn resolve(&mut self, view: ViewId, url: &str, for_proxy: bool) -> Vec<R> {
    let answered = self
      .held
      .get_mut(&view)
      .and_then(|keys| keys.remove(&(url.to_owned(), for_proxy)))
      .unwrap_or_default();
    // Drop the view's entry when nothing is pending under it any more; the
    // borrow above has ended, so removing here is sound.
    let empty = self.held.get(&view).is_some_and(HashMap::is_empty);
    if empty {
      self.held.remove(&view);
    }
    answered
  }

  /// Discard every held request for `view` — the view is gone, so its
  /// requests can never be answered. They are returned so the caller drops
  /// them (dropping answers with "no credentials": fail-closed).
  fn forget_view(&mut self, view: ViewId) -> Vec<R> {
    self
      .held
      .remove(&view)
      .map(|keys| keys.into_values().flatten().collect())
      .unwrap_or_default()
  }
}

/// Bound on how many unanswered JavaScript dialogs one view may hold *in
/// total* before further arrivals are refused at the seam.
///
/// Same rationale as [`MAX_PENDING_AUTHENTICATIONS_PER_VIEW`]: dialogs are
/// per-call (a page looping on `alert()` mints one per iteration), so a
/// per-view bound is what stops a runaway script growing engine memory
/// without limit. Overflow is refused, never queued: the caller drops the
/// control, and Servo's Drop semantics resolve it (alert: acknowledged,
/// confirm/prompt: cancelled) — fail-safe, never a hang.
const MAX_HELD_DIALOGS_PER_VIEW: usize = 16;

/// The outcome of holding a JavaScript dialog at the seam.
enum HoldDialog<R> {
  /// Held; `dialog_id` is the per-view id the broker correlates the
  /// shell's answer with.
  Held { dialog_id: u64 },
  /// Not held: the cap (or the id space) is reached. The control comes back
  /// so the caller can drop it — which resolves the dialog through Servo's
  /// Drop semantics (alert: acknowledged, confirm/prompt: cancelled),
  /// never a hang.
  Refused(R),
}

/// One held JavaScript dialog: what the shell's answer must be routed
/// through until the decision arrives, the engine withdraws it, or the view
/// closes.
struct HeldDialog<R, C> {
  /// The adapter-allocated wire id: monotonic per view, meaningful only
  /// alongside the view id.
  dialog_id: u64,
  /// Servo's own control id, used solely to match
  /// `hide_embedder_control` withdrawals internally — it never crosses the
  /// seam (engine internals stay inside the adapter).
  control_id: C,
  /// What the page called (`alert`/`confirm`/`prompt`), needed to judge a
  /// decision before the dialog leaves the store.
  kind: DialogKind,
  /// The Servo control itself, held until answered: dropping it resolves
  /// the dialog through Servo's Drop semantics.
  control: R,
}

/// Unanswered JavaScript dialogs held between Servo and the broker.
///
/// Unlike permissions and authentications there is no dedup key: every
/// `alert`/`confirm`/`prompt` invocation is its own dialog with its own
/// adapter-allocated id ([`Self::hold`]), because each call blocks the
/// page's script until *that* dialog is answered. Servo hands the embedder
/// the dialog control and expects an answer through it — `confirm` or
/// `dismiss`, or a drop, whose Drop semantics resolve every kind (alert:
/// Ok; confirm/prompt: Cancel) — so every path that cannot reach a decision
/// (overflow, withdrawal, close) resolves the page rather than hanging it.
///
/// Generic over the control payload `R` and Servo's control-id type `C` so
/// the hold/cap/id-allocation/withdrawal policy is unit-testable without
/// Servo's internals — the dialog types cannot be constructed outside the
/// `servo` crate.
struct DialogStore<R, C> {
  /// Held dialogs per view, in arrival order.
  held: HashMap<ViewId, VecDeque<HeldDialog<R, C>>>,
  /// The next wire id to allocate per view (absent means none allocated
  /// yet); monotonic for the life of the view so an id is never reused
  /// while it could still be live. Pruned with the view.
  next_dialog_id: HashMap<ViewId, u64>,
}

impl<R, C> Default for DialogStore<R, C> {
  fn default() -> Self {
    Self {
      held: HashMap::new(),
      next_dialog_id: HashMap::new(),
    }
  }
}

impl<R, C> DialogStore<R, C> {
  /// Hold `control` for the view, allocating its wire id. Enforces
  /// [`MAX_HELD_DIALOGS_PER_VIEW`]; a refused control comes back for the
  /// caller to drop (Servo's Drop semantics resolve it, never a hang).
  fn hold(&mut self, view: ViewId, control_id: C, kind: DialogKind, control: R) -> HoldDialog<R> {
    if self.held.get(&view).map_or(0, VecDeque::len) >= MAX_HELD_DIALOGS_PER_VIEW {
      return HoldDialog::Refused(control);
    }
    // `checked_add` so id-space exhaustion is an explicit refusal, never a
    // wrap that could recycle an id this view still holds. Unreachable in
    // practice: a page would have to raise one dialog per u64.
    let counter = self.next_dialog_id.entry(view).or_insert(0);
    let Some(dialog_id) = counter.checked_add(1) else {
      return HoldDialog::Refused(control);
    };
    *counter = dialog_id;
    self.held.entry(view).or_default().push_back(HeldDialog {
      dialog_id,
      control_id,
      kind,
      control,
    });
    HoldDialog::Held { dialog_id }
  }

  /// The kind of the dialog held under `dialog_id`, without popping: a
  /// decision must be judged against it *before* the dialog leaves the
  /// store, because an invalid one (an alert asked to cancel, a prompt
  /// accepted without text) has to stay held for the shell to correct.
  fn peek_kind(&self, view: ViewId, dialog_id: u64) -> Option<DialogKind> {
    self
      .held
      .get(&view)?
      .iter()
      .find(|entry| entry.dialog_id == dialog_id)
      .map(|entry| entry.kind)
  }

  /// Take the dialog held under `dialog_id` and remove it. `None` means
  /// nothing was held: the decision was stale.
  fn remove(&mut self, view: ViewId, dialog_id: u64) -> Option<R> {
    let removed = match self.held.get_mut(&view) {
      Some(entries) => {
        let index = entries.iter().position(|entry| entry.dialog_id == dialog_id)?;
        // The index is this queue's own, so the removal cannot fail —
        // mapped rather than unwrapped.
        entries.remove(index).map(|entry| entry.control)
      }
      None => return None,
    };
    // Drop the view's queue when nothing is held under it any more; the
    // borrow above has ended, so removing here is sound. (The id counter
    // stays: ids are never reused while the view lives.)
    let empty = self.held.get(&view).is_some_and(VecDeque::is_empty);
    if empty {
      self.held.remove(&view);
    }
    removed
  }

  /// Discard every held dialog for `view` — the view is gone, so its
  /// dialogs can never be answered. They are returned so the caller drops
  /// them (dropping resolves each through Servo's Drop semantics: alert
  /// acknowledged, confirm/prompt cancelled). The id counter goes with
  /// them, keeping the per-view state bounded with the rest.
  fn forget_view(&mut self, view: ViewId) -> Vec<R> {
    self.next_dialog_id.remove(&view);
    self
      .held
      .remove(&view)
      .map(|entries| entries.into_iter().map(|entry| entry.control).collect())
      .unwrap_or_default()
  }
}

impl<R, C: PartialEq> DialogStore<R, C> {
  /// Withdraw a dialog Servo has hidden (`hide_embedder_control`): take it
  /// out of the store by its internal control id and return its wire id
  /// with the control, for the caller to drop (Drop semantics resolve it)
  /// and announce. `None` when the view holds nothing under that control —
  /// an unheld control (a picker, an input method) or a stale withdrawal.
  fn hide(&mut self, view: ViewId, control_id: C) -> Option<(u64, R)> {
    let hidden = match self.held.get_mut(&view) {
      Some(entries) => {
        let index = entries.iter().position(|entry| entry.control_id == control_id)?;
        // As in `remove`: the removal cannot fail, and is mapped, not unwrapped.
        entries.remove(index).map(|entry| (entry.dialog_id, entry.control))
      }
      None => return None,
    };
    // Drop the view's queue when nothing is held under it any more, as in
    // `remove` (the id counter stays).
    let empty = self.held.get(&view).is_some_and(VecDeque::is_empty);
    if empty {
      self.held.remove(&view);
    }
    hidden
  }
}

/// Per-view monotonic notification wire ids — the id-allocation policy of
/// [`DialogStore`], without its held-control bookkeeping (a notification
/// blocks nothing, so nothing is held waiting on the id).
///
/// Separate and payload-free so the allocation policy stays unit-testable
/// without Servo's internals: ids are allocated per view and monotonic for
/// the life of the view (never reused while it lives, so a shell can trust
/// an id to name exactly one notice), and pruned when the view closes.
#[derive(Default)]
struct NotificationIds {
  /// The next wire id to allocate per view (absent means none allocated
  /// yet); pruned with the view.
  next: HashMap<ViewId, u64>,
}

impl NotificationIds {
  /// Allocate the next wire id for `view`. `None` only on id-space
  /// exhaustion — unreachable in practice (a page would have to mint one
  /// notification per u64), but checked rather than wrapped so a recycled
  /// id can never meet a stale dismissal. The caller drops the notice.
  fn allocate(&mut self, view: ViewId) -> Option<u64> {
    let counter = self.next.entry(view).or_insert(0);
    let id = counter.checked_add(1)?;
    *counter = id;
    Some(id)
  }

  /// Forget `view`'s counter: the view is gone, so its ids can never be
  /// correlated with anything again, and the per-view state stays bounded
  /// with the rest.
  fn forget(&mut self, view: ViewId) {
    self.next.remove(&view);
  }
}

/// Map one of Servo's context-menu items onto the protocol's shape.
///
/// `None` for the editing actions (cut/copy/paste/select-all): this build
/// has no clipboard seam for them to ride (the protocol's
/// [`browser_protocol::ContextMenuAction`] deliberately excludes them — see
/// `docs/explanation/architecture.md#known-gaps`), and a menu item that
/// cannot do its job must not be drawn. Separators pass through as-is.
fn map_context_menu_item(item: &servo::ContextMenuItem) -> Option<browser_protocol::ContextMenuItem> {
  match item {
    servo::ContextMenuItem::Item { label, action, enabled } => Some(browser_protocol::ContextMenuItem::Item {
      label: label.clone(),
      action: map_context_menu_action(*action)?,
      enabled: *enabled,
    }),
    servo::ContextMenuItem::Separator => Some(browser_protocol::ContextMenuItem::Separator),
  }
}

/// Map a Servo context-menu action onto the protocol's. `None` for the
/// editing actions — the same exclusion as [`map_context_menu_item`]. The
/// catch-all keeps a Servo version bump from breaking the build on an action
/// rowser never intends to map.
fn map_context_menu_action(action: servo::ContextMenuAction) -> Option<browser_protocol::ContextMenuAction> {
  match action {
    servo::ContextMenuAction::GoBack => Some(browser_protocol::ContextMenuAction::GoBack),
    servo::ContextMenuAction::GoForward => Some(browser_protocol::ContextMenuAction::GoForward),
    servo::ContextMenuAction::Reload => Some(browser_protocol::ContextMenuAction::Reload),
    servo::ContextMenuAction::CopyLink => Some(browser_protocol::ContextMenuAction::CopyLink),
    servo::ContextMenuAction::OpenLinkInNewWebView => Some(browser_protocol::ContextMenuAction::OpenLinkInNewTab),
    servo::ContextMenuAction::CopyImageLink => Some(browser_protocol::ContextMenuAction::CopyImageLink),
    servo::ContextMenuAction::OpenImageInNewView => Some(browser_protocol::ContextMenuAction::OpenImageInNewTab),
    // Editing actions: no clipboard seam in this build (see docs).
    servo::ContextMenuAction::Cut
    | servo::ContextMenuAction::Copy
    | servo::ContextMenuAction::Paste
    | servo::ContextMenuAction::SelectAll => None,
  }
}

/// Map a protocol context-menu action back onto Servo's. The editing
/// actions never arrive here — they were filtered out of the announced menu
/// (see [`map_context_menu_item`]) — so every wire variant has a direct
/// counterpart. Names differ only where Servo says "view" and the protocol
/// says "tab". The reverse of [`map_context_menu_action`].
fn servo_context_menu_action(action: browser_protocol::ContextMenuAction) -> servo::ContextMenuAction {
  match action {
    browser_protocol::ContextMenuAction::GoBack => servo::ContextMenuAction::GoBack,
    browser_protocol::ContextMenuAction::GoForward => servo::ContextMenuAction::GoForward,
    browser_protocol::ContextMenuAction::Reload => servo::ContextMenuAction::Reload,
    browser_protocol::ContextMenuAction::CopyLink => servo::ContextMenuAction::CopyLink,
    browser_protocol::ContextMenuAction::OpenLinkInNewTab => servo::ContextMenuAction::OpenLinkInNewWebView,
    browser_protocol::ContextMenuAction::CopyImageLink => servo::ContextMenuAction::CopyImageLink,
    browser_protocol::ContextMenuAction::OpenImageInNewTab => servo::ContextMenuAction::OpenImageInNewView,
  }
}

/// The context menu each view currently holds open, by view id. At most
/// one per view: Servo replaces an open menu with the newest one (hiding the
/// old control first — `hide_embedder_control` matches it here), so holding
/// a second would leave a stale answer able to act on a control the engine
/// no longer holds. The wire id is allocated per view, monotonic for the
/// life of the view; Servo's own control id never crosses the seam. Pruned
/// when the view closes.
#[derive(Default)]
struct MenuStore {
  /// The next wire id to allocate per view (absent means none allocated
  /// yet); monotonic for the life of the view so a recycled id can never
  /// meet a stale answer. Pruned with the view.
  next_menu_id: HashMap<ViewId, u64>,
  /// The menu held per view, keyed by view id (a view holds at most one).
  held: HashMap<ViewId, HeldMenu>,
}

/// One held context menu: its wire id and the Servo control, which is
/// answered (`select`) or dismissed (`dismiss`) when the broker decides, or
/// dropped when the view closes — whose Drop semantics resolve every path
/// (a drop answers "no selection", never a hang).
struct HeldMenu {
  /// The adapter-allocated wire id: monotonic per view, meaningful only
  /// alongside the view id.
  menu_id: u64,
  /// The Servo control itself, held until answered: dropping it dismisses
  /// through Servo's Drop semantics.
  control: EmbedderControl,
}

impl MenuStore {
  /// Allocate the next wire id for `view` and hold the menu under it.
  /// `None` only on id-space exhaustion — unreachable in practice, but
  /// checked rather than wrapped so a recycled id can never meet a stale
  /// answer; the caller drops the control (a drop dismisses, never hangs).
  fn hold(&mut self, view: ViewId, control: EmbedderControl) -> Option<u64> {
    let counter = self.next_menu_id.entry(view).or_insert(0);
    let menu_id = counter.checked_add(1)?;
    *counter = menu_id;
    // A second open for the same view supersedes the first: drop the old
    // control (its Drop answers "no selection"), matching what Servo's own
    // replace path does.
    self.held.insert(view, HeldMenu { menu_id, control });
    Some(menu_id)
  }

  /// Take the control held under `menu_id` and remove it. `None` when
  /// nothing matched: the answer was stale (unknown view, a superseded
  /// menu's id, or an already-answered one).
  fn take(&mut self, view: ViewId, menu_id: u64) -> Option<EmbedderControl> {
    let held = self.held.get(&view)?;
    if held.menu_id != menu_id {
      return None;
    }
    self.held.remove(&view).map(|held| held.control)
  }

  /// Withdraw the menu held under `control_id`: take it out of the store
  /// and return its wire id with the control, for the caller to drop (Drop
  /// semantics dismiss it) and announce. `None` when the view holds nothing
  /// under that control — an unheld control or a stale withdrawal.
  fn take_by_control(&mut self, view: ViewId, control_id: EmbedderControlId) -> Option<(u64, EmbedderControl)> {
    let held = self.held.get(&view)?;
    if held.control.id() != control_id {
      return None;
    }
    self.held.remove(&view).map(|held| (held.menu_id, held.control))
  }

  /// Discard `view`'s menu — the view is gone, so its menu can never be
  /// answered. The control comes back for the caller to drop (a drop
  /// dismisses it; nothing hangs). The id counter goes with it, keeping the
  /// per-view state bounded with the rest.
  fn forget_view(&mut self, view: ViewId) -> Option<EmbedderControl> {
    self.next_menu_id.remove(&view);
    self.held.remove(&view).map(|held| held.control)
  }
}

/// The outcome of answering a held JavaScript dialog (see
/// [`EngineDelegate::resolve_dialog`]).
enum DialogResolve {
  /// The decision was meaningful for the dialog's kind; it was answered
  /// and removed.
  Answered,
  /// A dialog is held but the decision cannot express an answer for its
  /// kind (see [`is_valid_dialog_decision`]): it stays held so the shell
  /// can correct itself.
  Refused,
  /// Nothing was held under this id — stale, already answered, or
  /// withdrawn by the engine.
  Stale,
}

/// Map a Servo permission feature onto the protocol's [`Permission`].
///
/// [`None`] for features the protocol does not model — push, MIDI, speaker,
/// device info, background sync, Bluetooth, persistent storage, screen wake
/// locks, gamepads. The caller refuses those fail-closed rather than grant
/// by omission; when the protocol grows a matching variant, this is the one
/// place to widen the mapping (see `docs/how-to/add-a-permission.md`).
fn map_permission_feature(feature: PermissionFeature) -> Option<Permission> {
  match feature {
    PermissionFeature::Geolocation => Some(Permission::Geolocation),
    PermissionFeature::Notifications => Some(Permission::Notifications),
    PermissionFeature::Camera => Some(Permission::Camera),
    PermissionFeature::Microphone => Some(Permission::Microphone),
    // Unmodelled features refuse fail-closed. The catch-all (rather than
    // naming every unmapped variant) keeps a Servo version bump from
    // breaking the build on a variant rowser never intends to map.
    _ => None,
  }
}

/// The delegate: every Servo callback becomes a broker [`Event`], pushed
/// through the same bounded queue the stub uses so backpressure is identical
/// whether the engine is real or not.
pub(crate) struct EngineDelegate {
  /// Servo hands the delegate the `WebView` back, not our broker id; this
  /// reverse map is how a callback finds the id to attribute the event to.
  id_by_view: Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  queue: Rc<RefCell<VecDeque<Event>>>,
  /// Views content closed via `window.close()`, awaiting teardown: Servo's
  /// contract puts removal on the embedder, but the views map lives in
  /// [`run`], so the delegate records the id here and the loop reaps it
  /// after the spin that produced the callback.
  closed: RefCell<Vec<ViewId>>,
  /// Driver input events awaiting their completion ack (ADR-0006): keyed by
  /// Servo's event id, holding the view the event belongs to (so a view's
  /// events can be pruned when it closes) and the sender the WebDriver
  /// server is waiting on. Released from `notify_input_event_handled`.
  pending_input: RefCell<HashMap<InputEventId, (WebViewId, Sender<()>)>>,
  /// Permission requests from content awaiting the broker's decision, held
  /// per `(view, permission)` until `GrantPermission`/`RevokePermission`
  /// answers them or the view closes (see [`PermissionStore`]).
  pending_permissions: RefCell<PermissionStore<PermissionRequest>>,
  /// Authentication requests from content awaiting the broker's answer, held
  /// per `(view, (url, for_proxy))` until `SupplyCredentials`/
  /// `CancelAuthentication` answers them or the view closes (see
  /// [`AuthenticationStore`]).
  pending_authentications: RefCell<AuthenticationStore<AuthenticationRequest>>,
  /// JavaScript dialogs from content awaiting the broker's decision, held
  /// per view until `DialogDecision` answers them, the engine withdraws
  /// them (`hide_embedder_control`), or the view closes (see
  /// [`DialogStore`]).
  pending_dialogs: RefCell<DialogStore<EmbedderControl, EmbedderControlId>>,
  /// Context menus open over views awaiting the broker's decision, held
  /// per view until `ContextMenuAction`/`ContextMenuDismissed` answers them,
  /// the engine withdraws one (`hide_embedder_control`), or the view closes
  /// (see [`MenuStore`]).
  pending_menus: RefCell<MenuStore>,
  /// The input-method control each view currently has shown, by view id.
  /// Servo shows the control when an editable element takes focus and hides
  /// it on blur; the map is how `hide_embedder_control` recognizes "this is
  /// the input method" (and so which hide ends the composition context)
  /// without guessing. Pruned when the view closes.
  ime_controls: RefCell<HashMap<ViewId, EmbedderControlId>>,
  /// Last-pushed back/forward availability per view (`(can_go_back,
  /// can_go_forward)`), used to dedupe `Event::HistoryState` pushes: the
  /// engine reports the same availability on every history change, and a
  /// pushState loop or a multi-entry traversal must not flood the bounded
  /// queue. Pruned when the view closes.
  history_state: RefCell<HashMap<ViewId, (bool, bool)>>,
  /// The next notification wire id to allocate per view (see
  /// [`NotificationIds`]). Pruned when the view closes.
  notification_ids: RefCell<NotificationIds>,
}

impl WebViewDelegate for EngineDelegate {
  fn notify_url_changed(&self, webview: WebView, url: Url) {
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::UrlChanged {
        id,
        url: url.to_string(),
      });
    }
  }

  fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::TitleChanged {
        id,
        title: title.unwrap_or_default(),
      });
    }
  }

  fn notify_status_text_changed(&self, webview: WebView, status: Option<String>) {
    if let Some(id) = self.lookup(&webview) {
      // Servo dedupes at the source (`set_status_text` returns early on an
      // unchanged value), so no adapter-side dedup map is needed here.
      // The text is content-supplied: log the size only, never the text.
      let text = status.unwrap_or_default();
      log::debug!("view {id}: status text changed ({} bytes)", text.len());
      self.push(Event::StatusTextChanged { id, text });
    }
  }

  fn notify_fullscreen_state_changed(&self, webview: WebView, fullscreen: bool) {
    if let Some(id) = self.lookup(&webview) {
      // Servo forwards this unconditionally; the bool is the whole truth —
      // there is no getter to query afterwards.
      log::debug!("view {id}: fullscreen state {fullscreen}");
      self.push(Event::FullscreenChanged { id, fullscreen });
    }
  }

  fn notify_cursor_changed(&self, _webview: WebView, _cursor: Cursor) {
    // Deliberately not driven: the shells have no window-cursor API to
    // render with (iced 0.14 exposes no cursor surface at all), and a
    // ~37-variant cursor enum on the wire that nothing can act on would be
    // a capability that cannot do its job. Revisit when a shell grows one.
  }

  fn notify_animating_changed(&self, _webview: WebView, _animating: bool) {
    // Deliberately a no-op: Servo asks embedders to keep spinning while
    // content animates, and `run` already spins on every iteration with a
    // paint after each one. There is no spinner UI here to drive.
  }

  fn notify_favicon_changed(&self, webview: WebView) {
    let Some(id) = self.lookup(&webview) else {
      return;
    };
    // Publish like a frame: RGBA bytes into the store under the view's
    // stable name, event carrying only name and size. Any failure reports
    // "no icon" rather than announcing pixels nobody holds.
    let handle = match webview.favicon().as_deref() {
      Some(icon) => {
        let name = favicon_store_name(id);
        // The stored bytes are always RGBA8, whatever format Servo handed
        // over; the size describes what lands in the store, not the source.
        let size = u64::from(icon.width) * u64::from(icon.height) * 4;
        let published = match favicon_to_rgba(icon) {
          Some(pixels) => browser_frames::put(&name, icon.width, icon.height, pixels),
          None => false,
        };
        if published {
          Some(browser_protocol::FrameHandle::SharedMemory { name, size })
        } else {
          log::warn!("view {id}: favicon could not be published; reporting none");
          browser_frames::remove(&name);
          None
        }
      }
      // Servo notifies on None → Some and Some → None changes (only
      // None → None is silent), so a missing icon here is a real "page has
      // no icon any more": drop the cached entry and announce that.
      None => {
        browser_frames::remove(&favicon_store_name(id));
        None
      }
    };
    self.push(Event::FaviconChanged { id, handle });
  }

  fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
    if let Some(id) = self.lookup(&webview) {
      // Log the raw status: a load that never leaves `Started` (or never
      // reaches `Complete`) is the first thing to check when a tab stays
      // blank, and the event alone carries no detail beyond the mapped state.
      log::info!("view {id}: load status {status:?}");
      self.push(Event::LoadState {
        id,
        state: map_load_status(status),
      });
    }
  }

  fn notify_history_changed(&self, webview: WebView, _entries: Vec<Url>, _current: usize) {
    // The entry list itself is not broker material — availability is.
    self.announce_history(&webview);
  }

  fn notify_traversal_complete(&self, webview: WebView, _traversal_id: TraversalId) {
    self.announce_history(&webview);
  }

  fn notify_media_session_event(&self, webview: WebView, event: MediaSessionEvent) {
    if let Some(id) = self.lookup(&webview) {
      match event {
        MediaSessionEvent::SetMetadata(metadata) => self.push(Event::MediaMetadata {
          id,
          title: metadata.title,
          artist: metadata.artist,
          album: metadata.album,
        }),
        MediaSessionEvent::PlaybackStateChange(state) => self.push(Event::MediaPlaybackState {
          id,
          state: map_playback_state(state),
        }),
        // Position updates ride the media clock and would flood the bounded
        // queue with a freshest-wins value; the protocol defers them until a
        // seek UI needs them (see `Event::MediaMetadata`). Dropping here is
        // the same conservative collapse as `map_load_status`.
        MediaSessionEvent::SetPositionState(_) => {}
      }
    }
  }

  fn show_console_message(&self, webview: WebView, level: ConsoleLogLevel, message: String) {
    let Some(id) = self.lookup(&webview) else {
      return;
    };
    // The message is content-supplied text and may carry anything the page
    // printed, including secrets: log the level and size only, never the
    // text. The event itself rides to the broker, which records it in the
    // tab's bounded ring; shells present it where the user asked for
    // console output (the console shell streams it to stdout).
    let level = map_console_level(level);
    log::debug!("view {id}: console {:?} message ({} bytes)", level, message.len());
    self.push(Event::ConsoleMessage {
      id,
      level,
      text: message,
    });
  }

  fn show_notification(&self, webview: WebView, notification: Notification) {
    let Some(id) = self.lookup(&webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): there is nothing to correlate the notice with. A dropped
      // notification blocks nothing — the page moves on either way.
      log::warn!("dropping a notification from an unknown view");
      return;
    };
    let Some(notification_id) = self.notification_ids.borrow_mut().allocate(id) else {
      // Id-space exhaustion: drop rather than wrap, so a recycled id can
      // never meet a stale dismissal (see `NotificationIds`).
      log::warn!("view {id}: notification id space exhausted; dropping the notice");
      return;
    };
    // Sparse log: ids and sizes only — the title and body are
    // content-supplied text a page can mint at will, and they may carry
    // anything (amplification precedent in `request_navigation`).
    log::debug!(
      "view {id}: notification {notification_id} requested ({} + {} bytes)",
      notification.title.len(),
      notification.body.len()
    );
    self.push(Event::NotificationRequested {
      id,
      notification_id,
      title: notification.title,
      body: notification.body,
    });
  }

  fn notify_crashed(&self, webview: WebView, _reason: String, _backtrace: Option<String>) {
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::Crashed { id });
    }
  }

  fn notify_new_frame_ready(&self, _webview: WebView) {
    // Servo signals "a frame may be ready" here, but the adapter exports
    // frames proactively in `paint_views` after every loop iteration
    // instead: the delegate has no access to the views map (it lives in
    // `run`), and a per-iteration paint is the same cadence Servo's own
    // example uses. This callback stays a no-op on purpose.
  }

  fn notify_closed(&self, webview: WebView) {
    // Content closed the browsing context itself (e.g. `window.close()`).
    // Servo's contract puts removal on the embedder, and the broker never
    // sends `CloseView` for this view — its only signal is the failure
    // report below, which is ambiguous with a failed load — so the id is
    // recorded here and [`run`] reaps the surface after the spin. Without
    // the reap, the dead view would keep being painted and frame-exported
    // on every iteration.
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::LoadState {
        id,
        state: LoadState::Failed,
      });
      self.closed.borrow_mut().push(id);
      // Input events for this view can never be handled now; drop their
      // senders so the server's wait ends immediately (it ignores a
      // disconnected receiver) instead of blocking on an ack that can
      // never come.
      self
        .pending_input
        .borrow_mut()
        .retain(|_, (pending_view_id, _)| *pending_view_id != webview.id());
      // The view's permission requests can never be decided now;
      // forgetting them drops each request, and Servo answers a dropped
      // request with its default — deny. Fail-closed, and the broker is
      // not told about a view that no longer exists.
      let forgotten = self.pending_permissions.borrow_mut().forget_view(id);
      if !forgotten.is_empty() {
        log::debug!(
          "view {id}: dropped {} pending permission request(s) on close",
          forgotten.len()
        );
      }
      // Same for authentication requests: dropping each one answers it
      // with "no credentials" — fail-closed, and the broker is not told
      // about a view that no longer exists.
      let forgotten_auth = self.pending_authentications.borrow_mut().forget_view(id);
      if !forgotten_auth.is_empty() {
        log::debug!(
          "view {id}: dropped {} pending authentication request(s) on close",
          forgotten_auth.len()
        );
      }
      // Same for held dialogs: dropping each one resolves it through
      // Servo's Drop semantics (alert acknowledged, confirm/prompt
      // cancelled) — never a hang — and the broker is not told about a
      // view that no longer exists.
      let forgotten_dialogs = self.pending_dialogs.borrow_mut().forget_view(id);
      if !forgotten_dialogs.is_empty() {
        log::debug!("view {id}: dropped {} held dialog(s) on close", forgotten_dialogs.len());
      }
      // Same for a held menu: dropping it dismisses through Servo's Drop
      // semantics ("no selection") — never a hang.
      if self.pending_menus.borrow_mut().forget_view(id).is_some() {
        log::debug!("view {id}: dropped the held menu on close");
      }
      // The view's input-method record: a closed view has no IME context,
      // and there is nothing to announce about it. Drop it so the map stays
      // bounded with the other per-view state.
      self.ime_controls.borrow_mut().remove(&id);
      // Availability for a dead view has nowhere to be reported; drop it
      // so the map stays bounded with the other per-view state.
      self.history_state.borrow_mut().remove(&id);
      // Same for the view's notification id counter: its ids can never be
      // correlated with anything again, and dropping them keeps the state
      // bounded (ids are never reused while a view lives — see
      // `NotificationIds`).
      self.notification_ids.borrow_mut().forget(id);
    }
  }

  fn notify_input_event_handled(&self, _webview: WebView, event_id: InputEventId, _result: InputEventResult) {
    // Release the driver's wait for this event (one-ack-per-event contract
    // and the servoshell comparison: see `webdriver.rs`).
    if let Some((_, ack)) = self.pending_input.borrow_mut().remove(&event_id) {
      let _ = ack.send(());
    }
  }

  fn request_navigation(&self, webview: WebView, request: NavigationRequest) {
    // Servo routes every script-requested top-level navigation here — the
    // constellation's `schedule_navigation` sends it to the embedder — and
    // the trait's default implementation is an empty body whose dropped
    // `NavigationRequest` answers with *allow* (Servo 0.9's Drop impl). So
    // not implementing this callback would let a page navigate itself
    // anywhere: the embedder-initiated loads (`webview.load()`) deliberately
    // bypass `schedule_navigation`, and their URL policy lives in the shells
    // (re-applied in `webdriver.rs` for driver loads). This gate applies the
    // same policy to the script path. The view mapping is event-routing
    // bookkeeping only — URL policy does not depend on it, so the decision
    // stands even when the lookup races teardown; a deny costs a dying view
    // nothing.
    if browser_sandbox::validate_navigable_url(request.url.as_str()) {
      request.allow();
    } else {
      // The URL is page-controlled: log its scheme and size, never the
      // string itself — echoing an oversized hostile URL into the log is
      // amplification, and the validator may have refused it on that size.
      let view = self
        .lookup(&webview)
        .map_or_else(|| "?".to_owned(), |id| id.to_string());
      log::warn!(
        "view {view}: refusing script navigation to a {} URL ({} bytes)",
        request.url.scheme(),
        request.url.as_str().len()
      );
      request.deny();
    }
  }

  fn request_create_new(&self, parent_webview: WebView, _request: CreateNewWebViewRequest) {
    // window.open and friends. rowser's view lifecycle belongs to the
    // broker — view ids arrive with `CreateView` commands, tabs are what
    // the shells display — so the protocol has no event for the engine to
    // announce a view it created on its own. Servo's contract makes an
    // ignored request mean "no new webview": dropping it here answers that
    // way deliberately, `window.open()` returns null per spec, and the
    // requesting page is otherwise unaffected. The trait default (an empty
    // body) blocked popups by accident; this decides to. Opening them for
    // real needs an engine-requested-view protocol event plus shell UI to
    // accept or refuse — a capability decision, not a seam fix (ADR-0016).
    if let Some(id) = self.lookup(&parent_webview) {
      log::debug!("view {id}: blocked window.open (the protocol has no engine-requested view)");
    }
  }

  fn request_permission(&self, webview: WebView, request: PermissionRequest) {
    let Some(id) = self.lookup(&webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): refuse fail-closed instead of leaving Servo waiting on
      // its default.
      log::warn!("denying a permission request from an unknown view");
      request.deny();
      return;
    };
    let feature = request.feature();
    let Some(permission) = map_permission_feature(feature) else {
      // Servo names capabilities the protocol does not model (push, MIDI,
      // ...). Refusing is fail-closed and honest: the broker cannot decide
      // on a permission it cannot represent.
      log::warn!("view {id}: content requested {feature:?}, which the protocol does not model; denying");
      request.deny();
      return;
    };
    let held = self.pending_permissions.borrow_mut().hold(id, permission, request);
    match held {
      Hold::Prompted => {
        // One prompt per pending decision: repeats while the broker
        // deliberates are held (and answered by the same decision) without
        // queueing another event.
        self.push(Event::PermissionRequested { id, permission });
      }
      Hold::Queued => {}
      Hold::Refused(request) => {
        // Overflow past the per-key cap: refuse rather than grow engine
        // memory on behalf of a loop-calling page (see the cap's docs).
        log::warn!("view {id}: at the pending-request cap for {permission:?}; denying the excess");
        request.deny();
      }
    }
  }

  fn request_authentication(&self, webview: WebView, request: AuthenticationRequest) {
    let Some(id) = self.lookup(&webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): cancelling fail-closed instead of leaving Servo waiting.
      // Dropping the request is the answer — "no credentials".
      log::warn!("cancelling an authentication request from an unknown view");
      return;
    };
    // The key fields ride out of the request before it is held: the request
    // itself is the answer vehicle, and every path that cannot hold it
    // answers by dropping ("no credentials"), never by hanging.
    let url = request.url().to_string();
    let for_proxy = request.for_proxy();
    match self
      .pending_authentications
      .borrow_mut()
      .hold(id, url.clone(), for_proxy, request)
    {
      Hold::Prompted => {
        // One prompt per pending decision: repeats while the broker
        // deliberates are held (and answered by the same decision) without
        // queueing another event. The url is page-controlled text and is
        // never logged (amplification precedent in `request_navigation`).
        self.push(Event::AuthenticationRequested { id, url, for_proxy });
      }
      Hold::Queued => {}
      Hold::Refused(request) => {
        // Overflow past the per-view cap: cancel rather than grow engine
        // memory on behalf of a loop-challenging page (see the cap's docs).
        log::warn!("view {id}: at the pending-authentication cap; cancelling the excess");
        drop(request);
      }
    }
  }

  fn show_embedder_control(&self, webview: WebView, control: EmbedderControl) {
    // Three kinds of control ride this seam into rowser's policy: input
    // methods (an editable element took focus — see `note_input_method_
    // shown`), context menus (a right-click on web content — see
    // `note_context_menu_shown`), and script dialogs (`alert`/`confirm`/
    // `prompt`). Every other control — select/color/file pickers, tooltips
    // — is left to Servo's default: the catch-all drops it at scope end,
    // exactly what the trait's empty-body default does.
    if let EmbedderControl::InputMethod(input_method) = &control {
      self.note_input_method_shown(&webview, input_method.id());
      return;
    }
    // The menu path takes ownership of the control: the store holds it until
    // the shell answers, and Servo's Drop semantics resolve every path that
    // cannot reach an answer (a drop dismisses — never a hang).
    if let EmbedderControl::ContextMenu(menu) = control {
      self.note_context_menu_shown(&webview, menu);
      return;
    }
    let (kind, message, default_value) = match &control {
      EmbedderControl::SimpleDialog(SimpleDialog::Alert(alert)) => {
        (DialogKind::Alert, alert.message().to_owned(), String::new())
      }
      EmbedderControl::SimpleDialog(SimpleDialog::Confirm(confirm)) => {
        (DialogKind::Confirm, confirm.message().to_owned(), String::new())
      }
      EmbedderControl::SimpleDialog(SimpleDialog::Prompt(prompt)) => (
        DialogKind::Prompt,
        prompt.message().to_owned(),
        prompt.current_value().to_owned(),
      ),
      _ => return,
    };
    let Some(id) = self.lookup(&webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): dropping the control resolves the dialog through
      // Servo's Drop semantics (alert acknowledged, confirm/prompt
      // cancelled) — never a hang — but there is nothing to correlate an
      // answer with.
      log::warn!("dropping a dialog from an unknown view");
      return;
    };
    // Correlate before moving the control: `id()` borrows it. The wire id
    // (`dialog_id`) is allocated per view, monotonic — Servo's own control
    // id names engine internals and never crosses the seam.
    let control_id = control.id();
    match self.pending_dialogs.borrow_mut().hold(id, control_id, kind, control) {
      HoldDialog::Held { dialog_id } => {
        // Sparse log: kind and size only — the message is content-supplied
        // text and may carry anything the page put there (amplification
        // precedent in `request_navigation`).
        log::debug!(
          "view {id}: dialog {dialog_id} ({kind:?}, {} bytes) held for the shell",
          message.len()
        );
        self.push(Event::DialogRequested {
          id,
          dialog_id,
          kind,
          message,
          default_value,
        });
      }
      HoldDialog::Refused(control) => {
        // Overflow past the per-view cap: refuse rather than grow engine
        // memory on behalf of a loop-calling page (see the cap's docs).
        // The dropped control resolves through Servo's Drop semantics —
        // alert acknowledged, confirm/prompt cancelled — never a hang.
        log::warn!("view {id}: at the held-dialog cap; refusing a {kind:?} dialog");
        drop(control);
      }
    }
  }

  fn hide_embedder_control(&self, webview: WebView, control_id: EmbedderControlId) {
    // The engine withdrew a control. For the view's shown input method that
    // means the focused editable element blurred: the composition context
    // ends. Match the stored control id so a stale hide for some other
    // control cannot end a live context.
    let Some(id) = self.lookup(&webview) else {
      return;
    };
    let is_input_method = self.ime_controls.borrow().get(&id) == Some(&control_id);
    if is_input_method {
      self.ime_controls.borrow_mut().remove(&id);
      log::debug!("view {id}: editable element blurred; ending the input-method context");
      self.push(Event::ImeContext { id, focused: false });
      return;
    }
    // For a held menu, withdrawal means the engine no longer holds it (a
    // newer menu replaced it, or navigation destroyed it): no answer is
    // coming or needed. Forget it and tell the broker so shells drop any UI
    // they raised for it.
    let superseded = self.pending_menus.borrow_mut().take_by_control(id, control_id);
    if let Some((menu_id, _)) = superseded {
      log::debug!("view {id}: menu {menu_id} withdrawn by the engine");
      // Dropping the control resolves it through Servo's Drop semantics
      // ("no selection") — never a hang.
      self.push(Event::ContextMenuDismissed { id, menu_id });
    }
    // For a held dialog, withdrawal means its context is gone (navigation
    // destroyed it, or Servo hid the control): no answer is coming or
    // needed — the dialog's own Drop semantics have resolved it. Forget it
    // and tell the broker so shells drop any UI they raised for it. Every
    // other control was never held, so there is nothing to do.
    if let Some((dialog_id, control)) = self.pending_dialogs.borrow_mut().hide(id, control_id) {
      log::debug!("view {id}: dialog {dialog_id} withdrawn by the engine");
      drop(control); // Resolves through Servo's Drop semantics (see `hold`).
      self.push(Event::DialogDismissed { id, dialog_id });
    }
  }
}

impl EngineDelegate {
  fn lookup(&self, webview: &WebView) -> Option<ViewId> {
    self.id_by_view.borrow().get(&webview.id()).copied()
  }

  /// Record that the engine showed an input-method control for `webview`
  /// and announce the focus transition to the broker. Servo shows the
  /// control when an editable element takes focus; a repeat while already
  /// focused updates the stored control id but announces nothing — the
  /// shell's IME context is state, and only transitions change it.
  fn note_input_method_shown(&self, webview: &WebView, control_id: EmbedderControlId) {
    let Some(id) = self.lookup(webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): nothing to correlate the context with.
      return;
    };
    let was_focused = self.ime_controls.borrow_mut().insert(id, control_id).is_some();
    if !was_focused {
      log::debug!("view {id}: editable element focused; offering the input method");
      self.push(Event::ImeContext { id, focused: true });
    }
  }

  /// Record that the engine opened a context menu for `webview` and announce
  /// it to the broker. The menu is held until the shell answers it (a
  /// selection or a dismissal) or the engine withdraws it; Servo replaces an
  /// open menu with the newest one, so a second open supersedes the first
  /// (its control drops, which dismisses through Servo's Drop semantics).
  /// The editing actions (copy/cut/paste/select-all) are filtered out: this
  /// build has no clipboard seam for them to ride (see `docs/explanation/
  /// architecture.md#known-gaps`), and a menu item that cannot do its job
  /// must not be drawn.
  fn note_context_menu_shown(&self, webview: &WebView, menu: servo::ContextMenu) {
    let Some(id) = self.lookup(webview) else {
      // The callback raced with teardown (or named a view that never
      // existed): there is nothing to correlate the menu with. Dropping the
      // control resolves it ("no selection") — never a hang.
      return;
    };
    let items: Vec<browser_protocol::ContextMenuItem> = menu.items().iter().filter_map(map_context_menu_item).collect();
    // Every item was an editing action: nothing drawable remains, so the
    // menu is dismissed rather than announced empty. Dropping the control
    // resolves it ("no selection") — never a hang.
    if items.is_empty() {
      log::debug!("view {id}: context menu had no draw-able items; dismissing");
      return;
    }
    let Some(menu_id) = self
      .pending_menus
      .borrow_mut()
      .hold(id, EmbedderControl::ContextMenu(menu))
    else {
      // Id-space exhaustion: drop rather than wrap (see `MenuStore::hold`);
      // dropping dismisses the menu — never a hang.
      log::warn!("view {id}: menu id space exhausted; dismissing the menu");
      return;
    };
    // Sparse log: ids and counts only — labels are engine-authored text
    // (page titles and URLs among them) and may carry anything.
    log::debug!("view {id}: menu {menu_id} opened ({} items)", items.len());
    self.push(Event::ContextMenuOpened { id, menu_id, items });
  }

  /// Answer the view's held menu with the broker's selection: take the
  /// control and select through it. A stale id changes nothing; every wire
  /// action has an engine counterpart (see [`servo_context_menu_action`]),
  /// so nothing here can refuse — the engine re-checks applicability on
  /// receipt regardless.
  fn resolve_menu(&self, view: ViewId, menu_id: u64, action: browser_protocol::ContextMenuAction) -> bool {
    let Some(control) = self.pending_menus.borrow_mut().take(view, menu_id) else {
      return false;
    };
    match control {
      EmbedderControl::ContextMenu(menu) => menu.select(servo_context_menu_action(action)),
      // Unreachable: only menus are ever held.
      other => drop(other),
    }
    true
  }

  /// Dismiss the view's held menu with no selection: take the control and
  /// dismiss through it. A stale id changes nothing.
  fn dismiss_menu(&self, view: ViewId, menu_id: u64) -> bool {
    let Some(control) = self.pending_menus.borrow_mut().take(view, menu_id) else {
      return false;
    };
    match control {
      EmbedderControl::ContextMenu(menu) => menu.dismiss(),
      // Unreachable: only menus are ever held.
      other => drop(other),
    }
    true
  }

  /// Report a view's current back/forward availability to the broker,
  /// deduplicated against the last push. History changes fire this often —
  /// every same-document navigation and traversal step notifies — but the
  /// UI only cares about transitions, so unchanged repeats are suppressed
  /// at the source rather than flooding the bounded queue.
  fn announce_history(&self, webview: &WebView) {
    let Some(id) = self.lookup(webview) else {
      return;
    };
    let state = (webview.can_go_back(), webview.can_go_forward());
    {
      let mut last = self.history_state.borrow_mut();
      if last.get(&id) == Some(&state) {
        return;
      }
      last.insert(id, state);
    }
    self.push(Event::HistoryState {
      id,
      can_go_back: state.0,
      can_go_forward: state.1,
    });
  }

  fn push(&self, ev: Event) {
    push_with_backpressure(&mut self.queue.borrow_mut(), ev);
  }

  /// Track a driver input event (ADR-0006) so its ack can be released when
  /// Servo reports the event handled (`notify_input_event_handled`). The
  /// webview id lets [`EngineDelegate::notify_closed`] prune events whose
  /// view is gone before it could ever be handled.
  pub(crate) fn track_webdriver_input_event(&self, webview_id: WebViewId, event_id: InputEventId, ack: Sender<()>) {
    self.pending_input.borrow_mut().insert(event_id, (webview_id, ack));
  }

  /// Answer every held permission request for `(view, permission)` with the
  /// broker's decision and clear the key. Returns how many were answered;
  /// zero means nothing was pending — a stale decision (the view closed
  /// first, or the request was already answered), which changes nothing but
  /// deserves a log line rather than silence.
  pub(crate) fn resolve_permissions(&self, view: ViewId, permission: Permission, allow: bool) -> usize {
    // Resolve outside the borrow: answering sends on Servo's channels, and
    // holding no borrow across that keeps the store independent of it.
    let requests = self.pending_permissions.borrow_mut().resolve(view, permission);
    let answered = requests.len();
    for request in requests {
      if allow {
        request.allow();
      } else {
        request.deny();
      }
    }
    answered
  }

  /// Answer every held authentication request for `(view, url, for_proxy)`
  /// with the broker's decision and clear the key. Returns how many were
  /// answered; zero means nothing was pending — a stale answer (the view
  /// closed first, or the request was already answered), which changes
  /// nothing but deserves a log line rather than silence.
  ///
  /// `Some` credentials are sent to Servo (`authenticate` consumes the
  /// request); `None` cancels by dropping it, which answers with "no
  /// credentials" — fail-closed, and never a hang.
  pub(crate) fn resolve_authentications(
    &self,
    view: ViewId,
    url: &str,
    for_proxy: bool,
    credentials: Option<(String, String)>,
  ) -> usize {
    // Resolve outside the borrow, as `resolve_permissions` does.
    let requests = self.pending_authentications.borrow_mut().resolve(view, url, for_proxy);
    let answered = requests.len();
    for request in requests {
      if let Some((username, password)) = &credentials {
        request.authenticate(username.clone(), password.clone());
      } else {
        drop(request); // Cancel: Servo answers with "no credentials".
      }
    }
    answered
  }

  /// Answer a held JavaScript dialog with the broker's decision. The
  /// kind rules live in [`is_valid_dialog_decision`]: an invalid decision
  /// leaves the dialog held (peek before pop), a stale id changes nothing.
  /// The prompt text was validated at the broker's edge and is re-checked
  /// on receipt in `handle_command`; here it only travels to the control.
  fn resolve_dialog(&self, view: ViewId, dialog_id: u64, accepted: bool, text: Option<String>) -> DialogResolve {
    // Peek the kind before popping: an invalid decision must leave the
    // dialog held, and popping first would force a re-hold or lose it.
    let Some(kind) = self.pending_dialogs.borrow().peek_kind(view, dialog_id) else {
      return DialogResolve::Stale;
    };
    if !is_valid_dialog_decision(kind, accepted, text.as_deref()) {
      return DialogResolve::Refused;
    }
    // Take the control outside the store, as `resolve_permissions` does.
    let Some(control) = self.pending_dialogs.borrow_mut().remove(view, dialog_id) else {
      // Unreachable: the peek above found the dialog and nothing between
      // the two borrows can take it (Servo's API is single-threaded).
      return DialogResolve::Stale;
    };
    match control {
      EmbedderControl::SimpleDialog(SimpleDialog::Alert(alert)) => {
        // Validity already guaranteed `accepted`: an alert has no Cancel.
        alert.confirm();
      }
      EmbedderControl::SimpleDialog(SimpleDialog::Confirm(confirm)) => {
        if accepted {
          confirm.confirm();
        } else {
          confirm.dismiss();
        }
      }
      EmbedderControl::SimpleDialog(SimpleDialog::Prompt(mut prompt)) => {
        if accepted {
          // Validity guaranteed the text is present; `unwrap_or_default`
          // only keeps this total — the empty-answer branch was refused
          // above, never reached with a fabricated value.
          prompt.set_current_value(text.as_deref().unwrap_or_default());
          prompt.confirm();
        } else {
          prompt.dismiss();
        }
      }
      // Unreachable: only dialogs are ever held.
      other => drop(other),
    }
    DialogResolve::Answered
  }
}

/// Servo's process-level delegate. The crate default (`DefaultServoDelegate`)
/// swallows every notification — including `LostConnectionWithBackend`, the
/// unrecoverable loss of the engine backend that leaves every page blank and
/// silent. rowser logs these instead, so a dead engine shows up in the log
/// rather than as a mystery white tab. Reacting per view (marking tabs
/// crashed) waits on a protocol event for engine health; logging is the
/// visible half for now.
struct EngineErrorDelegate;

impl ServoDelegate for EngineErrorDelegate {
  fn notify_error(&self, error: ServoError) {
    match error {
      ServoError::LostConnectionWithBackend => {
        log::error!("servo lost its connection with the web engine backend: pages can no longer load or render")
      }
      other => log::error!("servo reported an engine error: {other:?}"),
    }
  }

  fn show_notification(&self, _notification: Notification) {
    // A service worker can raise a notification with no view to attribute
    // it to; this seam's notification event names a view, so the notice
    // cannot ride it. Logged rather than swallowed — the same reason this
    // delegate exists — and without the payload: title and body are
    // content-supplied text.
    log::debug!("an uncorrelated notification arrived (no view to attribute it to); dropped");
  }
}

/// Map Servo's load status onto the protocol's [`LoadState`]. Servo's
/// `HeadParsed`/`Stopped` have no protocol equivalent yet; both collapse
/// conservatively rather than inventing wire variants.
fn map_load_status(status: LoadStatus) -> LoadState {
  match status {
    LoadStatus::Started | LoadStatus::HeadParsed => LoadState::Started,
    LoadStatus::Complete => LoadState::Complete,
    LoadStatus::Stopped => LoadState::Failed,
  }
}

/// Map Servo's playback state onto the protocol's [`PlaybackState`]. Servo's
/// `None_` is the W3C "none" (the page does not say whether it is playing)
/// and collapses onto [`PlaybackState::None`].
fn map_playback_state(state: MediaSessionPlaybackState) -> PlaybackState {
  match state {
    MediaSessionPlaybackState::None_ => PlaybackState::None,
    MediaSessionPlaybackState::Playing => PlaybackState::Playing,
    MediaSessionPlaybackState::Paused => PlaybackState::Paused,
  }
}

/// Map Servo's console log level onto the protocol's [`ConsoleLevel`]. The
/// two enums mirror each other (the workspace keeps its own wire copy so no
/// crate outside this module names a Servo type), variant for variant.
fn map_console_level(level: ConsoleLogLevel) -> ConsoleLevel {
  match level {
    ConsoleLogLevel::Log => ConsoleLevel::Log,
    ConsoleLogLevel::Debug => ConsoleLevel::Debug,
    ConsoleLogLevel::Info => ConsoleLevel::Info,
    ConsoleLogLevel::Warn => ConsoleLevel::Warn,
    ConsoleLogLevel::Error => ConsoleLevel::Error,
    ConsoleLogLevel::Trace => ConsoleLevel::Trace,
    ConsoleLogLevel::Dir => ConsoleLevel::Dir,
    ConsoleLogLevel::Table => ConsoleLevel::Table,
  }
}

/// Run the real Servo engine until the broker's command channel closes or
/// the driver asks for shutdown.
///
/// Called from [`super::spawn`] on a dedicated worker thread. The loop
/// multiplexes broker commands and Servo waker pings with `select!`: it
/// blocks when idle, wakes instantly on either input, and never busy-spins.
/// When `webdriver_port` is `Some`, the WebDriver server (ADR-0006) shares
/// the waker, and its command channel is drained after every wake.
pub fn run(
  to_shell: Sender<Event>,
  from_shell: Receiver<Command>,
  webdriver_port: Option<u16>,
  mode: SpawnMode,
  confine: bool,
) {
  install_crypto_provider();

  let (wake_tx, wake_rx) = crossbeam_channel::unbounded::<()>();
  // Cloned for the WebDriver server's waker below; ServoBuilder takes this one.
  let waker = ChannelWaker(wake_tx.clone());
  // A real profile dir for this session (kept alive below); `None` lets
  // Servo fall back to its own temp dir.
  let profile_dir = create_profile_dir();
  let mut opts = Opts::default();
  if let Some(dir) = profile_dir.as_ref() {
    opts.config_dir = Some(dir.path().to_path_buf());
  }
  // Topology (ADR-0001): `Split` turns on Servo's own content-process
  // machinery — the `multiprocess` cargo feature is already enabled in our
  // dependency, so this is the runtime half of the switch, and web content
  // runs in real child processes Servo spawns and supervises. `InProcess`
  // keeps Servo single-process.
  opts.multiprocess = matches!(mode, SpawnMode::Split);
  // Confinement (ADR-0001 decision 3): the caller gates `confine` on the
  // sandbox.os_policy toggle, the mirrored availability matrix, and the
  // platform's chain-health answer (all ANDed by
  // `browser_sandbox::content_confinement`, with the
  // `ROWSER_CONTENT_SANDBOX=1` override); Servo's content process panics at
  // sandbox activation outside its gaol-backed profile set. The AND keeps
  // the last invariant local: only content processes can be confined, so
  // single-process mode never claims it, whatever was asked.
  opts.sandbox = confine && opts.multiprocess;
  log::info!(
    "engine: content {}; kernel confinement {}",
    if opts.multiprocess {
      "in Servo content processes"
    } else {
      "in-process (single-process Servo)"
    },
    if opts.sandbox {
      "on — Servo drives its sandbox profiles for them"
    } else {
      "off — unsandboxed"
    }
  );
  let servo = ServoBuilder::default()
    .opts(opts)
    .event_loop_waker(Box::new(waker))
    .build();
  // The default delegate is silent; give Servo one that logs engine errors
  // instead (see [`EngineErrorDelegate`]).
  servo.set_delegate(Rc::new(EngineErrorDelegate));

  let id_by_view = Rc::new(RefCell::new(HashMap::new()));
  let queue = Rc::new(RefCell::new(VecDeque::with_capacity(EVENT_QUEUE_CAPACITY.min(64))));
  let delegate = Rc::new(EngineDelegate {
    id_by_view: id_by_view.clone(),
    queue: queue.clone(),
    closed: RefCell::new(Vec::new()),
    pending_input: RefCell::new(HashMap::new()),
    pending_permissions: RefCell::new(PermissionStore::default()),
    pending_authentications: RefCell::new(AuthenticationStore::default()),
    pending_dialogs: RefCell::new(DialogStore::default()),
    pending_menus: RefCell::new(MenuStore::default()),
    ime_controls: RefCell::new(HashMap::new()),
    history_state: RefCell::new(HashMap::new()),
    notification_ids: RefCell::new(NotificationIds::default()),
  });

  // broker ViewId -> the surface (context + webview) serving it. Each view
  // owns its own rendering context: resizing one view must not resize the
  // others, and Servo's `resize` resizes every webview sharing a context.
  let mut views: HashMap<ViewId, ViewSurface> = HashMap::new();

  // The WebDriver server (ADR-0006) stays off unless the user asked for it;
  // when on, its commands arrive on this channel and it pokes the same event
  // loop through its own waker clone.
  let mut webdriver_rx = webdriver_port.map(|port| webdriver::start(port, Box::new(ChannelWaker(wake_tx))));
  // The view a driver session interacts with: the newest one until the
  // driver selects another (a headless session has no focus concept).
  let mut selected: Option<WebViewId> = None;

  loop {
    select! {
      recv(from_shell) -> cmd => {
        let Ok(cmd) = cmd else { break }; // broker gone: shut down
        handle_command(&servo, &delegate, &id_by_view, &mut views, &mut selected, cmd);
      }
      recv(wake_rx) -> _wake => {
        // A waker ping: nothing to do but let Servo process pending work.
        // (No disconnect busy-spin: Servo keeps waker clones alive for the
        // engine's whole lifetime, and this loop owns the `Servo`.)
      }
    }

    // Drain driver commands that arrived since the last wake — the server
    // wakes this loop after sending each one, so `try_recv` finds them
    // without blocking. Runs before the spin so loads and input the driver
    // just sent are processed in this iteration. A `Shutdown` ends the
    // engine loop; flush first so the shell sees every event the session
    // produced.
    if !webdriver::drain(
      &mut webdriver_rx,
      &servo,
      &delegate,
      &id_by_view,
      &mut views,
      &mut selected,
    ) {
      log::info!("driver requested shutdown");
      flush_events(&to_shell, &queue);
      break;
    }

    // Spin the loop once so Servo processes whatever the command triggered,
    // reap any view content closed during it, then paint the live views and
    // export their frames under each view's stable store name.
    servo.spin_event_loop();
    reap_closed_views(&mut views, &id_by_view, &delegate, &mut selected);
    paint_views(&mut views, &delegate);
    flush_events(&to_shell, &queue);
  }
}

/// Run Servo's content-process loop with the IPC token from the re-exec
/// pair (`--content-process <token>`; see [`super::maybe_run_content_process`]).
///
/// Servo owns everything past this call — handshake, options, sandbox,
/// script loop — and does not hand control back. The wrapper exists so no
/// Servo name crosses the module boundary (crate rule: this module owns
/// everything Servo-specific).
pub(crate) fn run_servo_content_process(token: String) {
  servo::run_content_process(token);
}

/// Remove one view and everything it owns — its surface, its protocol-id
/// mapping, its exported frame, and its cached favicon — returning the
/// Servo webview id it served, or `None` if the view was already gone.
pub(crate) fn remove_view(
  views: &mut HashMap<ViewId, ViewSurface>,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  id: ViewId,
) -> Option<WebViewId> {
  let surface = views.remove(&id)?;
  let webview_id = surface.webview.id();
  id_by_view.borrow_mut().remove(&webview_id);
  // Evict the view's frame and favicon from the store — the store's only
  // eviction, since repaints replace entries in place. Nobody will read
  // them again, and leaving them would leak pixels for every closed tab.
  browser_frames::remove(&frame_store_name(id));
  browser_frames::remove(&favicon_store_name(id));
  Some(webview_id)
}

/// Tear down the surfaces of views content closed (`window.close()`).
/// Servo's contract makes removal the embedder's job, and the broker's
/// `CloseView` never arrives for a view it only got an ambiguous failure
/// report about, so the loop reaps them itself: the dead surface stops
/// being painted and frame-exported, and its frame and rendering context
/// are freed. Called after every spin, before painting.
fn reap_closed_views(
  views: &mut HashMap<ViewId, ViewSurface>,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  delegate: &EngineDelegate,
  selected: &mut Option<WebViewId>,
) {
  for id in std::mem::take(&mut *delegate.closed.borrow_mut()) {
    if let Some(webview_id) = remove_view(views, id_by_view, id) {
      log::debug!("tore down view {id}: content closed it");
      if selected.as_ref() == Some(&webview_id) {
        *selected = None;
      }
    }
  }
}

/// Paint every live view and export its rendered frame.
///
/// Called after each `spin_event_loop()`: Servo has processed whatever the
/// last command (or waker ping) triggered, so painting now produces the
/// freshest frame available. Per view:
///
/// 1. `webview.paint()` renders the view into its own rendering context.
/// 2. `read_to_image` reads the framebuffer back. The software context is
///    double-buffered, and the `RenderingContext` contract says a read
///    returns the rendered results *even before* `present()` is called —
///    so we can export without presenting (there is no display to present
///    to in a headless run).
/// 3. The pixels go into the process-wide frame store under the view's
///    stable name (`frame-{view_id}`), replacing whatever is stored there
///    (latest wins) — so the store holds at most one frame per live view
///    and a late consumer always resolves to the newest pixels.
/// 4. A `FrameReady` event naming the frame is queued for the broker. The
///    event carries the name and byte size only — never the pixels.
///
/// A view whose read returns `None` (nothing rendered yet — the very first
/// iterations before Servo has drawn anything) is simply skipped; the next
/// iteration will export its first frame.
fn paint_views(views: &mut HashMap<ViewId, ViewSurface>, delegate: &Rc<EngineDelegate>) {
  for (&id, surface) in views.iter_mut() {
    surface.webview.paint();
    let size = surface.context.size();
    // Guard against a zero-size surface: `read_to_image` with a 0-width
    // rectangle would read nothing.
    if size.width == 0 || size.height == 0 {
      continue;
    }
    let rect = DeviceIntRect::new(
      DeviceIntPoint::new(0, 0),
      DeviceIntPoint::new(size.width as i32, size.height as i32),
    );
    let Some(image) = surface.context.read_to_image(rect) else {
      // Nothing rendered yet; the next iteration retries. Log the skip once
      // per view: if it appears at debug level and "exported first frame"
      // never follows, the page never drew — the blank-tab diagnosis starts
      // here rather than in a wall of repeated misses.
      if !surface.logged_missing_render {
        surface.logged_missing_render = true;
        log::debug!("view {id}: nothing rendered yet; no frame to export");
      }
      continue;
    };
    let name = frame_store_name(id);
    // Capture the dimensions before moving the pixels into the store.
    let (width, height) = (image.width(), image.height());
    // The image is already RGBA (read_framebuffer_to_image flips and
    // returns one); move its bytes into the store. `put` replaces the
    // entry under this view's stable name in place, so the store stays at
    // one frame per live view and every announced name resolves to the
    // view's newest pixels, however far the consumer lags behind.
    if !browser_frames::put(&name, width, height, image.into_raw()) {
      // Only a malformed read could fail here; log and skip rather than
      // crashing the engine over one bad frame.
      log::warn!("could not export frame {name} for view {id}");
      continue;
    }
    if !surface.exported_first_frame {
      surface.exported_first_frame = true;
      // Once per view: proves the render -> readback -> store chain works.
      log::info!("view {id}: exported first frame ({width}x{height})");
    }
    push_with_backpressure(
      &mut delegate.queue.borrow_mut(),
      Event::FrameReady {
        id,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name,
          size: u64::from(width) * u64::from(height) * 4,
        },
      },
    );
  }
}

/// The frame-store name of view `id`. Stable per view: every repaint
/// replaces this one entry in place, so a `FrameReady` announced for a live
/// view always resolves — to that view's newest pixels — however far the
/// consumer lags behind the engine. `remove_view` deletes the entry when
/// the view closes, which is the store's only eviction.
fn frame_store_name(id: ViewId) -> String {
  format!("frame-{id}")
}

/// The favicon-store name of view `id`: the icon rides the same store as
/// frames under a distinct stable name, so an `Event::FaviconChanged` for a
/// live view resolves exactly like a `FrameReady`. Removed with the frame
/// when the view closes.
fn favicon_store_name(id: ViewId) -> String {
  format!("favicon-{id}")
}

/// Convert Servo's favicon [`Image`] pixels to RGBA8 for the frame store,
/// or `None` when the data length does not match the declared dimensions —
/// fail closed rather than publish garbage. Every [`PixelFormat`] variant
/// Servo produces today is handled; a future variant falls into the catch-all.
fn favicon_to_rgba(icon: &Image) -> Option<Vec<u8>> {
  // `as` is exact on every platform rowser targets (usize ≥ 32 bits); the
  // checked multiplications keep malformed dimensions from overflowing the
  // size math.
  let pixels = (icon.width as usize).checked_mul(icon.height as usize)?;
  let rgba_len = pixels.checked_mul(4)?;
  let rgb_len = pixels.checked_mul(3)?;
  let ka_len = pixels.checked_mul(2)?;
  let mut rgba = vec![0u8; rgba_len];
  let data = icon.data();
  match (icon.format, data.len()) {
    (PixelFormat::RGBA8, len) if len == rgba_len => {
      rgba.copy_from_slice(data);
    }
    (PixelFormat::BGRA8, len) if len == rgba_len => {
      // Swap R and B; alpha stays. `as_chunks` is used because
      // `chunks_exact` on a constant trips a clippy lint in this repo.
      for (i, [b, g, r, a]) in data.as_chunks::<4>().0.iter().enumerate() {
        let o = i * 4;
        rgba[o] = *r;
        rgba[o + 1] = *g;
        rgba[o + 2] = *b;
        rgba[o + 3] = *a;
      }
    }
    (PixelFormat::RGB8, len) if len == rgb_len => {
      for (i, [r, g, b]) in data.as_chunks::<3>().0.iter().enumerate() {
        let o = i * 4;
        rgba[o] = *r;
        rgba[o + 1] = *g;
        rgba[o + 2] = *b;
        rgba[o + 3] = 255;
      }
    }
    (PixelFormat::K8, len) if len == pixels => {
      for (i, &gray) in data.iter().enumerate() {
        let o = i * 4;
        rgba[o] = gray;
        rgba[o + 1] = gray;
        rgba[o + 2] = gray;
        rgba[o + 3] = 255;
      }
    }
    (PixelFormat::KA8, len) if len == ka_len => {
      for (i, [gray, alpha]) in data.as_chunks::<2>().0.iter().enumerate() {
        let o = i * 4;
        rgba[o] = *gray;
        rgba[o + 1] = *gray;
        rgba[o + 2] = *gray;
        rgba[o + 3] = *alpha;
      }
    }
    _ => return None,
  }
  Some(rgba)
}

/// Map the protocol's media action onto Servo's own vocabulary. The two
/// sets mirror each other (both follow the W3C action enumeration) except
/// for `seekto`, which the protocol deliberately does not offer — there is
/// no position to carry, so no Servo variant goes unmapped here.
fn servo_media_action(action: browser_protocol::MediaAction) -> MediaSessionActionType {
  match action {
    browser_protocol::MediaAction::Play => MediaSessionActionType::Play,
    browser_protocol::MediaAction::Pause => MediaSessionActionType::Pause,
    browser_protocol::MediaAction::SeekBackward => MediaSessionActionType::SeekBackward,
    browser_protocol::MediaAction::SeekForward => MediaSessionActionType::SeekForward,
    browser_protocol::MediaAction::PreviousTrack => MediaSessionActionType::PreviousTrack,
    browser_protocol::MediaAction::NextTrack => MediaSessionActionType::NextTrack,
    browser_protocol::MediaAction::SkipAd => MediaSessionActionType::SkipAd,
    browser_protocol::MediaAction::Stop => MediaSessionActionType::Stop,
  }
}

fn handle_command(
  servo: &Servo,
  delegate: &Rc<EngineDelegate>,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  views: &mut HashMap<ViewId, ViewSurface>,
  selected: &mut Option<WebViewId>,
  cmd: Command,
) {
  match cmd {
    Command::CreateView { id, url, bounds } => {
      let Ok(parsed) = Url::parse(&url) else {
        // Unparseable URL: report a failure rather than loading nothing.
        push_with_backpressure(
          &mut delegate.queue.borrow_mut(),
          Event::LoadState {
            id,
            state: LoadState::Failed,
          },
        );
        return;
      };
      // Honour the broker's bounds. Zero or oversized dimensions fall back
      // to the shared default rather than tripping Servo's >= 1px clamp.
      let size = if bounds.is_valid() && bounds.width > 0 && bounds.height > 0 {
        PhysicalSize::new(bounds.width, bounds.height)
      } else {
        PhysicalSize::new(DEFAULT_VIEW_WIDTH, DEFAULT_VIEW_HEIGHT)
      };
      let context = match create_context(size) {
        Ok(context) => context,
        Err(_) => {
          // A per-view surface is unavailable: fail closed with a load
          // failure rather than leaving the tab to hang on nothing.
          push_with_backpressure(
            &mut delegate.queue.borrow_mut(),
            Event::LoadState {
              id,
              state: LoadState::Failed,
            },
          );
          return;
        }
      };
      let webview = WebViewBuilder::new(servo, context.clone())
        .url(parsed)
        .delegate(delegate.clone())
        .build();
      let webview_id = webview.id();
      id_by_view.borrow_mut().insert(webview_id, id);
      // The newest view is what a driver session interacts with until the
      // driver selects another.
      *selected = Some(webview_id);
      log::info!("view {id}: serving {url} at {}x{}", size.width, size.height);
      views.insert(
        id,
        ViewSurface {
          context,
          webview,
          exported_first_frame: false,
          logged_missing_render: false,
        },
      );
    }
    Command::Navigate { id, url } => {
      match (views.get(&id), Url::parse(&url)) {
        (Some(surface), Ok(parsed)) => {
          log::info!("view {id}: navigating to {url}");
          surface.webview.load(parsed);
          // The engine reports its own progress and completion through the
          // delegate (UrlChanged, LoadState). Say "started" now so a driver
          // that is waiting on a terminal state sees a transition, and a
          // view that never renders (a hung page, a dead surface) does not
          // leave the broker hanging on silence.
          push_with_backpressure(
            &mut delegate.queue.borrow_mut(),
            Event::LoadState {
              id,
              state: LoadState::Started,
            },
          );
        }
        // No view or an unparseable URL: the broker is waiting on a
        // terminal state, so report the failure instead of leaving the
        // tab to hang forever.
        _ => {
          push_with_backpressure(
            &mut delegate.queue.borrow_mut(),
            Event::LoadState {
              id,
              state: LoadState::Failed,
            },
          );
        }
      }
    }
    Command::GoBack { id } => {
      // Step when a step exists; otherwise re-report current availability
      // so a stale UI resyncs (the dedup in `announce_history` keeps repeat
      // clicks silent). An unknown view produces nothing, mirroring
      // `Reload`.
      match views.get(&id) {
        Some(surface) if surface.webview.can_go_back() => {
          surface.webview.go_back(1);
        }
        Some(surface) => delegate.announce_history(&surface.webview),
        None => {}
      }
    }
    Command::GoForward { id } => {
      // See `GoBack`: step when possible, resync availability when not.
      match views.get(&id) {
        Some(surface) if surface.webview.can_go_forward() => {
          surface.webview.go_forward(1);
        }
        Some(surface) => delegate.announce_history(&surface.webview),
        None => {}
      }
    }
    Command::Reload { id } => {
      // A reload is a load like any other: say "started" now — the same
      // promise the `Navigate` arm makes, so a broker or driver watching
      // for a terminal state sees a transition even if the re-load never
      // renders — and let the delegate report the engine's own progress
      // and completion. An unknown view produces nothing: there is no
      // request-response contract to honour here (mirroring `GoBack`).
      if let Some(surface) = views.get(&id) {
        surface.webview.reload();
        push_with_backpressure(
          &mut delegate.queue.borrow_mut(),
          Event::LoadState {
            id,
            state: LoadState::Started,
          },
        );
      }
    }
    Command::SetPageZoom { id, zoom } => {
      // Untrusted at receipt like every field crossing the seam: a
      // non-finite or out-of-range factor is dropped with a sparse log —
      // never clamped into place. The broker validates before sending, so
      // this guard only ever fires on a broker bug (same posture as the
      // bounds fallback in `CreateView`). An unknown view produces nothing
      // silently, mirroring `GoBack`.
      if !browser_protocol::is_valid_page_zoom(zoom) {
        log::warn!("view {id}: dropped page zoom {zoom} (not finite or out of range)");
      } else if let Some(surface) = views.get(&id) {
        surface.webview.set_page_zoom(zoom);
      }
    }
    Command::MediaAction { id, action } => {
      // Servo routes the action to whichever page last registered an active
      // media session — not to the view that issued it — and logs when none
      // exists. The id therefore gates on a view we know (unknown view:
      // nothing, mirroring `GoBack`) and records the broker's intent; the
      // action itself is fire-and-forget — a page with a handler registered
      // for it hears the action, and play/pause also act by default.
      if let Some(surface) = views.get(&id) {
        surface
          .webview
          .notify_media_session_action_event(servo_media_action(action));
      }
    }
    Command::CloseView { id } => {
      // A broker-initiated close fires no `notify_closed`, so prune the
      // view's pending permission requests here: forgetting them drops
      // each request, and Servo answers a dropped request with its
      // default — deny.
      let forgotten = delegate.pending_permissions.borrow_mut().forget_view(id);
      if !forgotten.is_empty() {
        log::debug!(
          "view {id}: dropped {} pending permission request(s) on close",
          forgotten.len()
        );
      }
      // Same for the view's authentication requests: dropping each one
      // answers it with "no credentials" (see `notify_closed`).
      let forgotten_auth = delegate.pending_authentications.borrow_mut().forget_view(id);
      if !forgotten_auth.is_empty() {
        log::debug!(
          "view {id}: dropped {} pending authentication request(s) on close",
          forgotten_auth.len()
        );
      }
      // Same for the view's held dialogs: dropping each one resolves it
      // through Servo's Drop semantics (alert acknowledged, confirm/prompt
      // cancelled — see `notify_closed`).
      let forgotten_dialogs = delegate.pending_dialogs.borrow_mut().forget_view(id);
      if !forgotten_dialogs.is_empty() {
        log::debug!("view {id}: dropped {} held dialog(s) on close", forgotten_dialogs.len());
      }
      // Same for a held menu: dropping it dismisses through Servo's Drop
      // semantics ("no selection") — see `notify_closed`.
      if delegate.pending_menus.borrow_mut().forget_view(id).is_some() {
        log::debug!("view {id}: dropped the held menu on close");
      }
      // And the view's input-method record, availability record, and
      // notification id counter, so the per-view state stays bounded.
      delegate.ime_controls.borrow_mut().remove(&id);
      delegate.history_state.borrow_mut().remove(&id);
      delegate.notification_ids.borrow_mut().forget(id);
      if let Some(webview_id) = remove_view(views, id_by_view, id) {
        // The driver's interaction target may be the view being closed; it
        // can no longer be selected once gone.
        if selected.as_ref() == Some(&webview_id) {
          *selected = None;
        }
        // Mirrors the reap log: every frame-store eviction is visible, so a
        // missing frame after this point has an obvious explanation.
        log::debug!("tore down view {id}: the broker closed it");
      }
    }
    Command::Resize { id, bounds } => {
      // Zero-size (or absurd) bounds would trip Servo's >= 1px clamp; fall
      // back to the shared default so the view keeps a sane surface.
      if let Some(surface) = views.get_mut(&id) {
        let size = if bounds.is_valid() && bounds.width > 0 && bounds.height > 0 {
          PhysicalSize::new(bounds.width, bounds.height)
        } else {
          PhysicalSize::new(DEFAULT_VIEW_WIDTH, DEFAULT_VIEW_HEIGHT)
        };
        surface.webview.resize(size);
      }
    }
    Command::InputEvent { id, event } => {
      if let Some(surface) = views.get(&id) {
        match servo_input_event(&event) {
          Some(servo_event) => {
            surface.webview.notify_input_event(servo_event);
          }
          None => {
            // Unmappable (unknown button code, unparseable key string,
            // over-long IME text): the broker should not produce these;
            // drop rather than forward something approximated.
            log::debug!("dropped an unmappable input event for view {id}");
          }
        }
      }
    }
    // The broker decided a permission content asked for: answer every
    // request Servo is holding for that `(view, permission)` pair. A
    // decision with nothing pending is stale (the view closed first, or the
    // request was already answered): log it and change nothing.
    Command::GrantPermission { id, permission } => {
      let answered = delegate.resolve_permissions(id, permission, true);
      if answered == 0 {
        log::debug!("view {id}: grant for {permission:?} found nothing pending");
      } else {
        log::info!("view {id}: granted {permission:?}; answered {answered} request(s)");
      }
    }
    Command::RevokePermission { id, permission } => {
      let answered = delegate.resolve_permissions(id, permission, false);
      if answered == 0 {
        log::debug!("view {id}: denial for {permission:?} found nothing pending");
      } else {
        log::info!("view {id}: denied {permission:?}; answered {answered} request(s)");
      }
    }
    // The broker answered an HTTP authentication challenge content raised:
    // supply credentials or cancel, for every request held under that
    // `(view, url, proxy)` key. Neither payload nor url is ever logged —
    // both are untrusted text (amplification precedent in
    // `request_navigation`).
    Command::SupplyCredentials {
      id,
      url,
      for_proxy,
      username,
      password,
    } => {
      // Untrusted at receipt like every field crossing the seam: an
      // over-long credential is dropped with a sparse log — never truncated
      // into wrong credentials. The broker validates before sending, so
      // this guard only ever fires on a broker bug (same posture as the
      // zoom guard in `SetPageZoom`).
      if !browser_protocol::is_valid_credentials(&username, &password) {
        log::warn!(
          "view {id}: dropped credentials over {} bytes",
          browser_protocol::MAX_CREDENTIAL_LEN
        );
      } else {
        let answered = delegate.resolve_authentications(id, &url, for_proxy, Some((username, password)));
        if answered == 0 {
          log::debug!("view {id}: credential supply found nothing pending");
        } else {
          log::info!("view {id}: supplied credentials; answered {answered} request(s)");
        }
      }
    }
    Command::CancelAuthentication { id, url, for_proxy } => {
      let answered = delegate.resolve_authentications(id, &url, for_proxy, None);
      if answered == 0 {
        log::debug!("view {id}: authentication cancellation found nothing pending");
      } else {
        log::info!("view {id}: cancelled authentication; answered {answered} request(s)");
      }
    }
    // The broker answered a JavaScript dialog content raised: accept or
    // cancel the held dialog, carrying the submitted text for a prompt.
    // Neither the message nor the answer text is ever logged — both are
    // untrusted text (amplification precedent in `request_navigation`);
    // only the adapter-allocated dialog id is safe to name.
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      // Untrusted at receipt like every field crossing the seam: an
      // over-long prompt answer is dropped with a sparse log — never
      // truncated into a wrong answer (refuse-not-clamp, same posture as
      // `is_valid_credentials` above). The broker validates before sending,
      // so this guard only ever fires on a broker bug.
      if text
        .as_ref()
        .is_some_and(|text| !browser_protocol::is_valid_prompt_text(text))
      {
        log::warn!(
          "view {id}: dropped prompt answer over {} bytes",
          browser_protocol::MAX_PROMPT_TEXT_LEN
        );
      } else {
        match delegate.resolve_dialog(id, dialog_id, accepted, text) {
          DialogResolve::Answered => {
            log::info!("view {id}: answered dialog {dialog_id}");
          }
          DialogResolve::Refused => {
            log::warn!(
              "view {id}: refused the decision for dialog {dialog_id} (its kind cannot express it); left held"
            );
          }
          DialogResolve::Stale => {
            log::debug!("view {id}: dialog decision found nothing pending");
          }
        }
      }
    }
    // The broker answered a context menu content raised: select or dismiss
    // the held control. A stale id changes nothing — sparse logging only;
    // no menu field (labels) ever rides a log line.
    Command::ContextMenuAction { id, menu_id, action } => {
      if delegate.resolve_menu(id, menu_id, action) {
        log::info!("view {id}: answered menu {menu_id}");
      } else {
        log::debug!("view {id}: menu answer found nothing pending");
      }
    }
    Command::ContextMenuDismissed { id, menu_id } => {
      if delegate.dismiss_menu(id, menu_id) {
        log::info!("view {id}: dismissed menu {menu_id}");
      } else {
        log::debug!("view {id}: menu dismissal found nothing pending");
      }
    }
  }
}

/// Translate a protocol input event into Servo's. `None` when the event
/// cannot be represented (unknown button code, unparseable key string,
/// over-long IME text): the caller drops those rather than inventing an
/// approximation.
fn servo_input_event(event: &browser_protocol::InputEvent) -> Option<ServoInputEvent> {
  match event {
    browser_protocol::InputEvent::Key {
      key,
      pressed,
      modifiers,
      repeat,
    } => {
      // The protocol carries the logical key only, so Servo gets an
      // Unidentified physical code: fine for text input and shortcuts keyed
      // on the logical key.
      let key = key.parse().ok()?;
      let state = if *pressed { KeyState::Down } else { KeyState::Up };
      Some(ServoInputEvent::Keyboard(KeyboardEvent::new_without_event(
        state,
        key,
        Code::Unidentified,
        Location::Standard,
        Modifiers::from_bits_truncate(*modifiers),
        *repeat,
        false,
      )))
    }
    browser_protocol::InputEvent::Pointer { x, y, button, pressed } => {
      let button = match button {
        0 => MouseButton::Primary,
        1 => MouseButton::Auxiliary,
        2 => MouseButton::Secondary,
        _ => return None,
      };
      let action = if *pressed {
        MouseButtonAction::Down
      } else {
        MouseButtonAction::Up
      };
      Some(ServoInputEvent::MouseButton(MouseButtonEvent::new(
        action,
        button,
        page_point(*x, *y),
      )))
    }
    browser_protocol::InputEvent::PointerMoved { x, y } => {
      Some(ServoInputEvent::MouseMove(MouseMoveEvent::new(page_point(*x, *y))))
    }
    browser_protocol::InputEvent::Scroll {
      x,
      y,
      delta_x,
      delta_y,
      lines,
    } => {
      // X11 wheel buttons emit LineDelta(0, ±1) per notch (winit's X11
      // backend), so a raw line delta would reach the page as ~1px of
      // scroll. Every embedder scales line deltas to pixels first —
      // Servo's own winit example multiplies by 76, a typical font line
      // height — and keeps the mode tag, which is mirrored here one-for-one.
      const LINE_HEIGHT: f64 = 76.0;
      let (x_delta, y_delta) = if *lines {
        (*delta_x * LINE_HEIGHT, *delta_y * LINE_HEIGHT)
      } else {
        (*delta_x, *delta_y)
      };
      let mode = if *lines {
        WheelMode::DeltaLine
      } else {
        WheelMode::DeltaPixel
      };
      // The broker's input path carries no modifier state with wheel
      // events, so Servo's shift-to-horizontal swap never triggers here.
      Some(ServoInputEvent::Wheel(WheelEvent::new(
        WheelDelta {
          x: x_delta,
          y: y_delta,
          z: 0.0,
          mode,
        },
        page_point(*x, *y),
        Modifiers::default(),
      )))
    }
    browser_protocol::InputEvent::Ime(ime) => {
      // IME text is user-typed content like a prompt answer: bounded at
      // every hop, refuse rather than truncate (truncating a preedit or
      // commit would hand the page wrong text).
      let bounded = match ime {
        browser_protocol::ImeEvent::Composition { text, .. } | browser_protocol::ImeEvent::Commit(text) => {
          browser_protocol::is_valid_ime_text(text)
        }
        browser_protocol::ImeEvent::Dismissed => true,
      };
      if !bounded {
        return None;
      }
      Some(ServoInputEvent::Ime(match ime {
        browser_protocol::ImeEvent::Composition { state, text } => ServoImeEvent::Composition(CompositionEvent {
          state: match state {
            browser_protocol::ImeCompositionState::Start => CompositionState::Start,
            browser_protocol::ImeCompositionState::Update => CompositionState::Update,
            browser_protocol::ImeCompositionState::End => CompositionState::End,
          },
          data: text.clone(),
        }),
        browser_protocol::ImeEvent::Commit(text) => ServoImeEvent::Commit(text.clone()),
        browser_protocol::ImeEvent::Dismissed => ServoImeEvent::Dismissed,
      }))
    }
  }
}

/// A protocol page coordinate as the `WebViewPoint` Servo hit-tests with.
fn page_point(x: f64, y: f64) -> WebViewPoint {
  WebViewPoint::Page(Point2D::new(x as f32, y as f32))
}

fn flush_events(to_shell: &Sender<Event>, queue: &Rc<RefCell<VecDeque<Event>>>) {
  while let Some(ev) = queue.borrow_mut().pop_front() {
    let _ = to_shell.send(ev);
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
#[path = "tests/servo_adapter.rs"]
mod tests;
