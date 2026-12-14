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
//! sharing one — and it also implements `read_to_image`, the seam the future
//! frame-export milestone (`FrameReady` + `FrameHandle`) will build on.

use super::{EVENT_QUEUE_CAPACITY, push_with_backpressure};
use browser_protocol::{Command, DEFAULT_VIEW_HEIGHT, DEFAULT_VIEW_WIDTH, Event, LoadState, ViewId};
use crossbeam_channel::{Receiver, Sender, select};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;

use dpi::PhysicalSize;
use servo::{
  EventLoopWaker, LoadStatus, Servo, ServoBuilder, SoftwareRenderingContext, WebView, WebViewBuilder, WebViewDelegate,
  WebViewId, opts::Opts,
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
struct ViewSurface {
  /// Kept alive so the view's surface survives: the `WebView` holds only a
  /// weak interest in the context, so dropping this `Rc` would destroy the
  /// surface the view is rendering into. Never read; its lifetime is the
  /// point of the field.
  #[expect(dead_code)]
  context: Rc<SoftwareRenderingContext>,
  webview: WebView,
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
struct EngineDelegate {
  /// Servo hands the delegate the `WebView` back, not our broker id; this
  /// reverse map is how a callback finds the id to attribute the event to.
  id_by_view: Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  queue: Rc<RefCell<VecDeque<Event>>>,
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
      self.push(Event::LoadState {
        id,
        state: map_load_status(status),
      });
    }
  }

  fn notify_crashed(&self, webview: WebView, _reason: String, _backtrace: Option<String>) {
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::Crashed { id });
    }
  }

  fn notify_new_frame_ready(&self, _webview: WebView) {
    // Frame export is a later milestone (zero-copy handoff, `FrameHandle`).
    // `read_to_image` on the software context is the seam it will use.
  }

  fn notify_closed(&self, webview: WebView) {
    // Content closed the browsing context itself (e.g. `window.close()`):
    // the view is gone, so the broker must forget the tab or it would keep
    // showing a dead tab forever. Report a failure, then drop the view's
    // surface on the next `CloseView` the broker sends (the broker owns the
    // teardown sequence, content only reports).
    if let Some(id) = self.lookup(&webview) {
      self.push(Event::LoadState {
        id,
        state: LoadState::Failed,
      });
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

/// Run the real Servo engine until the broker's command channel closes.
///
/// Called from [`super::spawn`] on a dedicated worker thread. The loop
/// multiplexes broker commands and Servo waker pings with `select!`: it
/// blocks when idle, wakes instantly on either input, and never busy-spins.
pub fn run(to_shell: Sender<Event>, from_shell: Receiver<Command>) {
  install_crypto_provider();

  let (wake_tx, wake_rx) = crossbeam_channel::unbounded::<()>();
  let waker = ChannelWaker(wake_tx);
  // A real profile dir for this session (kept alive below); `None` lets
  // Servo fall back to its own temp dir.
  let profile_dir = create_profile_dir();
  let mut opts = Opts::default();
  if let Some(dir) = profile_dir.as_ref() {
    opts.config_dir = Some(dir.path().to_path_buf());
  }
  let servo = ServoBuilder::default()
    .opts(opts)
    .event_loop_waker(Box::new(waker))
    .build();

  let id_by_view = Rc::new(RefCell::new(HashMap::new()));
  let queue = Rc::new(RefCell::new(VecDeque::with_capacity(EVENT_QUEUE_CAPACITY.min(64))));
  let delegate = Rc::new(EngineDelegate {
    id_by_view: id_by_view.clone(),
    queue: queue.clone(),
  });

  // broker ViewId -> the surface (context + webview) serving it. Each view
  // owns its own rendering context: resizing one view must not resize the
  // others, and Servo's `resize` resizes every webview sharing a context.
  let mut views: HashMap<ViewId, ViewSurface> = HashMap::new();

  loop {
    select! {
      recv(from_shell) -> cmd => {
        let Ok(cmd) = cmd else { break }; // broker gone: shut down
        handle_command(&servo, &delegate, &id_by_view, &mut views, cmd);
      }
      recv(wake_rx) -> _wake => {
        // A waker ping: nothing to do but let Servo process pending work.
      }
    }

    // Spin the loop once so Servo processes whatever the command triggered,
    // then flush buffered events to the broker.
    servo.spin_event_loop();
    flush_events(&to_shell, &queue);
  }
}

fn handle_command(
  servo: &Servo,
  delegate: &Rc<EngineDelegate>,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  views: &mut HashMap<ViewId, ViewSurface>,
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
      id_by_view.borrow_mut().insert(webview.id(), id);
      views.insert(id, ViewSurface { context, webview });
    }
    Command::Navigate { id, url } => {
      match (views.get(&id), Url::parse(&url)) {
        (Some(surface), Ok(parsed)) => {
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
      if let Some(surface) = views.get(&id) {
        if surface.webview.can_go_back() {
          surface.webview.go_back(1);
        }
      }
    }
    Command::GoForward { id } => {
      if let Some(surface) = views.get(&id) {
        if surface.webview.can_go_forward() {
          surface.webview.go_forward(1);
        }
      }
    }
    Command::CloseView { id } => {
      if let Some(surface) = views.remove(&id) {
        id_by_view.borrow_mut().remove(&surface.webview.id());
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
    // Input events and permission grants are later milestones; accepted and
    // ignored for now (same contract as the stub's unimplemented commands).
    Command::InputEvent { .. } | Command::GrantPermission { .. } | Command::RevokePermission { .. } => {}
  }
}

fn flush_events(to_shell: &Sender<Event>, queue: &Rc<RefCell<VecDeque<Event>>>) {
  while let Some(ev) = queue.borrow_mut().pop_front() {
    let _ = to_shell.send(ev);
  }
}
