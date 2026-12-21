//! The WebDriver driver protocol behind the adapter (ADR-0006).
//!
//! Servo ships a WebDriver HTTP server (`servo-webdriver-server` on
//! crates.io, MPL-2.0 like the engine); this module enables it and translates
//! its commands into the same Servo calls the broker path makes. Standard
//! WebDriver tooling — WPT harnesses, the tooling LLM agents already speak —
//! drives rowser with no rowser-specific protocol invented.
//!
//! Lifecycle: [`start`] spawns Servo's server thread on the requested port
//! and returns the channel its commands arrive on; the adapter loop drains
//! that channel after every wake. The server wakes the event loop after
//! sending each command, so drain-on-wake never misses one. A `Shutdown`
//! command ends the engine loop like any other exit.
//!
//! Session creation itself is upstream attach-only: `NewSession` waits (up
//! to five minutes) for a browsing context that already exists — nothing in
//! the handshake creates a page — so the entry crate keeps its short-lived
//! modes alive while this server runs (ledger EG-09).
//!
//! Security posture — read before enabling:
//! - Servo's server hardcodes a `0.0.0.0` bind (every interface, no
//!   bind-address option): anyone reachable on the network can drive the
//!   browser unless a firewall stops them. rowser therefore only starts the
//!   server when the user explicitly passes `--webdriver-port`, and
//!   [`start`] warns about it.
//! - Automation is a declared capability (`automation.enabled`, default
//!   off); a session that runs the server declares it on, so the reported
//!   posture always reflects what is running.
//! - Driver-supplied URLs are not trusted either: `LoadUrl` goes through
//!   the same fail-closed navigable-URL check (bounded length, absolute
//!   http/https only) as every other URL surface in the workspace. A
//!   refused load is logged and dropped like any unserviced command -
//!   the message carries no error channel - and the URL itself is never
//!   echoed into the log.
//! - The server thread panics on bind failure (upstream behaviour): in a
//!   debug build the process survives — its channel drops, [`drain`] notices
//!   the disconnect and stops — but release builds set `panic = "abort"`, so
//!   the panic takes the whole process down. Either way the driver never
//!   gets a session.
//!
//! Deliberate v1 gaps (documented, not hidden):
//! - `NewWindow` is refused: view ids belong to the broker's allocation, and
//!   a driver-created view with an unallocated id would break the protocol's
//!   uniqueness contract. The refusal drops the reply sender, which Servo's
//!   server panics on (`IPC failure when creating new webview`) — reachable
//!   only when a session is created while no view is open, which the entry
//!   crate's keep-alive (EG-09) prevents; tripped anyway, a debug build
//!   loses the server's dispatcher thread (every later request hangs) and a
//!   release build (`panic = "abort"`) dies with it.
//! - No user-prompt tracking: `CurrentUserPrompt` reports no prompt pending,
//!   `HandleUserPrompt`/`GetAlertText` report none, and `SendAlertText` is
//!   dropped. Pages that block on dialogs stall the driver until its timeout.
//! - Script evaluation cannot be interrupted by the driver (no interrupt
//!   sender is wired), and window geometry is viewport geometry: a headless
//!   session has no window manager, so window rects answer with the view's
//!   surface rect at scale factor 1, and `MaximizeWebView` answers with the
//!   current rect.
//! - Most commands for unknown views are logged and dropped — their message
//!   types carry no error channel, so the driver sees its own timeout (the
//!   same observable behaviour Servo's servoshell has). The two that carry
//!   a sender answer explicitly: `TakeScreenshot` reports
//!   `WebViewDoesNotExist`, and `CloseWebView` reports success because its
//!   postcondition already holds.
//!
//! Testing: every dispatch path here routes through a constructed engine
//! runtime and its view surfaces — this module is the FFI seam, with no pure
//! core to unit-test in isolation. What is covered without booting the
//! engine: `--webdriver-port` handling on builds without the `servo`
//! feature, where browser-entry's headless smoke test runs the binary as a
//! subprocess and requires exit 2 plus a pointer at the feature. With the
//! server running, driver-visible outcomes are the ones documented above,
//! deliberate gaps included.

use super::servo_adapter::{EngineDelegate, ViewSurface, remove_view};
use browser_protocol::{MAX_DIMENSION, ViewId};
use crossbeam_channel::{Receiver, TryRecvError};
use dpi::PhysicalSize;
use euclid::{Point2D, Size2D};
use servo::{
  DeviceIndependentIntRect, EventLoopWaker, RenderingContext, ScreenshotCaptureError, Servo, WebDriverCommandMsg,
  WebViewId,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Start Servo's WebDriver HTTP server on `port` and return the channel its
/// commands arrive on.
///
/// `waker` pokes the engine's event loop whenever the server hands over a
/// command, which is what lets the adapter drain the channel after every
/// wake instead of polling.
pub fn start(port: u16, waker: Box<dyn EventLoopWaker>) -> Receiver<WebDriverCommandMsg> {
  log::warn!(
    "WebDriver server starting on port {port}: Servo binds every interface \
      (0.0.0.0), so anyone reachable on the network can drive this browser"
  );
  let (sender, receiver) = crossbeam_channel::unbounded();
  webdriver_server::start_server(port, sender, waker, servo::Preferences::default());
  receiver
}

/// Drain pending driver commands; returns `false` when the driver asked for
/// shutdown and the engine loop should end.
///
/// Called after every wake of the adapter loop, before spinning Servo's
/// event loop: commands may trigger loads or input that the spin should
/// process, and `Shutdown` must end the loop before it spins again. The
/// server wakes the loop after sending each command, so `try_recv` finds
/// them without blocking. A disconnected channel (the server thread died —
/// e.g. its bind-failure panic) is logged once and disables further
/// draining.
pub fn drain(
  rx: &mut Option<Receiver<WebDriverCommandMsg>>,
  servo: &Servo,
  delegate: &EngineDelegate,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  views: &mut HashMap<ViewId, ViewSurface>,
  selected: &mut Option<WebViewId>,
) -> bool {
  loop {
    // Re-borrowed each iteration so a disconnect can clear `rx` without a
    // borrow conflict with the receiver being drained.
    let Some(receiver) = rx.as_ref() else {
      return true;
    };
    match receiver.try_recv() {
      Ok(msg) => {
        if !dispatch(msg, servo, delegate, id_by_view, views, selected) {
          return false;
        }
      }
      Err(TryRecvError::Empty) => break,
      Err(TryRecvError::Disconnected) => {
        log::warn!("WebDriver server channel closed; driver commands are no longer accepted");
        *rx = None;
        break;
      }
    }
  }
  true
}

/// Handle one driver command. Returns `false` on `Shutdown`.
fn dispatch(
  msg: WebDriverCommandMsg,
  servo: &Servo,
  delegate: &EngineDelegate,
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  views: &mut HashMap<ViewId, ViewSurface>,
  selected: &mut Option<WebViewId>,
) -> bool {
  match msg {
    WebDriverCommandMsg::Shutdown => return false,

    WebDriverCommandMsg::ResetAllCookies(sender) => {
      servo.site_data_manager().clear_cookies(None);
      let _ = sender.send(());
    }

    // Navigation state and load-status plumbing live in the engine: the
    // constellation answers these itself, and load-status senders stream
    // navigation status straight to the driver. Script commands run on the
    // script thread (no interrupt support wired yet — see module docs).
    WebDriverCommandMsg::IsBrowsingContextOpen(..)
    | WebDriverCommandMsg::IsNavigationInProgress(..)
    | WebDriverCommandMsg::ScriptCommand(..)
    | WebDriverCommandMsg::AddLoadStatusSender(..)
    | WebDriverCommandMsg::RemoveLoadStatusSender(..)
    | WebDriverCommandMsg::FocusBrowsingContext(..) => {
      servo.execute_webdriver_command(msg);
    }

    WebDriverCommandMsg::IsWebViewOpen(webview_id, sender) => {
      let _ = sender.send(id_by_view.borrow().contains_key(&webview_id));
    }

    WebDriverCommandMsg::GetAllWebViews(sender) => {
      let ids: Vec<WebViewId> = id_by_view.borrow().keys().copied().collect();
      let _ = sender.send(ids);
    }

    // A headless session has no focus concept: "selected for interaction"
    // is the most recently created live view, which is what a driver
    // session starts with anyway.
    WebDriverCommandMsg::GetWebViewSelectedForInteraction(sender) => {
      let _ = sender.send(*selected);
    }
    WebDriverCommandMsg::SelectWebViewForInteraction(webview_id) => {
      if id_by_view.borrow().contains_key(&webview_id) {
        *selected = Some(webview_id);
      } else {
        log::warn!("driver selected an unknown webview {webview_id:?} for interaction");
      }
    }

    WebDriverCommandMsg::LoadUrl(webview_id, url) => match surface_for(id_by_view, views, webview_id) {
      None => log::warn!("driver tried to load into unknown webview {webview_id:?}"),
      Some(surface) => {
        // The broker path validates URLs at the shells before a command
        // is ever sent; this seam arrives from the network instead, so
        // it applies the same check here rather than trusting the driver.
        // A refusal follows the module's documented pattern for commands
        // it will not service: log, drop, let the driver time out.
        if browser_sandbox::validate_navigable_url(url.as_str()) {
          surface.webview.load(url);
        } else {
          log::warn!("driver tried to load a refused URL into webview {webview_id:?}");
        }
      }
    },
    WebDriverCommandMsg::Refresh(webview_id) => match surface_for(id_by_view, views, webview_id) {
      Some(surface) => surface.webview.reload(),
      None => log::warn!("driver tried to refresh unknown webview {webview_id:?}"),
    },
    WebDriverCommandMsg::GoBack(webview_id) => match surface_for(id_by_view, views, webview_id) {
      Some(surface) if surface.webview.can_go_back() => {
        let _ = surface.webview.go_back(1);
      }
      Some(_) => {}
      None => log::warn!("driver tried to go back in unknown webview {webview_id:?}"),
    },
    WebDriverCommandMsg::GoForward(webview_id) => match surface_for(id_by_view, views, webview_id) {
      Some(surface) if surface.webview.can_go_forward() => {
        let _ = surface.webview.go_forward(1);
      }
      Some(_) => {}
      None => log::warn!("driver tried to go forward in unknown webview {webview_id:?}"),
    },

    WebDriverCommandMsg::InputEvent(webview_id, input_event, ack) => {
      match surface_for(id_by_view, views, webview_id) {
        Some(surface) => {
          let event_id = surface.webview.notify_input_event(input_event);
          if let Some(ack) = ack {
            // Release the driver's wait once the page has handled the event
            // (`notify_input_event_handled`); the message contract asks for
            // exactly one ack per event. Servo's own servoshell drops the
            // sender instead — rowser honours the contract it documents.
            delegate.track_webdriver_input_event(webview_id, event_id, ack);
          }
        }
        None => log::warn!("driver sent input to unknown webview {webview_id:?}"),
      }
    }

    WebDriverCommandMsg::GetWindowRect(webview_id, sender) => match surface_for(id_by_view, views, webview_id) {
      Some(surface) => {
        let _ = sender.send(rect_of(&surface.context));
      }
      None => log::warn!("driver queried the window rect of unknown webview {webview_id:?}"),
    },
    WebDriverCommandMsg::GetViewportSize(webview_id, sender) => {
      match surface_for(id_by_view, views, webview_id) {
        Some(surface) => {
          // No HiDPI notion without a display: the surface size in device
          // pixels is the viewport size at scale factor 1.
          let size = surface.context.size();
          let _ = sender.send(Size2D::new(size.width as f32, size.height as f32));
        }
        None => log::warn!("driver queried the viewport size of unknown webview {webview_id:?}"),
      }
    }
    WebDriverCommandMsg::SetWindowRect(webview_id, requested, sender) => {
      match surface_for(id_by_view, views, webview_id) {
        Some(surface) => {
          // Headless sessions have no window position; resize only. Servo
          // clamps to its 1px minimum inside `resize`; the protocol's
          // magnitude ceiling keeps driver-requested allocations sane.
          let width = requested.size().width.clamp(1, MAX_DIMENSION as i32);
          let height = requested.size().height.clamp(1, MAX_DIMENSION as i32);
          surface.webview.resize(PhysicalSize::new(width as u32, height as u32));
          // Report the achieved rect: the context size after Servo's clamp.
          let _ = sender.send(rect_of(&surface.context));
        }
        None => log::warn!("driver tried to resize unknown webview {webview_id:?}"),
      }
    }
    WebDriverCommandMsg::MaximizeWebView(webview_id, sender) => {
      match surface_for(id_by_view, views, webview_id) {
        Some(surface) => {
          // No window manager headless: "maximize" is a no-op; report the
          // current rect so the driver's geometry queries stay consistent.
          let _ = sender.send(rect_of(&surface.context));
        }
        None => log::warn!("driver tried to maximize unknown webview {webview_id:?}"),
      }
    }

    WebDriverCommandMsg::TakeScreenshot(webview_id, rect, sender) => {
      match surface_for(id_by_view, views, webview_id) {
        Some(surface) => {
          // CSS-pixel rect -> Servo's webview rect. The pixels travel back
          // on the driver's own channel — never the broker seam (the
          // zero-copy rule applies to automation output too, ADR-0006).
          let rect = rect.map(|rect| rect.to_box2d().into());
          surface.webview.take_screenshot(rect, move |result| {
            if sender.send(result).is_err() {
              log::warn!("driver abandoned a screenshot request");
            }
          });
        }
        None => {
          let _ = sender.send(Err(ScreenshotCaptureError::WebViewDoesNotExist));
        }
      }
    }

    WebDriverCommandMsg::CloseWebView(webview_id, sender) => {
      // Bind first: a `borrow()` held inside the match scrutinee would live
      // until the end of the match and clash with `remove_view`'s mutable
      // borrow of the same map.
      let view_id = id_by_view.borrow().get(&webview_id).copied();
      match view_id {
        Some(view_id) => {
          if selected.as_ref() == Some(&webview_id) {
            *selected = None;
          }
          remove_view(views, id_by_view, view_id);
          let _ = sender.send(());
        }
        // Closing an already-gone view satisfies the command's postcondition
        // (the view is closed); report success rather than stalling the
        // driver on a timeout. Servo's servoshell drops the sender here.
        None => {
          log::warn!("driver asked to close unknown webview {webview_id:?}");
          let _ = sender.send(());
        }
      }
    }

    WebDriverCommandMsg::NewWindow(_type_hint, sender) => {
      // Refused in v1: view ids belong to the broker's allocation scheme,
      // and a driver-created view with an unallocated id would break the
      // protocol's uniqueness contract. Dropping the sender panics Servo's
      // waiting handshake (see module docs).
      log::warn!("WebDriver NewWindow is not supported yet; request dropped");
      drop(sender);
    }

    // No dialog tracking in v1 (see module docs): report no prompt pending
    // and let dialog-driven pages stall the driver until its own timeout.
    WebDriverCommandMsg::CurrentUserPrompt(_webview_id, sender) => {
      let _ = sender.send(None);
    }
    WebDriverCommandMsg::HandleUserPrompt(_webview_id, _action, sender) => {
      let _ = sender.send(Err(()));
    }
    WebDriverCommandMsg::GetAlertText(_webview_id, sender) => {
      let _ = sender.send(Err(()));
    }
    WebDriverCommandMsg::SendAlertText(_webview_id, _text) => {}
  }
  true
}

/// The view serving `webview_id`, if it is one of ours.
fn surface_for<'a>(
  id_by_view: &Rc<RefCell<HashMap<WebViewId, ViewId>>>,
  views: &'a HashMap<ViewId, ViewSurface>,
  webview_id: WebViewId,
) -> Option<&'a ViewSurface> {
  let id = id_by_view.borrow().get(&webview_id).copied()?;
  views.get(&id)
}

/// The view's surface rect in device-independent pixels: a headless session
/// has no window chrome, so the view's surface *is* the window for driver
/// geometry purposes. No display means no HiDPI notion: scale factor 1, so
/// the surface size in device pixels is already the answer.
fn rect_of(context: &servo::SoftwareRenderingContext) -> DeviceIndependentIntRect {
  let size = context.size();
  DeviceIndependentIntRect::from_origin_and_size(Point2D::origin(), Size2D::new(size.width as i32, size.height as i32))
}
