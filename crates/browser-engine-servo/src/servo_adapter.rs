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
  Command, DEFAULT_VIEW_HEIGHT, DEFAULT_VIEW_WIDTH, Event, LoadState, Permission, PlaybackState, ViewId,
};
use crossbeam_channel::{Receiver, Sender, select};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;

use dpi::PhysicalSize;
use euclid::Point2D;
use servo::{
  AuthenticationRequest, Code, CreateNewWebViewRequest, DeviceIntPoint, DeviceIntRect, EventLoopWaker, Image,
  InputEvent as ServoInputEvent, InputEventId, InputEventResult, KeyState, KeyboardEvent, LoadStatus, Location,
  MediaSessionActionType, MediaSessionEvent, MediaSessionPlaybackState, Modifiers, MouseButton, MouseButtonAction,
  MouseButtonEvent, MouseMoveEvent, NavigationRequest, PermissionFeature, PermissionRequest, PixelFormat,
  RenderingContext, Servo, ServoBuilder, ServoDelegate, ServoError, SoftwareRenderingContext, WebView, WebViewBuilder,
  WebViewDelegate, WebViewId, WebViewPoint, WheelDelta, WheelEvent, WheelMode, opts::Opts,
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
  /// Authentication requests from content awaiting the broker's answer,
  /// held per `(view, (url, for_proxy))` until `SupplyCredentials`/
  /// `CancelAuthentication` answers them or the view closes (see
  /// [`AuthenticationStore`]).
  pending_authentications: RefCell<AuthenticationStore<AuthenticationRequest>>,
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
    // accept or refuse — a capability decision, not a seam fix.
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
}

impl EngineDelegate {
  fn lookup(&self, webview: &WebView) -> Option<ViewId> {
    self.id_by_view.borrow().get(&webview.id()).copied()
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
      if let Some(surface) = views.get(&id).filter(|surface| surface.webview.can_go_back()) {
        surface.webview.go_back(1);
      }
    }
    Command::GoForward { id } => {
      if let Some(surface) = views.get(&id).filter(|surface| surface.webview.can_go_forward()) {
        surface.webview.go_forward(1);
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
            // Unmappable (unknown button code, unparseable key string): the
            // broker should not produce these; drop rather than forward
            // something approximated.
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
  }
}

/// Translate a protocol input event into Servo's. `None` when the event
/// cannot be represented (unknown button code, unparseable key string):
/// the caller drops those rather than inventing an approximation.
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
      let mode = if *lines {
        WheelMode::DeltaLine
      } else {
        WheelMode::DeltaPixel
      };
      // The broker's input path carries no modifier state with wheel
      // events, so Servo's shift-to-horizontal swap never triggers here.
      Some(ServoInputEvent::Wheel(WheelEvent::new(
        WheelDelta {
          x: *delta_x,
          y: *delta_y,
          z: 0.0,
          mode,
        },
        page_point(*x, *y),
        Modifiers::default(),
      )))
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
