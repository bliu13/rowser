//! The iced frontend: window, tab strip, menu bar, address bar, and the
//! viewport.
//!
//! Pure presentation on top of [`Shell`](crate::Shell): every mutation goes
//! through the broker API (`open_tab`, `close_tab`, `pump_events`,
//! `set_feature`, `decide_permission`), so the security posture (validation,
//! feature gates) is unchanged by having a UI. The viewport renders the
//! selected tab's latest engine frame (raw RGBA from the frame store, via
//! iced's `image-without-codecs` feature — no decoder involved); before the
//! first frame arrives it shows a loading placeholder.
//!
//! Layout follows the modern browser convention: a tab strip across the top
//! (tabs with close buttons, plus a "+" to add), a menu/navigation row
//! beneath it, then the viewport. Menu items are plain buttons in a row —
//! iced 0.14 has no native menu-bar widget, and a button row is the
//! dependency-free way to get the same affordance.

use crate::Shell;
use crate::theme::{spacing, typography, window};
use browser_config::{BROWSER_NAME, FeatureConfig, FeatureRow, FeatureStatus};
use browser_protocol::{ContextMenuAction, DialogKind, InputEvent, Permission, ViewId};
use iced::advanced::Overlay;
use iced::advanced::layout;
use iced::advanced::layout::Node;
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Widget};
// `crate::Shell` (the broker) already claims the name; the widget trait's
// shell is a different type.
use iced::advanced::Shell as IcedShell;
use iced::event::Status;
use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};
use iced::widget::Row;
use iced::widget::image::{FilterMethod, Handle};
use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, ContentFit, Element, Event, Length, Point, Rectangle, Size, Subscription, Task, Vector};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

/// Poll interval for draining engine events. The stub engine replies
/// immediately; the real engine pushes `FrameReady` events on its own
/// schedule, and this poll is what carries them into the viewport.
const EVENT_POLL: Duration = Duration::from_millis(EVENT_POLL_MS);

/// Poll interval in milliseconds.
const EVENT_POLL_MS: u64 = 100;

/// URL opened by the "+" button: a neutral placeholder page, not a
/// search-engine default.
const NEW_TAB_URL: &str = "https://example.com";

/// Edge length, in pixels, of the favicon shown in a tab-strip label. Favicons
/// are tiny by nature; the strip scales any icon to this box rather than
/// letting a large one stretch the tab.
const TAB_ICON_SIZE: f32 = 16.0;

/// Glyphs used by the toolbar controls. Kept as named constants so the
/// button labels are not scattered inline magic characters.
mod glyphs {
  pub const BACK: &str = "←";
  pub const FORWARD: &str = "→";
  pub const RELOAD: &str = "↻";
  pub const NEW_TAB: &str = "+";
  pub const CLOSE_TAB: &str = "×";
  pub const MENU: &str = "☰";
}

/// Address-bar placeholder text.
const ADDRESS_PLACEHOLDER: &str = "Enter a URL…";

/// The widest the context-menu panel grows before its entries would wrap:
/// the panel is anchored at the pointer, so it cannot stretch to the whole
/// window — the cap keeps it near a native menu's width while staying
/// readable (labels are engine-authored and unbounded).
const MENU_MAX_WIDTH: f32 = 320.0;

/// The browser-level keyboard shortcuts. Letters match on the character
/// the key produced, lower-cased; Shift does not block a match (every
/// binding lives in Chrome or Firefox too). Tab and the arrows match their
/// named keys. The set is deliberately narrow: browser chrome only. Page-
/// level keys stay with the page — Ctrl+A/C/V/F/X/Z belong to the focused
/// element and any future in-page find (an engine gap), not to shell
/// shortcuts. On macOS the Command key stands in for Control (see
/// [`shortcut_for`]). Public because it rides a variant of the public
/// [`Message`] enum: a private type in a reachable field is a
/// `private_interfaces` warning, and there is nothing to elide here.
#[derive(Debug, Clone, PartialEq)]
pub enum Shortcut {
  /// Ctrl/Cmd+T: open a new tab and select it.
  NewTab,
  /// Ctrl/Cmd+W: close the selected tab.
  CloseTab,
  /// Ctrl/Cmd+R: reload the selected tab.
  Reload,
  /// Ctrl/Cmd+Tab: cycle to the next tab in strip order.
  NextTab,
  /// Ctrl+Shift+Tab: cycle to the previous tab (the Shift makes it
  /// distinct from [`Shortcut::NextTab`]).
  PreviousTab,
  /// Alt+ArrowLeft / Alt+ArrowRight: history steps. The arrows carry no
  /// Ctrl/Cmd, which keeps them off the page's own arrow-key handling.
  GoBack,
  GoForward,
  /// Ctrl/Cmd+<digit>: select the Nth tab (1-9); 0 is unbound so it does
  /// not collide with a zoom reset if one is ever added.
  SelectTabByIndex(u8),
}

/// Messages the iced runtime can deliver to the application.
#[derive(Debug, Clone)]
pub enum Message {
  /// Timer tick: drain engine events into broker state.
  EngineEvents,
  /// The user edited the address bar.
  AddressChanged(String),
  /// The user pressed Enter or clicked Go in the address bar.
  /// Navigates the selected tab when there is one, opens a new tab otherwise.
  Navigate,
  /// The user clicked ← in the toolbar: step back through the selected
  /// tab's session history.
  GoBack,
  /// The user clicked → in the toolbar: step forward. See [`Message::GoBack`].
  GoForward,
  /// The user clicked ↻ in the toolbar: re-load the selected tab's current
  /// document.
  Reload,
  /// The user clicked a tab in the tab strip.
  SelectTab(ViewId),
  /// The user clicked the close button on a tab.
  CloseTab(ViewId),
  /// The user clicked "+".
  NewTab,
  /// The user toggled a feature row in the settings view.
  ToggleFeature { key: String, enabled: bool },
  /// The user switched between the browser view and settings.
  ShowSettings(bool),
  /// The user decided a pending permission request for the selected tab.
  DecidePermission { permission: Permission, allow: bool },
  /// The user edited a prompt dialog's text entry. Keyed by view and dialog
  /// id so an edit can never land on another tab's or another dialog's
  /// entry.
  DialogTextChanged {
    view: ViewId,
    dialog_id: u64,
    value: String,
  },
  /// The user decided a held JavaScript dialog for the selected tab:
  /// `accepted` is the Ok/Cancel choice.
  DecideDialog { dialog_id: u64, accepted: bool },
  /// The user dismissed a notification toast. Carries the view and the
  /// notice's id as rendered, so a close button drawn for an older notice
  /// cannot clear a newer one that arrived in between (see
  /// [`Shell::dismiss_notification`]).
  DismissNotification { view: ViewId, notification_id: u64 },
  /// The user picked an entry from a tab's open context menu. Carries the
  /// menu id as rendered, so a click drawn for a withdrawn menu cannot
  /// answer a newer one (see [`Shell::resolve_menu`]).
  ContextMenuAction {
    view: ViewId,
    menu_id: u64,
    action: ContextMenuAction,
  },
  /// The user dismissed a tab's open context menu without selecting — the
  /// panel's close affordance. Same stale-id guard as
  /// [`Message::ContextMenuAction`].
  DismissContextMenu { view: ViewId, menu_id: u64 },
  /// An input event for the selected tab's page, produced by the viewport
  /// widget (pointer, scroll) or the keyboard subscription.
  Input(InputEvent),
  /// A windowing-system input-method event (OS IME candidate windows and
  /// commits) that no widget captured. Mapped to protocol IME events in
  /// [`App::update`], which tracks the composition state the mapping needs.
  InputMethod(iced::advanced::input_method::Event),
  /// An uncaptured key press matched a browser-level shortcut (see
  /// [`Shortcut`] and [`shortcut_for`]): the press is consumed here and
  /// never reaches the page. The matching release is suppressed by the
  /// listener itself — see [`release_consumed`] — so the page does not hear
  /// the other half of a consumed combo.
  Shortcut(Shortcut),
  /// The pointer moved inside the viewport widget: its position in window
  /// coordinates, published by the widget so a context menu can anchor at
  /// the cursor (see [`App::menu_overlay`]). Only positions that changed are
  /// published.
  PointerPosition(Point),
  /// The window was resized. Every open view is told the new page-area
  /// bounds so Servo repaints at the right size instead of leaving the
  /// viewport letterboxed inside a stale frame (see [`App::resize_all_views`]).
  WindowResized(Size),
}

/// Application state: the broker plus the presentation data the UI needs.
#[derive(Debug, Default)]
pub struct App {
  shell: Shell,
  address: String,
  selected: Option<ViewId>,
  show_settings: bool,
  /// Cached iced image handle for the selected tab's frame: `(view id,
  /// frame generation, handle)`. Rebuilt only when the selection or the
  /// generation changes (see [`App::refresh_viewport`]), so idle polls reuse
  /// the handle — a cheap clone — instead of copying the whole pixel buffer
  /// and registering a fresh texture id with iced's cache every tick.
  viewport_frame: Option<(ViewId, u64, Handle)>,
  /// Per-tab mirror of the shell's favicon cache for the tab strip:
  /// `(favicon generation, handle)`, keyed by view id. Rebuilt only when a
  /// tab's generation moves (see [`App::refresh_tab_icons`]); an entry
  /// exists only while the tab has an icon — a clear removes it.
  tab_icons: HashMap<ViewId, (u64, Handle)>,
  /// The tab and URL the address field was last synced from (by
  /// [`App::sync_address`] / [`App::sync_address_from_poll`]). The engine
  /// poll only overwrites the field when this disagrees with the selected
  /// tab's current URL, so in-progress edits survive the tick; explicit
  /// selection changes force-sync and refresh it.
  synced_from: Option<(ViewId, String)>,
  /// Termination signal recorded by the entry binary's watcher (`rowser`
  /// owns the watching; this crate only reads the flag): `0` while none has
  /// arrived, otherwise the signal number. Checked on every engine poll —
  /// when set, the app asks iced to exit and the process reports the signal
  /// through its exit status.
  signalled: Arc<AtomicU8>,
  /// Prompt-dialog text entries in progress, keyed by `(view, dialog id)`:
  /// what the user has typed into a `prompt`'s field. An entry exists only
  /// once the user has typed — the rendered value falls back to the page's
  /// pre-filled default — and spent entries are pruned after every message
  /// (see [`App::prune_dialog_inputs`]).
  dialog_inputs: HashMap<(ViewId, u64), String>,
  /// Whether an input-method composition is currently open for the selected
  /// view: windowing-system IME events do not name composition phases, so
  /// turning them into the engine's lifecycle (start/update/end) needs this
  /// state (see [`App::apply_ime_event`]). Reset when the selection changes
  /// — a composition never spans tabs.
  ime_composing: bool,
  /// The last pointer position published by the viewport widget, in window
  /// coordinates (`None` until the pointer has been seen): the anchor a
  /// context menu opens at, since the engine reports no position of its own
  /// (see [`App::menu_overlay`]).
  pointer: Option<Point>,
}

impl App {
  /// Build the app with the WebDriver server hosted on `webdriver_port`
  /// (ADR-0006) and the entry binary's termination-signal flag (see the
  /// field docs). Constructed field by field on purpose: `Self::default()`
  /// would spawn a second engine worker for the default shell.
  fn with_webdriver(webdriver_port: Option<u16>, signalled: Arc<AtomicU8>) -> Self {
    Self {
      shell: Shell::with_config(FeatureConfig::with_defaults(), webdriver_port),
      address: String::new(),
      selected: None,
      show_settings: false,
      viewport_frame: None,
      tab_icons: HashMap::new(),
      synced_from: None,
      signalled,
      dialog_inputs: HashMap::new(),
      ime_composing: false,
      pointer: None,
    }
  }

  fn select(&mut self, id: ViewId) {
    self.selected = Some(id);
    // A composition never spans tabs: whatever the previous view had open
    // is not this view's to finish.
    self.ime_composing = false;
    self.sync_address();
  }

  /// Open `url` in a new tab and select it. Returns the new tab's id, or
  /// `None` if the URL was refused — fail-closed, same validation as
  /// `navigate`; a refusal leaves the tab set and selection untouched.
  fn new_tab(&mut self, url: &str) -> Option<ViewId> {
    let id = self.shell.open_tab(url)?;
    self.select(id);
    Some(id)
  }

  /// Close a tab and move selection to a surviving neighbour (or none).
  fn close_tab(&mut self, id: ViewId) {
    self.shell.close_tab(id);
    if self.selected == Some(id) {
      self.selected = self.shell.tab_urls().first().map(|(next, _)| *next);
      // The selection moved (or vanished): the composition tracking belongs
      // to neither view any more.
      self.ime_composing = false;
      self.sync_address();
    }
  }

  /// Force-refresh the address field from the selected tab's URL: explicit
  /// user actions (selecting a tab, closing the selected one) always adopt
  /// the new selection's URL and record it as the sync source.
  fn sync_address(&mut self) {
    if let (Some(id), Some(url)) = (self.selected, self.selected_url()) {
      self.address = url.clone();
      self.synced_from = Some((id, url));
    }
  }

  /// Engine-poll refresh: adopt the selected tab's URL only when it changed
  /// since the last sync. Syncing unconditionally would clobber whatever the
  /// user is typing into the field on every poll tick (100 ms), making typed
  /// navigation impossible; engine-driven changes (a redirect landing as
  /// `UrlChanged`, for example) still reach the field on the next tick.
  fn sync_address_from_poll(&mut self) {
    let Some(id) = self.selected else {
      return;
    };
    let Some(url) = self.shell.tab(id).map(|tab| tab.url.clone()) else {
      return;
    };
    let stale = match &self.synced_from {
      Some((synced_id, synced_url)) => *synced_id != id || *synced_url != url,
      None => true,
    };
    if stale {
      self.address = url.clone();
      self.synced_from = Some((id, url));
    }
  }

  fn selected_url(&self) -> Option<String> {
    self
      .selected
      .and_then(|id| self.shell.tab(id))
      .map(|tab| tab.url.clone())
  }
}

/// Entry point for the iced application. Called by the `rowser` binary.
///
/// `webdriver_port`, when `Some`, hosts Servo's WebDriver HTTP server on
/// that port for the session (ADR-0006), so external drivers can drive the
/// windowed browser.
///
/// `signalled` is the entry binary's termination-signal flag (see the
/// [`App::signalled`] field docs): a recorded signal exits the app on the
/// next engine poll instead of waiting for the window to close.
/// The window's view: the app's layout with the held context menu carried as
/// the overlay. A named function, not a closure: `iced::application` needs a
/// view valid for *any* lifetime, and a closure would be checked against one
/// specific borrowed reference.
fn view(app: &App) -> Root<'_> {
  Root::new(app.view(), app.menu_overlay())
}

pub fn run(webdriver_port: Option<u16>, signalled: Arc<AtomicU8>) -> iced::Result {
  iced::application(
    move || App::with_webdriver(webdriver_port, Arc::clone(&signalled)),
    App::update,
    view,
  )
  .title(BROWSER_NAME)
  .theme(|app: &App| crate::theme::iced_theme(app.shell.theme_preference()))
  .window(iced::window::Settings {
    size: window::SIZE,
    min_size: Some(window::MIN_SIZE),
    ..iced::window::Settings::default()
  })
  .subscription(App::subscription)
  .run()
}

impl App {
  fn update(&mut self, message: Message) -> Task<Message> {
    match message {
      Message::EngineEvents => {
        // A termination signal was recorded (SIGINT/SIGTERM): wind the
        // window down through iced's exit instead of waiting for the user.
        // The engine teardown rides the Shell's Drop when the app goes away.
        if self.signalled.load(Ordering::Acquire) != 0 {
          return iced::exit();
        }
        self.shell.pump_events();
        self.sync_address_from_poll();
      }
      Message::AddressChanged(value) => self.address = value,
      Message::Navigate => {
        let trimmed = self.address.trim().to_string();
        match browser_core::address::resolve(&trimmed) {
          Some(resolved) => {
            // The selected tab navigates in place; otherwise the resolved
            // URL opens a new tab. Whichever tab ends up owning the load
            // gets the resolution's fallback armed — or cleared, for an
            // explicit URL: inference never downgrades what was typed.
            let id = match self.selected {
              Some(id) if self.shell.navigate(id, &resolved.url) => Some(id),
              _ => self.new_tab(&resolved.url),
            };
            if let Some(id) = id {
              self.shell.set_scheme_fallback(id, resolved.http_fallback);
            }
          }
          None if trimmed.is_empty() => {}
          // Neither a URL nor a bare host: not navigable as typed. This is
          // where a future search integration would hook in; the typed
          // text itself is never logged.
          None => {
            log::info!("address-bar input is not navigable as typed; no tab opened");
          }
        }
      }
      Message::GoBack => {
        if let Some(id) = self.selected {
          self.shell.go_back(id);
        }
      }
      Message::GoForward => {
        if let Some(id) = self.selected {
          self.shell.go_forward(id);
        }
      }
      Message::Reload => {
        if let Some(id) = self.selected {
          self.shell.reload(id);
        }
      }
      Message::SelectTab(id) => self.select(id),
      Message::CloseTab(id) => self.close_tab(id),
      Message::NewTab => {
        self.new_tab(NEW_TAB_URL);
      }
      Message::ToggleFeature { key, enabled } => {
        self.shell.set_feature(&key, enabled);
      }
      Message::ShowSettings(show) => self.show_settings = show,
      Message::DecidePermission { permission, allow } => {
        if let Some(id) = self.selected {
          self.shell.decide_permission(id, permission, allow);
        }
      }
      Message::DialogTextChanged { view, dialog_id, value } => {
        self.dialog_inputs.insert((view, dialog_id), value);
      }
      Message::DecideDialog { dialog_id, accepted } => {
        if let Some(id) = self.selected {
          // A prompt submission carries its entry: the typed text when the
          // user edited the field, the page's pre-filled default otherwise —
          // the field renders that default, so Ok must submit what it shows.
          // Only an acceptance carries a value: a cancel answers without one
          // (the engine ignores it), as an alert carries no value and a
          // confirm only the choice.
          let text = match self
            .shell
            .pending_dialogs(id)
            .into_iter()
            .find(|dialog| dialog.dialog_id == dialog_id)
          {
            Some(dialog) if accepted && dialog.kind == DialogKind::Prompt => Some(
              self
                .dialog_inputs
                .get(&(id, dialog_id))
                .cloned()
                .unwrap_or(dialog.default_value),
            ),
            _ => None,
          };
          self.shell.resolve_dialog(id, dialog_id, accepted, text);
        }
      }
      Message::DismissNotification { view, notification_id } => {
        // The shell refuses a stale id: a newer notice that arrived since
        // this toast was drawn stays up.
        self.shell.dismiss_notification(view, notification_id);
      }
      Message::ContextMenuAction { view, menu_id, action } => {
        // Same stale-id rule as the toast: the engine may have withdrawn
        // this menu (dismissal event) between drawing the panel and the
        // click landing. The refusal is silent by design — a late click on
        // a gone menu has nothing to tell the user.
        self.shell.resolve_menu(view, menu_id, action);
      }
      Message::DismissContextMenu { view, menu_id } => {
        self.shell.dismiss_menu(view, menu_id);
      }
      Message::Input(event) => {
        if let Some(id) = self.selected {
          self.shell.send_input(id, event);
        }
      }
      Message::InputMethod(ime_event) => {
        // IME events belong to the page only while the engine reports a
        // focused editable element for the selected view: iced's own text
        // fields capture their commits but leave preedit chatter uncaptured,
        // so without the engine's focus report that chatter would reach a
        // page with nothing to compose into. The lifecycle mapping is
        // stateful and lives in [`App::apply_ime_event`].
        if let Some(id) = self.selected.filter(|id| self.shell.ime_focused(*id)) {
          self.apply_ime_event(id, ime_event);
        } else {
          // No page context: any tracked composition belongs to a view that
          // no longer owns the input method — forget it.
          self.ime_composing = false;
        }
      }
      Message::PointerPosition(position) => self.pointer = Some(position),
      Message::WindowResized(size) => self.resize_all_views(size),
      Message::Shortcut(shortcut) => match shortcut {
        Shortcut::NewTab => {
          self.new_tab(NEW_TAB_URL);
        }
        Shortcut::CloseTab => {
          if let Some(id) = self.selected {
            self.close_tab(id);
          }
        }
        Shortcut::Reload => {
          if let Some(id) = self.selected {
            self.shell.reload(id);
          }
        }
        Shortcut::GoBack => {
          if let Some(id) = self.selected {
            self.shell.go_back(id);
          }
        }
        Shortcut::GoForward => {
          if let Some(id) = self.selected {
            self.shell.go_forward(id);
          }
        }
        Shortcut::NextTab | Shortcut::PreviousTab => {
          // Cycle in strip order (creation order — the strip's own order,
          // see `tab_urls`), wrapping at both ends. With no valid current
          // selection, NextTab lands on the first tab and PreviousTab on
          // the last — each direction's natural entry point.
          let ids: Vec<_> = self.shell.tab_urls().into_iter().map(|(id, _)| id).collect();
          if !ids.is_empty() {
            let current = ids.iter().position(|&id| Some(id) == self.selected);
            let forward = matches!(shortcut, Shortcut::NextTab);
            let next = match (forward, current) {
              (true, Some(pos)) => (pos + 1) % ids.len(),
              (true, None) => 0,
              (false, Some(pos)) => (pos + ids.len() - 1) % ids.len(),
              (false, None) => ids.len() - 1,
            };
            self.select(ids[next]);
          }
        }
        Shortcut::SelectTabByIndex(index) => {
          // 1-based, like the binding's namesake in every browser: index 0
          // is unreachable (the resolver maps digits 1-9 only).
          let ids: Vec<_> = self.shell.tab_urls().into_iter().map(|(id, _)| id).collect();
          if let Some(&id) = ids.get((index - 1) as usize) {
            self.select(id);
          }
        }
      },
    }
    self.refresh_viewport();
    self.refresh_tab_icons();
    self.prune_dialog_inputs();
    Task::none()
  }

  /// Tell every open view the new page-area bounds after a window resize,
  /// and remember the size so tabs opened from now on start at it.
  ///
  /// The engine paints at whatever size its rendering context was created
  /// with; without this, resizing the window would leave frames at the old
  /// size and the viewport widget's `Contain` fit would letterbox them.
  /// The bounds are the whole-window size because the tab strip and toolbar
  /// are shell chrome drawn above the page — the engine's surface is the
  /// page area alone, and iced scales the frame into whatever bounds the
  /// viewport widget has. Logical-to-physical conversion needs a scale
  /// factor this single-window architecture does not track; the engine
  /// clamps to at least 1px internally and refuses absurd sizes, so the
  /// clamp here keeps it from seeing a refused resize.
  fn resize_all_views(&mut self, size: Size) {
    use browser_protocol::MAX_DIMENSION;
    let width = (size.width as u32).clamp(1, MAX_DIMENSION);
    let height = (size.height as u32).clamp(1, MAX_DIMENSION);
    self.shell.set_view_size(width, height);
    for (id, _) in self.shell.tab_urls() {
      self.shell.resize_view(id, width, height);
    }
  }

  /// Map one raw windowing-system input-method event onto the engine's
  /// composition lifecycle and send it to `id`. The mapping is stateful
  /// ([`App::ime_composing`]): the OS events do not name composition phases,
  /// so the app derives them — the first non-empty preedit opens a
  /// composition (Servo's canonical start-then-update), later preedits
  /// replace it (an empty preedit is a cleared candidate window), a commit
  /// ends it, and a session that closes mid-composition abandons it.
  fn apply_ime_event(&mut self, id: ViewId, event: iced::advanced::input_method::Event) {
    use iced::advanced::input_method::Event as Ime;
    match event {
      // The OS session opened: nothing to tell the engine yet — Servo's
      // composition begins with the first preedit. A session that reopens
      // without a close in between starts over.
      Ime::Opened => self.ime_composing = false,
      Ime::Preedit(text, _) if !text.is_empty() => {
        if self.ime_composing {
          self.send_ime(
            id,
            browser_protocol::ImeEvent::Composition {
              state: browser_protocol::ImeCompositionState::Update,
              text,
            },
          );
        } else {
          // Servo's canonical sequence: start with the empty initial
          // preedit, then the first update carrying the full text.
          self.send_ime(
            id,
            browser_protocol::ImeEvent::Composition {
              state: browser_protocol::ImeCompositionState::Start,
              text: String::new(),
            },
          );
          self.send_ime(
            id,
            browser_protocol::ImeEvent::Composition {
              state: browser_protocol::ImeCompositionState::Update,
              text,
            },
          );
          self.ime_composing = true;
        }
      }
      // A cleared preedit (the empty string) inside a composition: the
      // engine sees an empty update. Outside one there is nothing to clear.
      Ime::Preedit(text, _) => {
        if self.ime_composing {
          self.send_ime(
            id,
            browser_protocol::ImeEvent::Composition {
              state: browser_protocol::ImeCompositionState::Update,
              text,
            },
          );
        }
      }
      // A commit: inside a composition it ends it (the engine's `end`
      // carries the committed text); outside one it commits directly —
      // Servo accepts a commit without an active composition.
      Ime::Commit(text) => {
        if self.ime_composing {
          self.send_ime(
            id,
            browser_protocol::ImeEvent::Composition {
              state: browser_protocol::ImeCompositionState::End,
              text,
            },
          );
          self.ime_composing = false;
        } else {
          self.send_ime(id, browser_protocol::ImeEvent::Commit(text));
        }
      }
      // The session ended: an open composition is abandoned — not committed
      // (the engine's `dismissed` says exactly that); a closed session
      // outside one has nothing to drop.
      Ime::Closed => {
        if self.ime_composing {
          self.send_ime(id, browser_protocol::ImeEvent::Dismissed);
          self.ime_composing = false;
        }
      }
    }
  }

  /// Send an input event to a view that still exists (the selection gate in
  /// [`App::update`] already checked focus; `send_input` re-checks the view).
  fn send_ime(&mut self, id: ViewId, event: browser_protocol::ImeEvent) {
    self.shell.send_input(id, browser_protocol::InputEvent::Ime(event));
  }

  /// Forget stored prompt entries for dialogs no longer held (answered,
  /// dismissed, or closed with their tab): the map only carries what the
  /// current prompts can show. Pruning is also what keeps a spent entry
  /// from answering a later dialog — a view's dialog ids start fresh when
  /// its tab is reopened, so an unpruned entry could meet the same id again
  /// on a different dialog.
  fn prune_dialog_inputs(&mut self) {
    self.dialog_inputs.retain(|(view, dialog_id), _| {
      self
        .shell
        .pending_dialogs(*view)
        .iter()
        .any(|dialog| dialog.dialog_id == *dialog_id)
    });
  }

  /// Rebuild the viewport image handle when the selected tab's frame has
  /// changed. The handle shares the frame's refcounted pixel buffer (no
  /// copy), but `Handle::from_rgba` registers a new id with iced's texture
  /// cache each time; reusing the cached handle across idle ticks avoids
  /// that churn. Runs after every message so the cache always agrees with
  /// (selection, frame generation).
  fn refresh_viewport(&mut self) {
    let id = match self.selected {
      Some(id) => id,
      None => {
        self.viewport_frame = None;
        return;
      }
    };
    let version = self.shell.frame_version(id);
    let stale = match &self.viewport_frame {
      Some((cached_id, cached_version, _)) => *cached_id != id || *cached_version != version,
      None => true,
    };
    if !stale {
      return;
    }
    self.viewport_frame = self.shell.frame(id).map(|frame| {
      let handle = Handle::from_rgba(frame.width, frame.height, frame.pixels.clone());
      (id, version, handle)
    });
  }

  /// Rebuild tab-strip icon handles when a tab's favicon has changed — the
  /// per-tab counterpart of [`App::refresh_viewport`], with the same cache
  /// discipline: an entry is `(view id, favicon generation, handle)` and is
  /// rebuilt only when the generation moves. A clear removes the entry (the
  /// tab shows no icon); closed tabs are pruned so their handles do not
  /// linger. Runs after every message alongside `refresh_viewport`.
  fn refresh_tab_icons(&mut self) {
    for (id, _) in self.shell.tab_urls() {
      let version = self.shell.favicon_version(id);
      if let Some((cached_version, _)) = self.tab_icons.get(&id)
        && *cached_version == version
      {
        continue;
      }
      match self.shell.favicon(id) {
        Some(frame) => {
          let handle = Handle::from_rgba(frame.width, frame.height, frame.pixels.clone());
          self.tab_icons.insert(id, (version, handle));
        }
        None => {
          self.tab_icons.remove(&id);
        }
      }
    }
    // Prune tabs closed since the last pass: the loop above visits live ids
    // only, and a stale entry would otherwise hang around forever.
    self.tab_icons.retain(|id, _| self.shell.tab(*id).is_some());
  }

  /// Drain engine events on a timer. The stub engine answers immediately,
  /// so a periodic poll is enough; the real engine pushes `FrameReady`
  /// events and this poll carries them into the broker's frame cache.
  fn subscription(&self) -> Subscription<Message> {
    // Engine polling plus the app-level input listener (keyboard and IME).
    // The listener only sees events no widget captured, so focus routing —
    // address bar versus page — falls out of iced's capture semantics
    // instead of hand-kept focus state. Window resizes are subscribed
    // separately so every open view can be told the new bounds.
    Subscription::batch([
      iced::time::every(EVENT_POLL).map(|_| Message::EngineEvents),
      iced::event::listen_with(runtime_event_to_message),
      iced::window::resize_events().map(|(_id, size)| Message::WindowResized(size)),
    ])
  }

  /// Root layout: tab strip on top, then the toolbar (navigation + menu),
  /// then the body (browser or settings). The strip and toolbar are always
  /// visible so the window chrome stays consistent across views.
  fn view(&self) -> Element<'_, Message> {
    let strip = self.tab_strip();
    let toolbar = self.toolbar();
    let body = if self.show_settings {
      self.settings_view()
    } else {
      self.browser_view()
    };
    // The status line sits under the body: it appears only when the
    // selected tab's page set status text, so most renders add nothing.
    let mut root = column![strip, toolbar, body];
    if let Some(status) = self.status_bar() {
      root = root.push(status);
    }
    root
      .spacing(spacing::NONE)
      .width(Length::Fill)
      .height(Length::Fill)
      .into()
  }

  /// The status line for the selected tab: the page's status text (link
  /// hover, `window.status`) as a slim bar. `None` when no tab is selected
  /// or the page set no status text, so the caller adds nothing. The text
  /// is content-supplied: it renders here, where the user reads it, and
  /// never rides a log line.
  fn status_bar(&self) -> Option<Element<'_, Message>> {
    let id = self.selected?;
    let status = self.shell.tab(id)?.status_text.as_str();
    if status.is_empty() {
      return None;
    }
    Some(
      container(text(status).size(typography::SMALL))
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .style(crate::theme::panel)
        .width(Length::Fill)
        .into(),
    )
  }

  /// The tab strip: one tab per open view, then a "+" to add. Selected tab
  /// is highlighted. Each tab has a close button, mirroring modern browsers.
  fn tab_strip(&self) -> Row<'static, Message> {
    let mut strip = row![]
      .spacing(spacing::XS)
      .padding(iced::Padding::new(spacing::SM).horizontal(spacing::MD));
    for (id, url) in self.shell.tab_urls() {
      strip = strip.push(self.tab_button(id, url));
    }
    strip.push(
      button(text(glyphs::NEW_TAB).size(typography::TITLE))
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .on_press(Message::NewTab),
    )
  }

  /// One tab in the strip: a clickable label plus a close button. The close
  /// button is a separate small button so it does not trigger selection.
  ///
  /// Takes the URL by value so the returned row owns its text (iced's
  /// `text(String)` produces an owned fragment), avoiding a borrow that
  /// would outlive the loop iteration.
  fn tab_button(&self, id: ViewId, url: String) -> Row<'static, Message> {
    let selected = self.selected == Some(id);
    // The favicon leads the label when this tab has one (see
    // [`App::refresh_tab_icons`]); without it the label stands alone. Both
    // branches share one content type, so only styling differs.
    let label_content: Element<'static, Message> = match self.tab_icons.get(&id) {
      Some((_, handle)) => row![
        iced::widget::image(handle.clone())
          .width(Length::Fixed(TAB_ICON_SIZE))
          .height(Length::Fixed(TAB_ICON_SIZE))
          .content_fit(ContentFit::Contain),
        tab_label(url)
      ]
      .spacing(spacing::XS)
      .into(),
      None => tab_label(url).into(),
    };
    let tab = if selected {
      button(label_content)
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .style(button::primary)
        .on_press(Message::SelectTab(id))
    } else {
      button(label_content)
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .on_press(Message::SelectTab(id))
    };
    row![
      tab,
      button(text(glyphs::CLOSE_TAB).size(typography::BODY)).on_press(Message::CloseTab(id))
    ]
    .spacing(spacing::XS)
  }

  /// The toolbar: navigation controls, address bar, and the app menu, all
  /// in one row (the modern browser convention). The address bar fills the
  /// remaining width; the menu sits at the right edge. Back/forward are
  /// enabled only while the engine reports a step in that direction — a new
  /// tab starts with no steps.
  fn toolbar(&self) -> Row<'_, Message> {
    let (can_go_back, can_go_forward) = self
      .selected
      .and_then(|id| self.shell.tab(id))
      .map_or((false, false), |tab| (tab.can_go_back, tab.can_go_forward));
    row![
      button(text(glyphs::BACK)).on_press_maybe(can_go_back.then_some(Message::GoBack)),
      button(text(glyphs::FORWARD)).on_press_maybe(can_go_forward.then_some(Message::GoForward)),
      button(text(glyphs::RELOAD)).on_press(Message::Reload),
      text_input(ADDRESS_PLACEHOLDER, &self.address)
        .on_input(Message::AddressChanged)
        .on_submit(Message::Navigate)
        .width(Length::Fill),
      button(text("Go")).on_press(Message::Navigate),
      button(text(glyphs::MENU)).on_press(Message::ShowSettings(true)),
    ]
    .spacing(spacing::SM)
    .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
    .width(Length::Fill)
    .align_y(Alignment::Center)
  }

  fn browser_view(&self) -> Element<'_, Message> {
    let mut body = column![].spacing(spacing::SM);
    // The dialog prompt leads: a held dialog blocks the page's script, so
    // it is the most urgent thing the user can act on.
    if let Some(prompt) = self.dialog_prompt() {
      body = body.push(prompt);
    }
    if let Some(prompt) = self.permission_prompt() {
      body = body.push(prompt);
    }
    // The context menu is no longer part of this stack: it renders as an
    // overlay anchored at the pointer (see `App::menu_overlay`), not between
    // the toolbar and the page.
    // The notification toast rides above the viewport: unlike a dialog it
    // blocks nothing, but it is the page's message to the user and stays
    // until dismissed.
    if let Some(toast) = self.notification_toast() {
      body = body.push(toast);
    }
    body
      .push(self.viewport())
      .spacing(spacing::SM)
      .padding(
        iced::Padding::new(spacing::NONE)
          .horizontal(spacing::MD)
          .bottom(spacing::MD),
      )
      .width(Length::Fill)
      .height(Length::Fill)
      .into()
  }

  /// The permission prompt for the selected tab: one row per pending
  /// request with Allow/Deny buttons. `None` when nothing is pending, so
  /// the caller adds nothing to the layout. Content can only *request*
  /// (ADR-0006); the user decides here.
  fn permission_prompt(&self) -> Option<Element<'_, Message>> {
    let id = self.selected?;
    let pending = self.shell.pending_permissions(id);
    if pending.is_empty() {
      return None;
    }
    let mut lines = column![].spacing(spacing::SM);
    for permission in pending {
      lines = lines.push(
        row![
          text(format!("This tab wants to use {}", permission_label(permission))),
          container("").width(Length::Fill),
          button(text("Allow")).on_press(Message::DecidePermission {
            permission,
            allow: true,
          }),
          button(text("Deny")).on_press(Message::DecidePermission {
            permission,
            allow: false,
          }),
        ]
        .spacing(spacing::SM),
      );
    }
    Some(
      container(lines)
        .padding(iced::Padding::new(spacing::SM).horizontal(spacing::MD))
        .style(crate::theme::panel)
        .width(Length::Fill)
        .into(),
    )
  }

  /// The JavaScript dialog prompt for the selected tab: one row per held
  /// dialog with its message and the buttons its kind allows — an alert has
  /// only Ok (a Cancel could not express an answer), a confirm pairs
  /// Ok/Cancel, and a prompt adds a text entry pre-filled from the page.
  /// `None` when nothing is held, so the caller adds nothing to the layout.
  /// The message is content-supplied text: it renders here, where the user
  /// decides it, and never rides a log line.
  fn dialog_prompt(&self) -> Option<Element<'_, Message>> {
    let id = self.selected?;
    let pending = self.shell.pending_dialogs(id);
    if pending.is_empty() {
      return None;
    }
    let mut lines = column![].spacing(spacing::SM);
    for dialog in pending {
      let browser_core::PendingDialog {
        dialog_id,
        kind,
        message,
        default_value,
      } = dialog;
      let mut row = row![text(message), container("").width(Length::Fill)];
      if kind == DialogKind::Prompt {
        // Pre-filled from the page: the field shows what an unedited Ok
        // submits (see `Message::DecideDialog`); Enter submits too, the way
        // a browser's prompt does.
        let value = self
          .dialog_inputs
          .get(&(id, dialog_id))
          .cloned()
          .unwrap_or_else(|| default_value.clone());
        row = row.push(
          text_input("", &value)
            .on_input(move |value| Message::DialogTextChanged {
              view: id,
              dialog_id,
              value,
            })
            .on_submit(Message::DecideDialog {
              dialog_id,
              accepted: true,
            }),
        );
      }
      // An alert has no Cancel: offering one would only earn a refusal.
      if kind != DialogKind::Alert {
        row = row.push(button(text("Cancel")).on_press(Message::DecideDialog {
          dialog_id,
          accepted: false,
        }));
      }
      row = row.push(button(text("Ok")).on_press(Message::DecideDialog {
        dialog_id,
        accepted: true,
      }));
      lines = lines.push(row.spacing(spacing::SM));
    }
    Some(
      container(lines)
        .padding(iced::Padding::new(spacing::SM).horizontal(spacing::MD))
        .style(crate::theme::panel)
        .width(Length::Fill)
        .into(),
    )
  }

  /// The context menu of the selected tab as a window overlay anchored at
  /// the last pointer position: one row per entry the engine reported, plus
  /// a close affordance that dismisses with no selection. `None` when the
  /// tab holds no menu.
  ///
  /// The engine reports no position of its own (Servo's `ContextMenu`
  /// control carries items and element info, never coordinates), so the
  /// anchor is the pointer the shell last saw inside the viewport widget —
  /// a right-click opens the menu under the cursor, the way Chrome and
  /// Firefox do. Before the pointer has been seen the panel falls back to
  /// the window centre.
  ///
  /// Labels are engine-authored text (page titles and URLs among them):
  /// they render here, where the user reads them, and never ride a log
  /// line. An entry the engine marked disabled renders as plain text with
  /// no button — offering one would only earn a refusal.
  fn menu_overlay(&self) -> Option<overlay::Element<'_, Message, iced::Theme, iced::Renderer>> {
    let id = self.selected?;
    let menu = self.shell.pending_menu(id)?;
    // No pointer seen yet (the user navigated before ever moving the mouse
    // over the page): anchor at the window centre — a sane fallback, not a
    // panic, and the menu still dismisses like any other.
    let anchor = self
      .pointer
      .unwrap_or(Point::new(window::SIZE.width / 2.0, window::SIZE.height / 2.0));
    let panel: Element<'static, Message> = self.menu_panel(id, &menu)?;
    Some(overlay::Element::new(Box::new(MenuOverlay::new(panel, anchor))))
  }

  /// The context-menu panel content: one row per entry the engine
  /// reported, plus a close affordance. Rendered by [`App::menu_overlay`]
  /// at the pointer; see that method for the placement rationale. `'static`
  /// because the boxed overlay outlives this call — the labels are owned
  /// strings, so nothing borrowed has to ride along.
  fn menu_panel(&self, id: ViewId, menu: &browser_core::PendingMenu) -> Option<Element<'static, Message>> {
    let mut lines = column![].spacing(spacing::XS);
    for item in &menu.items {
      match item {
        browser_protocol::ContextMenuItem::Separator => {
          // A thin horizontal rule divides the entries, matching how a
          // native menu draws its separator.
          lines = lines.push(iced::widget::rule::horizontal(1.0));
        }
        browser_protocol::ContextMenuItem::Item { label, action, enabled } => {
          let entry: Element<'_, Message> = if *enabled {
            button(text(label.clone()))
              .on_press(Message::ContextMenuAction {
                view: id,
                menu_id: menu.menu_id,
                action: *action,
              })
              .into()
          } else {
            text(label.clone()).into()
          };
          lines = lines.push(entry);
        }
      }
    }
    Some(
      container(
        row![
          lines,
          button(text("Close")).on_press(Message::DismissContextMenu {
            view: id,
            menu_id: menu.menu_id,
          }),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center),
      )
      .padding(iced::Padding::new(spacing::SM).horizontal(spacing::MD))
      .style(crate::theme::panel)
      .max_width(MENU_MAX_WIDTH)
      .into(),
    )
  }

  /// The notification toast for the selected tab: the latest undismissed
  /// notice the engine reported — title, body, and a close button. `None`
  /// when the tab holds none (or no tab is selected), so the caller adds
  /// nothing to the layout.
  ///
  /// Read straight from the shell's cache on every render: unlike the
  /// viewport frame there is no texture handle to register, so the
  /// generation cache that guards pixel handles has nothing to guard here,
  /// and a direct read is always in sync with the pump. The toast is
  /// display-only — it stays until dismissed (no expiry timer), and only for
  /// the selected tab: a notice on a background tab surfaces when the user
  /// switches to it. Title and body are content-supplied text: they render
  /// here, where the user reads them, and never ride a log line.
  fn notification_toast(&self) -> Option<Element<'_, Message>> {
    let id = self.selected?;
    let (notification_id, title, body) = self.shell.notification(id)?;
    Some(
      container(
        row![
          column![text(title), text(body)].spacing(spacing::XS),
          container("").width(Length::Fill),
          button(text("Close")).on_press(Message::DismissNotification {
            view: id,
            notification_id: *notification_id,
          }),
        ]
        .spacing(spacing::SM)
        .align_y(Alignment::Center),
      )
      .padding(iced::Padding::new(spacing::SM).horizontal(spacing::MD))
      .style(crate::theme::panel)
      .width(Length::Fill)
      .into(),
    )
  }

  /// The page area: the selected tab's rendered frame when the engine has
  /// produced one, a loading placeholder while it has not, or the empty
  /// state when no tab is selected.
  ///
  /// The frame is raw RGBA from the process-wide frame store, wrapped in an
  /// iced `Handle::from_rgba` (via `image-without-codecs`): the renderer
  /// consumes it directly, no decoder in the path. The handle is cached per
  /// frame generation (see [`App::refresh_viewport`]) so an idle tick draws
  /// the same handle instead of registering a new texture id each tick.
  /// `ContentFit::Contain` (iced's default) letterboxes the frame into the
  /// viewport, keeping its aspect ratio — the same behaviour a browser
  /// window has when the page is smaller than the viewport. While a frame
  /// is displayed the image is wrapped in a [`Viewport`] widget, which
  /// undoes that letterboxing so pointer events reach the page at the
  /// right coordinates.
  fn viewport(&self) -> Element<'_, Message> {
    let body: Element<'_, Message> = match self.selected {
      Some(id) => match &self.viewport_frame {
        // The id guard is belt-and-braces: after `refresh_viewport` the
        // cached entry always belongs to the selected tab, and drawing a
        // stale handle under another tab's viewport would be worse than the
        // placeholder.
        Some((cached_id, _, handle)) if *cached_id == id => {
          let image: Element<'_, Message> = iced::widget::image(handle.clone())
            .content_fit(ContentFit::Contain)
            .filter_method(FilterMethod::Nearest)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
          match self.shell.frame(id) {
            Some(frame) => {
              let ime_enabled = self.shell.ime_focused(id);
              Viewport::new(image, frame.width, frame.height, ime_enabled).into()
            }
            // The cached handle exists only if a frame did; the plain image
            // keeps this arm panic-free should the two ever disagree.
            None => image,
          }
        }
        _ => container(
          column![text(placeholder_url(&self.shell, id)), text("loading…"),]
            .spacing(spacing::MD)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center(Length::Fill)
        .style(crate::theme::panel)
        .into(),
      },
      None => container(text("No tab selected"))
        .width(Length::Fill)
        .height(Length::Fill)
        .center(Length::Fill)
        .style(crate::theme::panel)
        .into(),
    };
    body
  }

  fn settings_view(&self) -> Element<'_, Message> {
    let mut rows = column![].spacing(spacing::XS);
    for feature in self.shell.feature_rows() {
      rows = rows.push(self.feature_row(&feature));
    }
    column![
      row![
        text("Settings").size(typography::HEADING),
        container("").width(Length::Fill),
        button(text("Back")).on_press(Message::ShowSettings(false)),
      ]
      .spacing(spacing::SM),
      scrollable(rows).height(Length::Fill),
    ]
    .spacing(spacing::SM)
    .padding(
      iced::Padding::new(spacing::NONE)
        .horizontal(spacing::MD)
        .bottom(spacing::MD),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
  }

  fn feature_row(&self, feature: &FeatureRow) -> Row<'_, Message> {
    let key = feature.key.to_string();
    row![
      text(feature.label).width(Length::Fill),
      text(feature_state_label(feature)),
      button(if feature.enabled { "Disable" } else { "Enable" }).on_press(Message::ToggleFeature {
        key,
        enabled: !feature.enabled,
      }),
    ]
    .spacing(spacing::SM)
  }
}

/// The state column of a settings row: on/off for enforced features,
/// "planned" for ones with no enforcement path yet, plus the caveat that a
/// running session cannot honour a change to a launch-time key (see
/// [`browser_config::takes_effect_at_launch`]).
fn feature_state_label(feature: &FeatureRow) -> String {
  // A feature with no enforcement path yet cannot be meaningfully toggled:
  // flipping it stores a value nothing reads. Label it "planned" and keep
  // the button, so the declared default is still what a future build
  // honours — but never render it as a live on/off switch.
  let state = match (feature.enabled, feature.status) {
    (true, FeatureStatus::Enforced) => "on",
    (false, FeatureStatus::Enforced) => "off",
    (_, FeatureStatus::Planned) => "planned",
  };
  if browser_config::takes_effect_at_launch(feature.key) {
    format!("{state} (takes effect on next launch)")
  } else {
    state.to_string()
  }
}

/// Human-readable name for a permission, used by the prompt.
fn permission_label(permission: Permission) -> &'static str {
  match permission {
    Permission::Geolocation => "location",
    Permission::Camera => "camera",
    Permission::Microphone => "microphone",
    Permission::Notifications => "notifications",
  }
}

/// The URL line shown above the loading placeholder: the tab's current URL
/// when the broker knows it, a generic label otherwise.
fn placeholder_url(shell: &Shell, id: ViewId) -> String {
  match shell.tab(id) {
    Some(tab) => tab.url.clone(),
    None => format!("view {id}"),
  }
}

/// A tab-strip label for `url`: body-sized text that never wraps. The strip
/// is a horizontal row of fixed-height tabs, so a long URL must stay on one
/// line (overflowing into the neighbouring tabs' space at worst) rather than
/// wrap into a second line and grow the strip.
fn tab_label(url: String) -> iced::widget::Text<'static> {
  text(url).size(typography::BODY).wrapping(Wrapping::None)
}

/// The page viewport: the selected tab's rendered frame, plus the pointer
/// mapping that turns iced mouse events into protocol [`InputEvent`]s.
///
/// The frame is drawn with `ContentFit::Contain` (letterboxed), so a point
/// of the widget is *not* a point of the page: the widget undoes the fit
/// (scale plus centering offsets) before publishing, and drops events that
/// land in the letterbox bars. Presses are tracked in widget state
/// ([`PressedButtons`]) so a release that lands outside the viewport — or
/// over another widget — still reaches the page instead of leaving a button
/// stuck down; a window focus loss finishes any press whose release the OS
/// swallowed. The pointer's window position is tracked in the same state and
/// published on every move that changed it, so the app can anchor a context
/// menu at the cursor (see [`Message::PointerPosition`]). Keyboard input
/// deliberately does not live here — it arrives through the app-level
/// subscription, which already respects widget focus capture.
struct Viewport<'a, Message> {
  content: Element<'a, Message>,
  /// The displayed frame's dimensions: what `Contain` scales into the
  /// widget's bounds.
  frame_width: u32,
  frame_height: u32,
  /// Whether the page has a focused editable element (engine-reported): the
  /// widget keeps the OS input method open for the view while this holds, so
  /// IME composition reaches the page instead of dying with the keyboard.
  ime_enabled: bool,
}

impl<'a, Message> Viewport<'a, Message> {
  fn new(content: Element<'a, Message>, frame_width: u32, frame_height: u32, ime_enabled: bool) -> Self {
    Self {
      content,
      frame_width,
      frame_height,
      ime_enabled,
    }
  }
}

/// The window's root widget: the app's layout plus the context menu overlay.
///
/// The runtime asks the *root* widget for an overlay once per frame and asks
/// nothing of the widgets inside it, so a menu that rides in the layout tree
/// would never be drawn — a container forwards its overlay request to its
/// children only. This widget is the root: it lays out, updates, and draws
/// exactly what `view()` produced, and contributes the held context menu as
/// the window's overlay.
struct Root<'a> {
  /// The app's layout: tab strip, toolbar, and body.
  body: Element<'a, Message>,
  /// The context menu to draw above it, when one is held.
  menu: Option<overlay::Element<'a, Message, iced::Theme, iced::Renderer>>,
}

impl<'a> Root<'a> {
  fn new(body: Element<'a, Message>, menu: Option<overlay::Element<'a, Message, iced::Theme, iced::Renderer>>) -> Self {
    Self { body, menu }
  }
}

impl Widget<Message, iced::Theme, iced::Renderer> for Root<'_> {
  // The root owns no state of its own and hands the whole tree to the
  // layout beneath it: that is a `Column`, which indexes `tree.children`
  // while laying out. Forwarding tag, state, children, and diff — exactly
  // what iced's `Container` does for its content — keeps the tree the body
  // expects and lets the runtime's cache reconcile the chrome between
  // rebuilds.
  fn tag(&self) -> tree::Tag {
    self.body.as_widget().tag()
  }

  fn state(&self) -> tree::State {
    self.body.as_widget().state()
  }

  fn children(&self) -> Vec<Tree> {
    self.body.as_widget().children()
  }

  fn diff(&self, tree: &mut Tree) {
    self.body.as_widget().diff(tree);
  }

  fn size(&self) -> Size<Length> {
    self.body.as_widget().size()
  }

  fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> Node {
    self.body.as_widget_mut().layout(tree, renderer, limits)
  }

  fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &iced::Renderer, operation: &mut dyn Operation) {
    self.body.as_widget_mut().operate(tree, layout, renderer, operation);
  }

  fn update(
    &mut self,
    tree: &mut Tree,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &iced::Renderer,
    clipboard: &mut dyn Clipboard,
    shell: &mut IcedShell<'_, Message>,
    viewport: &Rectangle,
  ) {
    self
      .body
      .as_widget_mut()
      .update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
  }

  fn mouse_interaction(
    &self,
    tree: &Tree,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
    renderer: &iced::Renderer,
  ) -> mouse::Interaction {
    self
      .body
      .as_widget()
      .mouse_interaction(tree, layout, cursor, viewport, renderer)
  }

  fn draw(
    &self,
    tree: &Tree,
    renderer: &mut iced::Renderer,
    theme: &iced::Theme,
    style: &renderer::Style,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
  ) {
    self
      .body
      .as_widget()
      .draw(tree, renderer, theme, style, layout, cursor, viewport);
  }

  fn overlay<'b>(
    &'b mut self,
    _tree: &'b mut Tree,
    _layout: Layout<'b>,
    _renderer: &iced::Renderer,
    _viewport: &Rectangle,
    _translation: Vector,
  ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
    self.menu.take()
  }
}

// iced has no blanket `From<impl Widget>`: every widget implements the
// conversion by hand, so this root does too.
impl<'a> From<Root<'a>> for Element<'a, Message, iced::Theme, iced::Renderer> {
  fn from(root: Root<'a>) -> Self {
    Element::new(root)
  }
}

/// The context menu as a window overlay: draws the panel at the anchor —
/// the last pointer position the viewport published — clamped inside the
/// window so it can never hang off an edge.
///
/// The runtime lays the overlay out against the *whole window* (the bounds
/// handed to [`iced::advanced::Overlay::layout`] are the window's), so the
/// anchor is expressed in window coordinates — the same space the viewport
/// publishes. The vertical choice and the edge clamping live in
/// [`menu_position`], a pure function so its branches are testable without a
/// renderer.
///
/// The panel is laid out and updated through a fresh tree on every pass.
/// Holding one across frames instead would mean reconciling it against a
/// panel that may be a different menu entirely — an entry set can change
/// while the menu is open — so state is rebuilt rather than carried, and the
/// only cost is a button's pressed flag resetting if `view()` re-runs
/// between a press and its release.
struct MenuOverlay {
  /// The panel content: entries plus the close affordance (see
  /// [`App::menu_panel`]).
  panel: Element<'static, Message>,
  /// Where the menu opens, in window coordinates.
  anchor: Point,
}

/// Where an anchored menu lands: the top-left corner of its panel.
///
/// Pure placement rule, shared by [`MenuOverlay`] and its tests: open below
/// the anchor when the panel fits there and that side has at least as much
/// room as the other, otherwise flip upward so the panel's bottom edge meets
/// the anchor, then clamp both axes into the window so a panel taller or
/// wider than any single space still stays fully visible.
fn menu_position(anchor: Point, size: Size, bounds: Size) -> Point {
  let space_below = bounds.height - anchor.y;
  let space_above = anchor.y;
  // Prefer below only when the panel actually fits there *and* that side has
  // at least as much room as the other; "fits below" alone would leave a
  // menu pinned to the bottom edge opening downward into nothing while a
  // taller space sits above it.
  let fits_below = space_below >= size.height;
  let opens_below = if fits_below {
    space_below >= space_above
  } else {
    // Nothing below holds the whole panel: take whichever side is roomier,
    // which is what keeps an anchored menu visible when either is short.
    space_above > space_below
  };
  let mut position = if opens_below {
    Point::new(anchor.x, anchor.y)
  } else {
    Point::new(anchor.x, (anchor.y - size.height).max(0.0))
  };
  // Clamp both axes into the window. The vertical clamp bites only when the
  // panel is taller than the whole window — neither side can hold it, so it
  // starts at the top rather than hanging off the bottom. The horizontal one
  // bites when the anchor sits within a panel-width of the right edge.
  position.x = position.x.min((bounds.width - size.width).max(0.0));
  position.y = position.y.min((bounds.height - size.height).max(0.0));
  position
}

impl MenuOverlay {
  fn new(panel: Element<'static, Message>, anchor: Point) -> Self {
    Self { panel, anchor }
  }
}

impl Overlay<Message, iced::Theme, iced::Renderer> for MenuOverlay {
  fn layout(&mut self, renderer: &iced::Renderer, bounds: Size) -> Node {
    // The panel wants its natural size, capped so an anchored menu can never
    // run off the window: at most the space to the right edge, at most the
    // design token width.
    let limits = layout::Limits::new(
      Size::ZERO,
      Size::new((bounds.width - self.anchor.x).max(0.0), bounds.height),
    )
    .max_width(MENU_MAX_WIDTH);

    let mut tree = Tree::empty();
    let node = self.panel.as_widget_mut().layout(&mut tree, renderer, &limits);
    node.clone().move_to(menu_position(self.anchor, node.size(), bounds))
  }

  fn draw(
    &self,
    renderer: &mut iced::Renderer,
    theme: &iced::Theme,
    style: &renderer::Style,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
  ) {
    // The runtime hands the overlay a layout whose position is the node's;
    // drawing the panel there lands it at the anchored position. Drawing
    // reads state only, so a fresh tree serves (see `layout`).
    let tree = Tree::empty();
    self
      .panel
      .as_widget()
      .draw(&tree, renderer, theme, style, layout, cursor, &layout.bounds());
  }

  fn update(
    &mut self,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &iced::Renderer,
    clipboard: &mut dyn Clipboard,
    shell: &mut IcedShell<'_, Message>,
  ) {
    // Buttons inside the panel answer with `Message::ContextMenuAction` /
    // `DismissContextMenu`; they publish through the shell like any widget.
    let mut tree = Tree::empty();
    self.panel.as_widget_mut().update(
      &mut tree,
      event,
      layout,
      cursor,
      renderer,
      clipboard,
      shell,
      &layout.bounds(),
    );

    // A click over the panel belongs to the menu even when it lands on the
    // padding or a disabled entry: a button claims an event only while the
    // cursor is over *it*, so an unclaimed press would otherwise reach the
    // viewport and arrive at the page as a pointer press — a phantom click
    // on whatever sits under the menu.
    if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) && cursor.is_over(layout.bounds()) {
      shell.capture_event();
    }
  }

  fn mouse_interaction(
    &self,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &iced::Renderer,
  ) -> mouse::Interaction {
    let tree = Tree::empty();
    self
      .panel
      .as_widget()
      .mouse_interaction(&tree, layout, cursor, &layout.bounds(), renderer)
  }
}

/// Which buttons the page is currently holding: bit *n* set means protocol
/// button code *n* was pressed on the page and not yet released. The
/// viewport tracks this itself because iced delivers every event to every
/// widget, but a release can arrive after the cursor left the viewport (or
/// over another widget) — without tracking, the page would keep the button
/// stuck down.
#[derive(Default)]
struct ViewportState {
  /// The button presses the page is holding (see [`PressedButtons`]).
  pressed: PressedButtons,
  /// The last pointer position published to the app, in window coordinates.
  /// `None` until the pointer has been seen inside the widget.
  pointer: Option<Point>,
}

#[derive(Default)]
struct PressedButtons(u8);

impl PressedButtons {
  /// Record that the page received a press for `code`.
  fn arm(&mut self, code: u8) {
    self.0 |= 1_u8 << code;
  }

  /// Whether a press for `code` is awaiting its release.
  fn is_armed(&self, code: u8) -> bool {
    self.0 & (1_u8 << code) != 0
  }

  /// Clear the press for `code`; `false` when it was never armed, so a
  /// release from a gesture that began elsewhere (a toolbar control) is
  /// ignored instead of published.
  fn disarm(&mut self, code: u8) -> bool {
    let bit = 1_u8 << code;
    if self.0 & bit == 0 {
      false
    } else {
      self.0 &= !bit;
      true
    }
  }

  /// Clear every armed press at once; the returned codes were armed, so
  /// the caller can finish them (a focus loss can swallow their
  /// releases).
  fn disarm_all(&mut self) -> Vec<u8> {
    let mask = std::mem::take(&mut self.0);
    (0..u8::BITS as u8).filter(|code| mask & (1_u8 << *code) != 0).collect()
  }
}

// Concrete `Theme`/`Renderer`: `Element` pins them (the `iced::Element`
// alias defaults to `iced::Theme` and this build's tiny-skia renderer), so
// the viewport widget cannot be generic over them.
impl Widget<Message, iced::Theme, iced::Renderer> for Viewport<'_, Message> {
  fn tag(&self) -> tree::Tag {
    tree::Tag::of::<ViewportState>()
  }

  fn state(&self) -> tree::State {
    tree::State::new(ViewportState::default())
  }

  fn children(&self) -> Vec<Tree> {
    vec![Tree::new(&self.content)]
  }

  fn diff(&self, tree: &mut Tree) {
    tree.diff_children(std::slice::from_ref(&self.content));
  }

  fn size(&self) -> Size<Length> {
    self.content.as_widget().size()
  }

  fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
    self
      .content
      .as_widget_mut()
      .layout(&mut tree.children[0], renderer, limits)
  }

  fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &iced::Renderer, operation: &mut dyn Operation) {
    self
      .content
      .as_widget_mut()
      .operate(&mut tree.children[0], layout, renderer, operation);
  }

  fn update(
    &mut self,
    tree: &mut Tree,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &iced::Renderer,
    clipboard: &mut dyn Clipboard,
    shell: &mut IcedShell<'_, Message>,
    viewport: &Rectangle,
  ) {
    self.content.as_widget_mut().update(
      &mut tree.children[0],
      event,
      layout,
      cursor,
      renderer,
      clipboard,
      shell,
      viewport,
    );

    // Content first (the image claims nothing today, but child-first
    // semantics stay correct if it ever does). Iced delivers every event to
    // every widget regardless of where the cursor is; the guards below
    // decide what belongs to the page.

    // Losing focus can swallow a button release — the OS delivers it to
    // another window, or not at all: finish every held press so the page
    // never keeps a button stuck down across the focus change.
    if let Event::Window(iced::window::Event::Unfocused) = event {
      let viewport_state = tree.state.downcast_mut::<ViewportState>();
      for code in viewport_state.pressed.disarm_all() {
        if let Some((x, y)) = release_coordinates(
          layout.bounds(),
          self.frame_width,
          self.frame_height,
          mouse::Cursor::Unavailable,
        ) {
          shell.publish(Message::Input(InputEvent::Pointer {
            x,
            y,
            button: code,
            pressed: false,
          }));
        }
      }
      return;
    }

    // Keep the window's input method in step with the page: while the engine
    // reports a focused editable element, ask the runtime to keep the OS IME
    // open for this widget. The request is honored only during
    // `RedrawRequested` — the same cadence iced's own text fields use — and
    // the candidate window positions at the widget's bounds; the page draws
    // its own preedit inside the focused field, so no overlay is carried.
    if let Event::Window(iced::window::Event::RedrawRequested(_)) = event
      && self.ime_enabled
    {
      shell.request_input_method(&iced::advanced::input_method::InputMethod::<String>::Enabled {
        cursor: layout.bounds(),
        purpose: iced::advanced::input_method::Purpose::Normal,
        preedit: None,
      });
    }

    let Event::Mouse(mouse_event) = event else {
      return;
    };
    let viewport_state = tree.state.downcast_mut::<ViewportState>();

    // An armed release must pass the capture guard even when another widget
    // claimed the event: a button the page pressed has to be released there
    // too, wherever the cursor ended up.
    let armed_release = match mouse_event {
      mouse::Event::ButtonReleased(button) => {
        button_code(*button).is_some_and(|code| viewport_state.pressed.is_armed(code))
      }
      _ => false,
    };
    if shell.is_event_captured() && !armed_release {
      return;
    }

    match mouse_event {
      mouse::Event::CursorMoved { .. } => {
        // Publish the window-absolute position so the app can anchor a
        // context menu at the cursor. Only a changed position is published:
        // iced delivers move events even when the pointer has not actually
        // moved, and an unchanged position would otherwise fire every tick.
        if let Some(position) = cursor.position()
          && viewport_state.pointer != Some(position)
        {
          viewport_state.pointer = Some(position);
          shell.publish(Message::PointerPosition(position));
        }
        if let Some(position) = cursor.position_in(layout.bounds())
          && let Some((x, y)) = page_coordinates(layout.bounds(), self.frame_width, self.frame_height, position)
        {
          shell.publish(Message::Input(InputEvent::PointerMoved { x, y }));
        }
      }
      mouse::Event::ButtonPressed(button) => {
        // Only a press that lands on the page arms release tracking: one
        // that began over the toolbar or a letterbox bar never belonged to
        // the page in the first place.
        let Some(position) = cursor.position_in(layout.bounds()) else {
          return;
        };
        let Some(code) = button_code(*button) else {
          return;
        };
        let Some((x, y)) = page_coordinates(layout.bounds(), self.frame_width, self.frame_height, position) else {
          return;
        };
        viewport_state.pressed.arm(code);
        shell.publish(Message::Input(InputEvent::Pointer {
          x,
          y,
          button: code,
          pressed: true,
        }));
      }
      mouse::Event::ButtonReleased(button) => {
        let Some(code) = button_code(*button) else {
          return;
        };
        // Not armed: the gesture began somewhere else, so this is not a
        // release for the page to publish.
        if !viewport_state.pressed.disarm(code) {
          return;
        }
        // The cursor may have left the displayed frame — or the viewport
        // widget entirely — while the button was held; clamp it back so the
        // page always sees its release.
        if let Some((x, y)) = release_coordinates(layout.bounds(), self.frame_width, self.frame_height, cursor) {
          shell.publish(Message::Input(InputEvent::Pointer {
            x,
            y,
            button: code,
            pressed: false,
          }));
        }
      }
      mouse::Event::WheelScrolled { delta } => {
        let Some(position) = cursor.position_in(layout.bounds()) else {
          return;
        };
        if let Some((x, y)) = page_coordinates(layout.bounds(), self.frame_width, self.frame_height, position) {
          let (delta_x, delta_y, lines) = match delta {
            mouse::ScrollDelta::Lines { x, y } => (f64::from(*x), f64::from(*y), true),
            mouse::ScrollDelta::Pixels { x, y } => (f64::from(*x), f64::from(*y), false),
          };
          shell.publish(Message::Input(InputEvent::Scroll {
            x,
            y,
            delta_x,
            delta_y,
            lines,
          }));
        }
      }
      _ => {}
    }
  }

  fn mouse_interaction(
    &self,
    tree: &Tree,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
    renderer: &iced::Renderer,
  ) -> mouse::Interaction {
    self
      .content
      .as_widget()
      .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
  }

  fn draw(
    &self,
    tree: &Tree,
    renderer: &mut iced::Renderer,
    theme: &iced::Theme,
    renderer_style: &renderer::Style,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
  ) {
    self.content.as_widget().draw(
      &tree.children[0],
      renderer,
      theme,
      renderer_style,
      layout,
      cursor,
      viewport,
    );
  }

  fn overlay<'b>(
    &'b mut self,
    tree: &'b mut Tree,
    layout: Layout<'b>,
    renderer: &iced::Renderer,
    viewport: &Rectangle,
    translation: Vector,
  ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
    self
      .content
      .as_widget_mut()
      .overlay(&mut tree.children[0], layout, renderer, viewport, translation)
  }
}

// The where clause asserts the one bound `Element::new` needs; it is
// unconditionally true of the widget impl above, and asserting it here lets
// the generic body discharge it directly instead of re-running trait
// selection (which fails to match the impl inside this context).
// `Message: 'a` comes from `Element::new`'s `+ 'a` bound on its widget
// argument: the viewport widget may only outlive `'a` if its message does.
impl<'a, Message: 'a> From<Viewport<'a, Message>> for Element<'a, Message, iced::Theme, iced::Renderer>
where
  Viewport<'a, Message>: Widget<Message, iced::Theme, iced::Renderer>,
{
  fn from(viewport: Viewport<'a, Message>) -> Self {
    // Every type argument is explicit: partial arguments on the
    // `Element` alias leave `Theme` unresolved instead of defaulting it.
    Element::<'a, Message, iced::Theme, iced::Renderer>::new(viewport)
  }
}

/// Protocol button code for an iced mouse button: 0 left, 1 middle, 2 right
/// (the mapping [`InputEvent::Pointer`] documents). Other buttons — back,
/// forward — have no page meaning here and are dropped rather than
/// approximated.
fn button_code(button: mouse::Button) -> Option<u8> {
  match button {
    mouse::Button::Left => Some(0),
    mouse::Button::Middle => Some(1),
    mouse::Button::Right => Some(2),
    _ => None,
  }
}

/// The rectangle of the widget's bounds that the frame actually covers
/// after `Contain`, paired with the scale it was scaled by: the frame is
/// scaled by the smaller axis ratio and centered, in widget-local
/// coordinates (the space `Cursor::position_in` reports). `None` when the
/// geometry is degenerate.
fn displayed_rect(bounds: Rectangle, frame_width: u32, frame_height: u32) -> Option<(Rectangle, f32)> {
  let frame_width = frame_width as f32;
  let frame_height = frame_height as f32;
  if frame_width <= 0.0 || frame_height <= 0.0 {
    return None;
  }
  let scale = (bounds.width / frame_width).min(bounds.height / frame_height);
  if scale <= 0.0 {
    return None;
  }
  Some((
    Rectangle {
      x: (bounds.width - frame_width * scale) / 2.0,
      y: (bounds.height - frame_height * scale) / 2.0,
      width: frame_width * scale,
      height: frame_height * scale,
    },
    scale,
  ))
}

/// Map a point of the viewport widget's bounds to page coordinates by
/// undoing `ContentFit::Contain`. `None` when the point falls in the
/// letterbox bars (no page content there) or the geometry is degenerate.
fn page_coordinates(bounds: Rectangle, frame_width: u32, frame_height: u32, position: Point) -> Option<(f64, f64)> {
  let (displayed, scale) = displayed_rect(bounds, frame_width, frame_height)?;
  let x = (position.x - displayed.x) / scale;
  let y = (position.y - displayed.y) / scale;
  if !(0.0..=(frame_width as f32)).contains(&x) || !(0.0..=(frame_height as f32)).contains(&y) {
    return None;
  }
  Some((f64::from(x), f64::from(y)))
}

/// Map a pointer release back onto the page even when the cursor left the
/// displayed frame — or the viewport widget entirely — while the button was
/// held: the position is clamped into the displayed rectangle, so the
/// release always lands on the nearest edge of the page. An unavailable
/// cursor falls back to the widget's center. `None` only for degenerate
/// geometry.
fn release_coordinates(
  bounds: Rectangle,
  frame_width: u32,
  frame_height: u32,
  cursor: mouse::Cursor,
) -> Option<(f64, f64)> {
  let (displayed, scale) = displayed_rect(bounds, frame_width, frame_height)?;
  let position = cursor
    .position_from(Point {
      x: bounds.x,
      y: bounds.y,
    })
    .unwrap_or_else(|| Point {
      x: bounds.width / 2.0,
      y: bounds.height / 2.0,
    });
  let clamped = Point {
    x: position.x.clamp(displayed.x, displayed.x + displayed.width),
    y: position.y.clamp(displayed.y, displayed.y + displayed.height),
  };
  let x = ((clamped.x - displayed.x) / scale).clamp(0.0, frame_width as f32);
  let y = ((clamped.y - displayed.y) / scale).clamp(0.0, frame_height as f32);
  Some((f64::from(x), f64::from(y)))
}

/// Translate an uncaptured runtime event into a protocol input message.
///
/// Only [`Status::Ignored`] events reach us: anything a widget claimed (the
/// address bar's text field, a button) is left to that widget — that is the
/// whole focus-routing story, typing goes to the focused control and to the
/// page only when nothing else took the key. Before forwarding, an uncaptured
/// press is checked against the browser's shortcuts (see [`Shortcut`] and
/// [`shortcut_for`]): a match becomes [`Message::Shortcut`] and never reaches
/// the page. The matching release is suppressed by the same rule — see the
/// [`KeyReleased`] arm. Input-method events travel the same road: iced's text
/// fields capture their commits but leave preedit chatter uncaptured, so
/// whether it belongs to the page is decided in [`App::update`] (see
/// [`Message::InputMethod`]). Other non-keyboard events map to `None`;
/// pointer input is handled by the [`Viewport`] widget instead.
fn runtime_event_to_message(event: Event, status: Status, _window: iced::window::Id) -> Option<Message> {
  if status != Status::Ignored {
    return None;
  }
  match event {
    Event::Keyboard(iced::keyboard::Event::KeyPressed {
      key,
      text,
      modifiers,
      repeat,
      ..
    }) => {
      // A shortcut press is consumed here, not forwarded: the shell acts on
      // it, the page never hears it. Repeats of a consumed shortcut stay
      // consumed (the resolver re-matches the same identity every time).
      if let Some(shortcut) = shortcut_for(&key, modifiers) {
        return Some(Message::Shortcut(shortcut));
      }
      let key = key_to_protocol(&key, text.as_deref())?;
      Some(Message::Input(InputEvent::Key {
        key,
        pressed: true,
        modifiers: modifier_bits(modifiers),
        repeat,
      }))
    }
    Event::Keyboard(iced::keyboard::Event::KeyReleased {
      key,
      modified_key,
      modifiers,
      ..
    }) => {
      // Suppress the release of a consumed press: if this identity would
      // itself match a shortcut, its press was consumed too (the windowing
      // system reports releases for combos it suppressed the text of — on
      // Linux Ctrl combos still arrive with their raw character), so the
      // page must not hear a release without its press. The check mirrors
      // the press side's identity rules exactly, including the Shift rule:
      // a consumed Ctrl+Shift+T press (base key "t", Ctrl|Shift) leaves no
      // press for its bare-character release to pair with.
      if release_consumed(&key, modifiers) {
        return None;
      }
      // Mirror the press side: Ctrl combos produce no text (base key on
      // both sides); everything else pressed as its produced text, which
      // `modified_key` mirrors. Mismatched spellings would leave Servo
      // tracking a stuck key (press "A", release "a").
      let source = if modifiers.control() { &key } else { &modified_key };
      let key = key_to_protocol(source, None)?;
      Some(Message::Input(InputEvent::Key {
        key,
        pressed: false,
        modifiers: modifier_bits(modifiers),
        repeat: false,
      }))
    }
    Event::InputMethod(ime_event) => Some(Message::InputMethod(ime_event)),
    _ => None,
  }
}

/// Resolve an uncaptured key press against the browser's shortcut bindings.
///
/// Letters match on the character the key produced, lower-cased; Shift does
/// not block a match (Ctrl+Shift+T opens a tab like Ctrl+T — every binding
/// lives in Chrome or Firefox too). Tab and the arrows match their named
/// keys. The primary modifier is Control, except on macOS where Command
/// stands in for it (the windowing system reports Command as the logo key
/// there). Alt+arrows carry no primary modifier at all — that keeps them off
/// the page's own arrow handling while staying reachable.
fn shortcut_for(key: &Key, modifiers: Modifiers) -> Option<Shortcut> {
  let primary = if cfg!(target_os = "macos") {
    modifiers.logo()
  } else {
    modifiers.control()
  };
  match key {
    Key::Character(character) => {
      let c = character.chars().next()?;
      // Only ASCII letters and digits can bind; anything else (accents,
      // CJK, symbols) is the page's to type.
      if !c.is_ascii() || !(c.is_ascii_alphabetic() || c.is_ascii_digit()) {
        return None;
      }
      match c.to_ascii_lowercase() {
        't' if primary => Some(Shortcut::NewTab),
        'w' if primary => Some(Shortcut::CloseTab),
        'r' if primary => Some(Shortcut::Reload),
        '1'..='9' if primary => Some(Shortcut::SelectTabByIndex(c as u8 - b'0')),
        _ => None,
      }
    }
    Key::Named(Named::Tab) if primary && !modifiers.alt() => Some(if modifiers.shift() {
      Shortcut::PreviousTab
    } else {
      Shortcut::NextTab
    }),
    Key::Named(Named::ArrowLeft) if modifiers.alt() && !primary => Some(Shortcut::GoBack),
    Key::Named(Named::ArrowRight) if modifiers.alt() && !primary => Some(Shortcut::GoForward),
    _ => None,
  }
}

/// Whether a key *release* carries the identity of a consumed shortcut
/// press — the release-side mirror of [`shortcut_for`]. The listener is a
/// pure function with no app state, so pairing is decided by identity alone:
/// if this release's own key-and-modifier identity matches a binding, its
/// press carried the same identity and was consumed, so forwarding the
/// release would leave the page hearing a release without its press.
/// Everything else rides the wire: a plain letter typed with nothing held
/// (its press was forwarded too), an unbound letter under any modifiers
/// (also forwarded — Shift never blocks a character match, so Ctrl+Shift+A
/// stays balanced), and named keys that are not bound.
fn release_consumed(key: &Key, modifiers: Modifiers) -> bool {
  // One case this cannot pair is a modifier released before its letter: the
  // release then arrives bare, indistinguishable from typing the letter
  // plainly. That release rides the wire — a lone release for a key whose
  // press never reached the page is inert there, while swallowing bare
  // letters would eat real typing.
  shortcut_for(key, modifiers).is_some()
}

/// The protocol's key string for a key event: the text the key produced
/// when it is a real character (so a shifted character arrives as its real
/// character), otherwise the key itself. Produced text that is not a valid
/// key string — control characters like Enter's "\r" or Backspace's
/// "\u{8}", which the keyboard-types parser rejects — falls back to the key's
/// own spelling instead of riding the wire unparseable, where the engine
/// would drop it (and the page would never hear Enter or Backspace). `None`
/// for keys with neither a character nor a name (unidentified), which the
/// caller drops.
fn key_to_protocol(key: &Key, produced_text: Option<&str>) -> Option<String> {
  if let Some(text) = produced_text.filter(|text| is_key_string(text)) {
    return Some(text.to_string());
  }
  match key {
    Key::Named(named) => Some(named_key_string(*named)),
    Key::Character(character) if !character.is_empty() => Some(character.to_string()),
    Key::Character(_) | Key::Unidentified => None,
  }
}

/// Whether a string is a keyboard-types key string: all non-control
/// characters, and at most one ASCII character (so "a" qualifies, "AA" and
/// "\r" do not). Mirrors keyboard-types' own gate in `Key::from_str` — the
/// same rule that decides whether the adapter can parse what the shell
/// sends, so checking it here is what keeps press and release paired and
/// parseable on both ends.
fn is_key_string(text: &str) -> bool {
  !text.is_empty() && text.chars().all(|c| !c.is_control()) && text.chars().skip(1).all(|c| !c.is_ascii())
}

/// Named keys travel under their debug name, which is the keyboard-types
/// key name — except Space, whose DOM/keyboard-types spelling is a
/// literal `" "` rather than `Space`.
fn named_key_string(named: Named) -> String {
  if matches!(named, Named::Space) {
    " ".to_string()
  } else {
    format!("{named:?}")
  }
}

/// iced modifier state to the keyboard-types bit flags the protocol
/// carries (alt 0x1, control 0x8, meta/logo 0x40, shift 0x200). Mapped
/// explicitly: iced's own bit positions differ from keyboard-types'.
fn modifier_bits(modifiers: Modifiers) -> u32 {
  let mut bits = 0_u32;
  if modifiers.alt() {
    bits |= 0x001;
  }
  if modifiers.control() {
    bits |= 0x008;
  }
  if modifiers.shift() {
    bits |= 0x200;
  }
  if modifiers.logo() {
    bits |= 0x040;
  }
  bits
}

#[cfg(test)]
#[allow(clippy::expect_used)]
#[path = "tests/ui.rs"]
mod tests;
