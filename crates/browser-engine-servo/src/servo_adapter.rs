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
//! Rendering: a [`SoftwareRenderingContext`] per view (CPU rasterizer via
//! WebRender's software adapter) so headless runs need no GPU and no window.
//! Each view owns its context — Servo's `resize` resizes every webview
//! sharing one. Frames are exported through [`browser_frames`]: after every
//! loop iteration each live view is painted and read back with
//! `read_to_image` (which, per the double-buffered contract, returns the
//! results even before `present()`), stored under the view's stable
//! frame-store name, and announced to the broker as `Event::FrameReady`.
//! The pixels themselves never cross the protocol channel — only the name
//! and size do.

use super::webdriver;
use super::{EVENT_QUEUE_CAPACITY, SpawnMode, push_with_backpressure};
use browser_protocol::{Command, DEFAULT_VIEW_HEIGHT, DEFAULT_VIEW_WIDTH, Event, LoadState, PlaybackState, ViewId};
use crossbeam_channel::{Receiver, Sender, select};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;

use dpi::PhysicalSize;
use euclid::Point2D;
use servo::{
  Code, DeviceIntPoint, DeviceIntRect, EventLoopWaker, InputEvent as ServoInputEvent, InputEventId, InputEventResult,
  KeyState, KeyboardEvent, LoadStatus, Location, MediaSessionEvent, MediaSessionPlaybackState, Modifiers, MouseButton,
  MouseButtonAction, MouseButtonEvent, MouseMoveEvent, RenderingContext, Servo, ServoBuilder, ServoDelegate,
  ServoError, SoftwareRenderingContext, WebView, WebViewBuilder, WebViewDelegate, WebViewId, WebViewPoint, WheelDelta,
  WheelEvent, WheelMode, opts::Opts,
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
/// Servo falls back to `tempfile::tempdir()` when no config dir is given —
/// that is what produced the per-run `/tmp/.tmpXXXX` warnings — and a fresh
/// dir every run also means nothing persists between sessions. The returned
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
}

/// Create the rendering context for one view at `size`, failing closed the
/// same way the worker does: the caller logs and skips the view rather than
/// crashing the worker.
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
    }
  }

  fn notify_input_event_handled(&self, _webview: WebView, event_id: InputEventId, _result: InputEventResult) {
    // Release the driver's wait for this event. The WebDriver message
    // contract asks for exactly one ack per event; Servo's own servoshell
    // removes the pending entry without sending, which ends the server's
    // wait on a disconnected receiver instead — rowser honours the
    // contract it documents.
    if let Some((_, ack)) = self.pending_input.borrow_mut().remove(&event_id) {
      let _ = ack.send(());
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
  // sandbox.os_policy toggle and the mirrored availability matrix, because
  // Servo's content process panics at sandbox activation outside its
  // gaol-backed profile set. The AND keeps the last invariant local: only
  // content processes can be confined, so single-process mode never claims
  // it, whatever was asked.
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
/// mapping, and its exported frame — returning the Servo webview id it
/// served, or `None` if the view was already gone.
pub(crate) fn remove_view(
  views: &mut HashMap<ViewId, ViewSurface>,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  id: ViewId,
) -> Option<WebViewId> {
  let surface = views.remove(&id)?;
  let webview_id = surface.webview.id();
  id_by_view.borrow_mut().remove(&webview_id);
  // Evict the view's frame from the store — the store's only eviction,
  // since repaints replace the entry in place. Nobody will read it again,
  // and leaving it would leak pixels for every closed tab.
  browser_frames::remove(&frame_store_name(id));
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
    // rectangle would read nothing, and the protocol's bounds validation
    // treats zero as invalid anyway.
    if size.width == 0 || size.height == 0 {
      continue;
    }
    let rect = DeviceIntRect::new(
      DeviceIntPoint::new(0, 0),
      DeviceIntPoint::new(size.width as i32, size.height as i32),
    );
    let Some(image) = surface.context.read_to_image(rect) else {
      // Nothing rendered yet; the next iteration retries.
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
    Command::CloseView { id } => {
      if let Some(webview_id) = remove_view(views, id_by_view, id) {
        // The driver's interaction target may be the view being closed; it
        // can no longer be selected once gone.
        if selected.as_ref() == Some(&webview_id) {
          *selected = None;
        }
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
    // Servo 0.9 exposes no embedder-side permission API to act on here;
    // accepted and ignored (same contract as the stub's unimplemented
    // commands) until one exists.
    Command::GrantPermission { .. } | Command::RevokePermission { .. } => {}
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
mod tests {
  use super::*;

  /// A protocol key becomes a Servo keyboard event: the state comes from
  /// `pressed`, modifiers are rebuilt from keyboard-types bits, repeat is
  /// verbatim, composing is always false, and the physical code is
  /// Unidentified (the protocol carries no physical-key information).
  #[test]
  fn keys_become_servo_keyboard_events() {
    let press = servo_input_event(&browser_protocol::InputEvent::Key {
      key: "Enter".to_string(),
      pressed: true,
      modifiers: 0x249, // shift | control | alt | meta (keyboard-types bits)
      repeat: true,
    })
    .expect("named keys parse");
    match press {
      ServoInputEvent::Keyboard(keyboard) => {
        assert_eq!(keyboard.event.state, KeyState::Down);
        assert_eq!(keyboard.event.key, servo::Key::Named(servo::NamedKey::Enter));
        assert_eq!(keyboard.event.code, Code::Unidentified);
        assert_eq!(keyboard.event.location, Location::Standard);
        assert_eq!(keyboard.event.modifiers, Modifiers::from_bits_truncate(0x249));
        assert!(keyboard.event.repeat);
        assert!(!keyboard.event.is_composing);
      }
      other => panic!("unexpected: {other:?}"),
    }

    // A released character key travels as Up, repeat cleared.
    let release = servo_input_event(&browser_protocol::InputEvent::Key {
      key: "a".to_string(),
      pressed: false,
      modifiers: 0,
      repeat: false,
    })
    .expect("character keys parse");
    match release {
      ServoInputEvent::Keyboard(keyboard) => {
        assert_eq!(keyboard.event.state, KeyState::Up);
        assert_eq!(keyboard.event.key, servo::Key::Character("a".into()));
        assert!(!keyboard.event.repeat);
      }
      other => panic!("unexpected: {other:?}"),
    }
  }

  /// The protocol's button codes map to Servo's buttons (0 primary, 1
  /// auxiliary, 2 secondary) and `pressed` to the action; the point is the
  /// protocol page coordinate cast into page pixels.
  #[test]
  fn pointer_buttons_become_servo_mouse_button_events() {
    let mapping = [
      (0_u8, MouseButton::Primary),
      (1, MouseButton::Auxiliary),
      (2, MouseButton::Secondary),
    ];
    for (button, expected) in mapping {
      for pressed in [true, false] {
        let event = servo_input_event(&browser_protocol::InputEvent::Pointer {
          x: 12.5,
          y: 340.25,
          button,
          pressed,
        })
        .expect("known button codes map");
        match event {
          ServoInputEvent::MouseButton(mouse) => {
            assert_eq!(mouse.button, expected);
            assert_eq!(
              mouse.action,
              if pressed {
                MouseButtonAction::Down
              } else {
                MouseButtonAction::Up
              }
            );
            assert_eq!(mouse.point, WebViewPoint::Page(Point2D::new(12.5_f32, 340.25_f32)));
          }
          other => panic!("unexpected: {other:?}"),
        }
      }
    }
  }

  /// Hover movement is a Servo mouse move at the page coordinate; there is
  /// no button state to carry.
  #[test]
  fn pointer_movement_becomes_a_servo_mouse_move() {
    let event = servo_input_event(&browser_protocol::InputEvent::PointerMoved { x: 7.5, y: 9.25 }).expect("moves");
    match event {
      ServoInputEvent::MouseMove(moved) => {
        assert_eq!(moved.point, WebViewPoint::Page(Point2D::new(7.5_f32, 9.25_f32)));
      }
      other => panic!("unexpected: {other:?}"),
    }
  }

  /// Wheel deltas keep their unit (line vs pixel) and axis; z is always
  /// zero on this path (no depth axis), and the point is the page
  /// coordinate. The modifiers passed to Servo are empty: the broker's
  /// input path carries none (see the comment in [`servo_input_event`]).
  #[test]
  fn wheel_deltas_keep_their_units_and_point() {
    let lines = servo_input_event(&browser_protocol::InputEvent::Scroll {
      x: 3.0,
      y: 4.0,
      delta_x: -1.0,
      delta_y: 2.5,
      lines: true,
    })
    .expect("wheel");
    match lines {
      ServoInputEvent::Wheel(wheel) => {
        assert_eq!(
          wheel.delta,
          WheelDelta {
            x: -1.0,
            y: 2.5,
            z: 0.0,
            mode: WheelMode::DeltaLine
          }
        );
        assert_eq!(wheel.point, WebViewPoint::Page(Point2D::new(3.0_f32, 4.0_f32)));
      }
      other => panic!("unexpected: {other:?}"),
    }

    let pixels = servo_input_event(&browser_protocol::InputEvent::Scroll {
      x: 0.0,
      y: 0.0,
      delta_x: 0.0,
      delta_y: -1.5,
      lines: false,
    })
    .expect("wheel");
    match pixels {
      ServoInputEvent::Wheel(wheel) => assert_eq!(wheel.delta.mode, WheelMode::DeltaPixel),
      other => panic!("unexpected: {other:?}"),
    }
  }

  /// Events the translator cannot represent are dropped rather than
  /// approximated: button codes without a page meaning, and key strings
  /// that are neither a single character nor a known named key. (NB: ""
  /// does *not* drop — keyboard-types parses it as an empty Character —
  /// so it is not used here; multi-character and control-character
  /// strings fail the parse.)
  #[test]
  fn unrepresentable_events_are_dropped() {
    for key in ["ab", "\u{0}"] {
      assert!(
        servo_input_event(&browser_protocol::InputEvent::Key {
          key: key.to_string(),
          pressed: true,
          modifiers: 0,
          repeat: false,
        })
        .is_none()
      );
    }
    for button in [3_u8, 7, 255] {
      assert!(
        servo_input_event(&browser_protocol::InputEvent::Pointer {
          x: 0.0,
          y: 0.0,
          button,
          pressed: true,
        })
        .is_none()
      );
    }
  }
}
