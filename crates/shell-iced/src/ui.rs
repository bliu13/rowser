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
use browser_config::{BROWSER_NAME, FeatureConfig, FeatureRow, FeatureStatus, ThemePreference};
use browser_protocol::{InputEvent, Permission, ViewId};
use iced::advanced::layout;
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
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, ContentFit, Element, Event, Length, Point, Rectangle, Size, Subscription, Task, Vector};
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
  /// An input event for the selected tab's page, produced by the viewport
  /// widget (pointer, scroll) or the keyboard subscription.
  Input(InputEvent),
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
}

impl App {
  /// Build the app with the WebDriver server hosted on `webdriver_port`
  /// (ADR-0006). Constructed field by field on purpose: `Self::default()`
  /// would spawn a second engine worker for the default shell.
  fn with_webdriver(webdriver_port: Option<u16>) -> Self {
    Self {
      shell: Shell::with_config(FeatureConfig::with_defaults(), webdriver_port),
      address: String::new(),
      selected: None,
      show_settings: false,
      viewport_frame: None,
    }
  }

  fn select(&mut self, id: ViewId) {
    self.selected = Some(id);
    self.sync_address();
  }

  fn new_tab(&mut self, url: &str) {
    // Refused URLs never reach the engine; the tab set and selection are
    // untouched (fail-closed, same validation as `navigate`).
    if let Some(id) = self.shell.open_tab(url) {
      self.select(id);
    }
  }

  /// Close a tab and move selection to a surviving neighbour (or none).
  fn close_tab(&mut self, id: ViewId) {
    self.shell.close_tab(id);
    if self.selected == Some(id) {
      self.selected = self.shell.tab_urls().first().map(|(next, _)| *next);
      self.sync_address();
    }
  }

  /// Refresh the address field from the selected tab's current URL.
  fn sync_address(&mut self) {
    if let Some(url) = self.selected_url() {
      self.address = url.to_string();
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
pub fn run(webdriver_port: Option<u16>) -> iced::Result {
  iced::application(move || App::with_webdriver(webdriver_port), App::update, App::view)
    .title(BROWSER_NAME)
    .theme(|_: &App| crate::theme::iced_theme(ThemePreference::System))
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
        self.shell.pump_events();
        self.sync_address();
      }
      Message::AddressChanged(value) => self.address = value,
      Message::Navigate => {
        let url = self.address.trim().to_string();
        if !url.is_empty() {
          match self.selected {
            Some(id) if self.shell.navigate(id, &url) => {}
            _ => self.new_tab(&url),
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
      Message::SelectTab(id) => self.select(id),
      Message::CloseTab(id) => self.close_tab(id),
      Message::NewTab => self.new_tab(NEW_TAB_URL),
      Message::ToggleFeature { key, enabled } => {
        self.shell.set_feature(&key, enabled);
      }
      Message::ShowSettings(show) => self.show_settings = show,
      Message::DecidePermission { permission, allow } => {
        if let Some(id) = self.selected {
          self.shell.decide_permission(id, permission, allow);
        }
      }
      Message::Input(event) => {
        if let Some(id) = self.selected {
          self.shell.send_input(id, event);
        }
      }
    }
    self.refresh_viewport();
    Task::none()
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

  /// Drain engine events on a timer. The stub engine answers immediately,
  /// so a periodic poll is enough; the real engine pushes `FrameReady`
  /// events and this poll carries them into the broker's frame cache.
  fn subscription(&self) -> Subscription<Message> {
    // Engine polling plus the app-level keyboard listener. The listener
    // only sees events no widget captured, so focus routing — address bar
    // versus page — falls out of iced's capture semantics instead of
    // hand-kept focus state.
    Subscription::batch([
      iced::time::every(EVENT_POLL).map(|_| Message::EngineEvents),
      iced::event::listen_with(keyboard_event_to_message),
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
    column![strip, toolbar, body]
      .spacing(spacing::NONE)
      .width(Length::Fill)
      .height(Length::Fill)
      .into()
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
    let label = if selected {
      button(text(url).size(typography::BODY))
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .style(button::primary)
        .on_press(Message::SelectTab(id))
    } else {
      button(text(url).size(typography::BODY))
        .padding(iced::Padding::new(spacing::XS).horizontal(spacing::MD))
        .on_press(Message::SelectTab(id))
    };
    row![
      label,
      button(text(glyphs::CLOSE_TAB).size(typography::BODY)).on_press(Message::CloseTab(id))
    ]
    .spacing(spacing::XS)
  }

  /// The toolbar: navigation controls, address bar, and the app menu, all
  /// in one row (the modern browser convention). The address bar fills the
  /// remaining width; the menu sits at the right edge.
  fn toolbar(&self) -> Row<'_, Message> {
    row![
      button(text(glyphs::BACK)).on_press(Message::GoBack),
      button(text(glyphs::FORWARD)).on_press(Message::GoForward),
      button(text(glyphs::RELOAD)).on_press(Message::Navigate),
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
    if let Some(prompt) = self.permission_prompt() {
      body = body.push(prompt);
    }
    body
      .push(self.viewport())
      .spacing(spacing::SM)
      .padding(iced::Padding::new(0.0).horizontal(spacing::MD).bottom(spacing::MD))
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
            Some(frame) => Viewport::new(image, frame.width, frame.height).into(),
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
    .padding(iced::Padding::new(0.0).horizontal(spacing::MD).bottom(spacing::MD))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
  }

  fn feature_row(&self, feature: &FeatureRow) -> Row<'_, Message> {
    let key = feature.key.to_string();
    // A feature with no enforcement path yet cannot be meaningfully toggled:
    // flipping it stores a value nothing reads. Label it "planned" and keep
    // the button, so the declared default is still what a future build
    // honours — but never render it as a live on/off switch.
    let state = match (feature.enabled, feature.status) {
      (true, FeatureStatus::Enforced) => "on",
      (false, FeatureStatus::Enforced) => "off",
      (_, FeatureStatus::Planned) => "planned",
    };
    row![
      text(feature.label).width(Length::Fill),
      text(state),
      button(if feature.enabled { "Disable" } else { "Enable" }).on_press(Message::ToggleFeature {
        key,
        enabled: !feature.enabled,
      }),
    ]
    .spacing(spacing::SM)
  }
}

/// Human-readable name for a permission, used by the prompt.
fn permission_label(permission: Permission) -> &'static str {
  match permission {
    Permission::Geolocation => "location",
    Permission::ClipboardRead => "clipboard",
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
/// swallowed. Keyboard input deliberately does not live here — it arrives
/// through the app-level subscription, which already respects widget focus
/// capture.
struct Viewport<'a, Message> {
  content: Element<'a, Message>,
  /// The displayed frame's dimensions: what `Contain` scales into the
  /// widget's bounds.
  frame_width: u32,
  frame_height: u32,
}

impl<'a, Message> Viewport<'a, Message> {
  fn new(content: Element<'a, Message>, frame_width: u32, frame_height: u32) -> Self {
    Self {
      content,
      frame_width,
      frame_height,
    }
  }
}

/// Which buttons the page is currently holding: bit *n* set means protocol
/// button code *n* was pressed on the page and not yet released. The
/// viewport tracks this itself because iced delivers every event to every
/// widget, but a release can arrive after the cursor left the viewport (or
/// over another widget) — without tracking, the page would keep the button
/// stuck down.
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
    tree::Tag::of::<PressedButtons>()
  }

  fn state(&self) -> tree::State {
    tree::State::new(PressedButtons::default())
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
      let pressed_buttons = tree.state.downcast_mut::<PressedButtons>();
      for code in pressed_buttons.disarm_all() {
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

    let Event::Mouse(mouse_event) = event else {
      return;
    };
    let pressed_buttons = tree.state.downcast_mut::<PressedButtons>();

    // An armed release must pass the capture guard even when another widget
    // claimed the event: a button the page pressed has to be released there
    // too, wherever the cursor ended up.
    let armed_release = match mouse_event {
      mouse::Event::ButtonReleased(button) => button_code(*button).is_some_and(|code| pressed_buttons.is_armed(code)),
      _ => false,
    };
    if shell.is_event_captured() && !armed_release {
      return;
    }

    match mouse_event {
      mouse::Event::CursorMoved { .. } => {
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
        pressed_buttons.arm(code);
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
        if !pressed_buttons.disarm(code) {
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
/// page only when nothing else took the key. Non-key events map to `None`;
/// pointer input is handled by the [`Viewport`] widget instead.
fn keyboard_event_to_message(event: Event, status: Status, _window: iced::window::Id) -> Option<Message> {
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
    _ => None,
  }
}

/// The protocol's key string for a key event: the text the key produced
/// when there is any (so a shifted character arrives as its real
/// character), otherwise the key itself. `None` for keys with neither
/// (unidentified), which the caller drops.
fn key_to_protocol(key: &Key, produced_text: Option<&str>) -> Option<String> {
  if let Some(text) = produced_text.filter(|text| !text.is_empty()) {
    return Some(text.to_string());
  }
  match key {
    Key::Named(named) => Some(named_key_string(*named)),
    Key::Character(character) if !character.is_empty() => Some(character.to_string()),
    Key::Character(_) | Key::Unidentified => None,
  }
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
mod tests {
  use super::*;

  /// Drive one update; the returned task is irrelevant to state tests.
  fn send(app: &mut App, msg: Message) {
    let _ = app.update(msg);
  }

  /// Open two tabs with distinguishable URLs; returns their ids. Tabs are
  /// opened through the broker directly: with a tab selected, the address
  /// bar navigates that tab in place (the whole point of the feature), so
  /// typing two URLs no longer yields two tabs.
  fn open_two_tabs(app: &mut App) -> (ViewId, ViewId) {
    let first = app
      .shell
      .open_tab("https://first.example")
      .expect("navigable URL opens");
    app.select(first);
    let second = app
      .shell
      .open_tab("https://second.example")
      .expect("navigable URL opens");
    app.select(second);
    (first, second)
  }

  fn feature_enabled(app: &App, key: &str) -> bool {
    app
      .shell
      .feature_rows()
      .iter()
      .find(|row| row.key == key)
      .map(|row| row.enabled)
      .expect("feature is declared")
  }

  #[test]
  fn new_tab_opens_and_selects_a_tab() {
    let mut app = App::default();
    assert_eq!(app.selected, None);
    send(&mut app, Message::NewTab);
    let id = app.selected.expect("NewTab selects the new tab");
    assert_eq!(app.shell.tab_urls().len(), 1);
    assert_eq!(app.address, NEW_TAB_URL);
    assert_eq!(app.shell.tab(id).map(|tab| tab.url.as_str()), Some(NEW_TAB_URL));
  }

  #[test]
  fn navigate_with_blank_address_opens_nothing() {
    let mut app = App::default();
    send(&mut app, Message::AddressChanged("   ".into()));
    send(&mut app, Message::Navigate);
    assert!(app.shell.tab_urls().is_empty());
    assert_eq!(app.selected, None);
  }

  /// Navigating with a tab already selected must navigate that tab in
  /// place — not open a second tab. The broker does not record the new URL
  /// itself: that arrives as a `UrlChanged` event from the engine, so the
  /// broker state keeps the pre-navigation URL.
  #[test]
  fn navigate_with_selected_tab_navigates_in_place() {
    let mut app = App::default();
    let (first, _second) = open_two_tabs(&mut app);
    send(&mut app, Message::SelectTab(first));
    send(&mut app, Message::AddressChanged("https://third.example".into()));
    send(&mut app, Message::Navigate);
    assert_eq!(app.shell.tab_urls().len(), 2);
    assert_eq!(app.selected, Some(first));
  }

  /// Back/Forward with a selection are history steps, not new tabs; with no
  /// selection they are ignored.
  #[test]
  fn back_and_forward_never_open_tabs() {
    let mut app = App::default();
    send(&mut app, Message::GoBack);
    send(&mut app, Message::GoForward);
    assert!(app.shell.tab_urls().is_empty());
    let (_first, second) = open_two_tabs(&mut app);
    send(&mut app, Message::GoBack);
    send(&mut app, Message::GoForward);
    assert_eq!(app.shell.tab_urls().len(), 2);
    assert_eq!(app.selected, Some(second));
  }

  #[test]
  fn selecting_a_tab_syncs_the_address() {
    let mut app = App::default();
    let (first, second) = open_two_tabs(&mut app);
    send(&mut app, Message::SelectTab(first));
    assert_eq!(app.address, "https://first.example");
    send(&mut app, Message::SelectTab(second));
    assert_eq!(app.address, "https://second.example");
  }

  #[test]
  fn closing_the_selected_tab_moves_to_a_neighbour() {
    let mut app = App::default();
    let (first, second) = open_two_tabs(&mut app);
    send(&mut app, Message::CloseTab(second));
    assert_eq!(app.selected, Some(first));
    assert_eq!(app.shell.tab_urls().len(), 1);
    send(&mut app, Message::CloseTab(first));
    assert_eq!(app.selected, None);
    assert!(app.shell.tab_urls().is_empty());
  }

  #[test]
  fn closing_a_background_tab_keeps_the_selection() {
    let mut app = App::default();
    let (first, second) = open_two_tabs(&mut app);
    send(&mut app, Message::SelectTab(first));
    send(&mut app, Message::CloseTab(second));
    assert_eq!(app.selected, Some(first));
  }

  #[test]
  fn feature_toggles_flip_both_ways() {
    let mut app = App::default();
    let key = "automation.enabled".to_string();
    assert!(!feature_enabled(&app, &key));
    send(
      &mut app,
      Message::ToggleFeature {
        key: key.clone(),
        enabled: true,
      },
    );
    assert!(feature_enabled(&app, &key));
    send(
      &mut app,
      Message::ToggleFeature {
        key: key.clone(),
        enabled: false,
      },
    );
    assert!(!feature_enabled(&app, &key));
  }

  /// The address field follows engine-driven URL changes for the selected
  /// tab (the `EngineEvents` timer path), not just tab selection.
  #[test]
  fn address_field_syncs_from_engine_events() {
    use browser_core::BrowserState;

    let mut state = BrowserState::default();
    state.new_tab("https://known.example".into());
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
    events_tx
      .send(browser_protocol::Event::UrlChanged {
        id: 0,
        url: "https://moved.example".into(),
      })
      .expect("inject event");
    let shell = Shell::with_channels(state, shell_tx, events_rx);
    let mut app = App {
      shell,
      address: String::new(),
      selected: Some(0),
      show_settings: false,
      viewport_frame: None,
    };
    send(&mut app, Message::EngineEvents);
    assert_eq!(app.address, "https://moved.example");
  }

  /// The viewport caches its iced image handle per frame generation: an idle
  /// poll with nothing new must reuse the same handle (a cheap clone) rather
  /// than copy the pixel buffer and register a fresh texture id, and a
  /// genuinely new frame must replace it.
  #[test]
  fn the_viewport_handle_is_reused_until_a_new_frame_lands() {
    use browser_core::BrowserState;

    let name_a = "ui-test-frame-a";
    let name_b = "ui-test-frame-b";
    browser_frames::remove(name_a);
    browser_frames::remove(name_b);
    assert!(browser_frames::put(name_a, 1, 1, vec![0u8; 4]));
    assert!(browser_frames::put(name_b, 1, 1, vec![0u8; 4]));

    let mut state = BrowserState::default();
    state.new_tab("https://known.example".into());
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
    let shell = Shell::with_channels(state, shell_tx, events_rx);
    let mut app = App {
      shell,
      address: String::new(),
      selected: Some(0),
      show_settings: false,
      viewport_frame: None,
    };

    // Nothing painted yet: no handle, just the placeholder path.
    send(&mut app, Message::EngineEvents);
    assert!(app.viewport_frame.is_none());

    events_tx
      .send(browser_protocol::Event::FrameReady {
        id: 0,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name: name_a.to_string(),
          size: 4,
        },
      })
      .expect("inject event");
    send(&mut app, Message::EngineEvents);
    // Borrow, never move: `app.viewport_frame` stays owned by the app, and
    // the assertions compare handle ids (which are `Copy`).
    let first_id = app.viewport_frame.as_ref().expect("frame arrived").2.id();

    // An idle tick with no new frame reuses the cached handle.
    send(&mut app, Message::EngineEvents);
    assert_eq!(app.viewport_frame.as_ref().expect("handle kept").2.id(), first_id);

    // A new frame replaces it with a fresh handle.
    events_tx
      .send(browser_protocol::Event::FrameReady {
        id: 0,
        handle: browser_protocol::FrameHandle::SharedMemory {
          name: name_b.to_string(),
          size: 4,
        },
      })
      .expect("inject event");
    send(&mut app, Message::EngineEvents);
    let second_id = app.viewport_frame.as_ref().expect("new frame").2.id();
    assert_ne!(second_id, first_id);

    browser_frames::remove(name_a);
    browser_frames::remove(name_b);
  }

  /// The permission prompt appears for a pending request on the selected
  /// tab; deciding it clears the prompt and records the outcome.
  #[test]
  fn permission_prompt_decision_flow() {
    use browser_core::BrowserState;

    let mut state = BrowserState::default();
    state.new_tab("https://known.example".into());
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
    events_tx
      .send(browser_protocol::Event::PermissionRequested {
        id: 0,
        permission: browser_protocol::Permission::Camera,
      })
      .expect("inject event");
    let shell = Shell::with_channels(state, shell_tx, events_rx);
    let mut app = App {
      shell,
      address: String::new(),
      selected: Some(0),
      show_settings: false,
      viewport_frame: None,
    };
    send(&mut app, Message::EngineEvents);
    assert_eq!(
      app.shell.pending_permissions(0),
      vec![browser_protocol::Permission::Camera]
    );
    let _ = app.view(); // prompt rendered

    send(
      &mut app,
      Message::DecidePermission {
        permission: browser_protocol::Permission::Camera,
        allow: true,
      },
    );
    assert!(app.shell.pending_permissions(0).is_empty());
    assert!(app.shell.has_permission(0, &browser_protocol::Permission::Camera));
    let _ = app.view(); // prompt gone
  }

  #[test]
  fn view_builds_for_every_branch() {
    let mut app = App::default();
    let _ = app.view(); // empty "No tab selected" viewport
    send(&mut app, Message::ShowSettings(true));
    let _ = app.view(); // settings view
    send(&mut app, Message::ShowSettings(false));
    send(&mut app, Message::NewTab);
    let _ = app.view(); // selected-tab viewport
    send(&mut app, Message::EngineEvents);
    let _ = app.view();
  }

  /// Every permission renders a human-readable label in the prompt. Pin the
  /// mapping so a new variant without a label is a compile error, not a
  /// runtime blank.
  #[test]
  fn every_permission_has_a_label() {
    let permissions = [
      Permission::Geolocation,
      Permission::ClipboardRead,
      Permission::Camera,
      Permission::Microphone,
      Permission::Notifications,
    ];
    for permission in permissions {
      assert!(!permission_label(permission).is_empty());
    }
  }

  /// A tab strip with more than one tab renders the unselected branch of
  /// `tab_button` too (the selected branch is covered by the selection
  /// tests); this pins that both render without panicking.
  #[test]
  fn tab_strip_renders_selected_and_unselected_tabs() {
    let mut app = App::default();
    let (first, second) = open_two_tabs(&mut app);
    send(&mut app, Message::SelectTab(first));
    let _ = app.view(); // first selected, second not
    send(&mut app, Message::SelectTab(second));
    let _ = app.view(); // second selected, first not
  }

  /// Deciding a permission with no tab selected is a no-op, not a panic.
  #[test]
  fn decide_permission_with_no_selection_is_ignored() {
    let mut app = App::default();
    send(
      &mut app,
      Message::DecidePermission {
        permission: Permission::Camera,
        allow: true,
      },
    );
    assert!(app.shell.tab_urls().is_empty());
  }

  /// The Contain inverse: points inside the displayed frame map to page
  /// coordinates; letterbox bars map to nothing. Every value below is
  /// exactly representable in binary floating point, so the assertions can
  /// be exact.
  #[test]
  fn page_coordinates_undo_contain_letterboxing() {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };
    // Frame wider than the bounds: fit by width (scale 0.5), letterboxed
    // top and bottom (displayed height 450, vertical offset 75).
    let center = page_coordinates(bounds, 1600, 900, Point { x: 400.0, y: 300.0 });
    assert_eq!(center, Some((800.0, 450.0)));
    // The displayed strip's top-left corner is page (0, 0).
    let top_left = page_coordinates(bounds, 1600, 900, Point { x: 0.0, y: 75.0 });
    assert_eq!(top_left, Some((0.0, 0.0)));
    // Letterbox bar above the displayed strip: no page content there.
    assert_eq!(page_coordinates(bounds, 1600, 900, Point { x: 400.0, y: 30.0 }), None);
    // Tall frame: fit by height instead (scale 0.375, horizontal offset 231.25).
    let tall = page_coordinates(bounds, 900, 1600, Point { x: 400.0, y: 300.0 });
    assert_eq!(tall, Some((450.0, 800.0)));
  }

  /// Degenerate geometry (zero-size viewport or frame) maps to nothing
  /// rather than dividing by zero.
  #[test]
  fn page_coordinates_reject_degenerate_geometry() {
    let position = Point { x: 10.0, y: 10.0 };
    let zero_width = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 0.0,
      height: 600.0,
    };
    assert_eq!(page_coordinates(zero_width, 1280, 720, position), None);
    let normal = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };
    assert_eq!(page_coordinates(normal, 0, 720, position), None);
  }

  /// Side letterboxing (a frame taller than the viewport): the horizontal
  /// margins are bars with no page content, and the displayed rectangle's
  /// edges — inclusive — map to the frame's own edges.
  #[test]
  fn page_coordinates_bars_the_sides_and_includes_the_displayed_edges() {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };
    // Tall frame: fit by height (scale 0.375), displayed width 337.5, so
    // each horizontal bar is 231.25 wide.
    let in_left_bar = page_coordinates(bounds, 900, 1600, Point { x: 100.0, y: 300.0 });
    assert_eq!(in_left_bar, None);
    // The displayed rectangle's left and right edges map to the frame's
    // own x edges (inclusive); just past either edge there is no page.
    let left_edge = page_coordinates(bounds, 900, 1600, Point { x: 231.25, y: 300.0 });
    assert_eq!(left_edge, Some((0.0, 800.0)));
    let right_edge = page_coordinates(bounds, 900, 1600, Point { x: 568.75, y: 300.0 });
    assert_eq!(right_edge, Some((900.0, 800.0)));
    let past_right = page_coordinates(bounds, 900, 1600, Point { x: 600.0, y: 300.0 });
    assert_eq!(past_right, None);
  }

  /// A frame smaller than the viewport is upscaled to fill it (Contain's
  /// other direction): no bars anywhere, coordinates divide by the scale.
  #[test]
  fn page_coordinates_scales_up_small_frames() {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };
    // A 400x300 frame in 800x600 scales by exactly 2.0: every point maps,
    // corners included.
    let corner = page_coordinates(bounds, 400, 300, Point { x: 0.0, y: 0.0 });
    assert_eq!(corner, Some((0.0, 0.0)));
    let center = page_coordinates(bounds, 400, 300, Point { x: 400.0, y: 300.0 });
    assert_eq!(center, Some((200.0, 150.0)));
    let far_corner = page_coordinates(bounds, 400, 300, Point { x: 800.0, y: 600.0 });
    assert_eq!(far_corner, Some((400.0, 300.0)));
  }

  /// Release tracking arms only on page presses and ignores stray
  /// releases: a gesture that began on a toolbar control never leaks into
  /// the page.
  #[test]
  fn pressed_buttons_only_track_armed_presses() {
    let mut pressed = PressedButtons::default();
    // Nothing armed yet: a release is ignored.
    assert!(!pressed.is_armed(0));
    assert!(!pressed.disarm(0));
    // A page press arms its button...
    pressed.arm(0);
    assert!(pressed.is_armed(0));
    // ...and the matching release disarms it, exactly once.
    assert!(pressed.disarm(0));
    assert!(!pressed.is_armed(0));
    assert!(!pressed.disarm(0));
    // Buttons are tracked independently.
    pressed.arm(1);
    pressed.arm(2);
    assert!(pressed.disarm(2));
    assert!(pressed.is_armed(1));
    assert!(!pressed.is_armed(2));
  }

  /// A release that left the displayed frame — or the whole viewport widget
  /// — is clamped back onto the nearest edge of the page instead of being
  /// dropped (which would leave the button stuck down). Geometry: 800x600
  /// bounds, 1600x900 frame → scale 0.5, displayed strip y 75..525; every
  /// value is exactly representable in binary floating point.
  #[test]
  fn release_coordinates_clamp_back_onto_the_page() {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };

    // Inside the displayed strip: straight through.
    let inside = release_coordinates(
      bounds,
      1600,
      900,
      mouse::Cursor::Available(Point { x: 400.0, y: 300.0 }),
    );
    assert_eq!(inside, Some((800.0, 450.0)));

    // Over the top letterbox bar: clamped to the strip's top edge → page y 0.
    let on_bar = release_coordinates(bounds, 1600, 900, mouse::Cursor::Available(Point { x: 400.0, y: 30.0 }));
    assert_eq!(on_bar, Some((800.0, 0.0)));

    // Entirely outside the widget (dragged off-window): clamped to the
    // bottom-right corner of the page.
    let outside = release_coordinates(
      bounds,
      1600,
      900,
      mouse::Cursor::Available(Point { x: 2000.0, y: 2000.0 }),
    );
    assert_eq!(outside, Some((1600.0, 900.0)));

    // Above the widget entirely: clamped to the top edge.
    let above = release_coordinates(
      bounds,
      1600,
      900,
      mouse::Cursor::Available(Point { x: 400.0, y: -500.0 }),
    );
    assert_eq!(above, Some((800.0, 0.0)));

    // No cursor position at all: the widget's center stands in.
    let unavailable = release_coordinates(bounds, 1600, 900, mouse::Cursor::Unavailable);
    assert_eq!(unavailable, Some((800.0, 450.0)));

    // The bounds' own offset cancels out: the same widget-local point maps
    // identically wherever the viewport sits in the window.
    let offset_bounds = Rectangle {
      x: 100.0,
      y: 50.0,
      width: 800.0,
      height: 600.0,
    };
    let offset = release_coordinates(
      offset_bounds,
      1600,
      900,
      mouse::Cursor::Available(Point { x: 500.0, y: 350.0 }),
    );
    assert_eq!(offset, Some((800.0, 450.0)));

    // Degenerate geometry still maps to nothing.
    let zero_width = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 0.0,
      height: 600.0,
    };
    assert_eq!(
      release_coordinates(zero_width, 1600, 900, mouse::Cursor::Unavailable),
      None
    );
    assert_eq!(release_coordinates(bounds, 0, 900, mouse::Cursor::Unavailable), None);
  }

  /// A portrait frame letterboxes *sideways*: with an 800x600 widget and a
  /// 900x1600 frame the scale is 0.375 (height-limited) and the displayed
  /// strip sits at x 231.25..568.75 — every value exactly representable.
  /// Points in the side bars never map, and releases clamp to the strip's
  /// left or right edge.
  #[test]
  fn portrait_frames_letterbox_sideways() {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };

    // Over the left bar: no page content there.
    assert_eq!(page_coordinates(bounds, 900, 1600, Point { x: 100.0, y: 300.0 }), None);

    // Inside the strip: straight through.
    assert_eq!(
      page_coordinates(bounds, 900, 1600, Point { x: 400.0, y: 300.0 }),
      Some((450.0, 800.0))
    );

    // Dragged off the left edge: clamped to the strip's left → page x 0.
    assert_eq!(
      release_coordinates(
        bounds,
        900,
        1600,
        mouse::Cursor::Available(Point { x: -500.0, y: 300.0 }),
      ),
      Some((0.0, 800.0))
    );

    // Dragged off the right edge: clamped to the strip's right → page x 900.
    assert_eq!(
      release_coordinates(
        bounds,
        900,
        1600,
        mouse::Cursor::Available(Point { x: 2000.0, y: 300.0 }),
      ),
      Some((900.0, 800.0))
    );
  }

  /// A hand-driven viewport: the iced runtime is not involved, so the
  /// widget, its tree, and a message sink per event live here. The concrete
  /// `Theme`/`Renderer` keep the generic `Widget` impl unambiguous; the
  /// `Space` content is inert, so the renderer is constructed but never
  /// touched. Bounds are 800x600 for every test; with a 1600x900 frame the
  /// Contain scale is exactly 0.5 and all expected coordinates are exactly
  /// representable in binary floating point.
  struct ViewportHarness {
    viewport: Viewport<'static, Message>,
    tree: Tree,
    renderer: iced::Renderer,
  }

  impl ViewportHarness {
    fn new(frame_width: u32, frame_height: u32) -> Self {
      Self::with_content(iced::widget::space::Space::new().into(), frame_width, frame_height)
    }

    /// Same, with a caller-chosen content element (the capture-guard tests
    /// need one that claims events).
    fn with_content(content: Element<'static, Message>, frame_width: u32, frame_height: u32) -> Self {
      let viewport = Viewport::new(content, frame_width, frame_height);
      let widget: &dyn Widget<Message, iced::Theme, iced::Renderer> = &viewport;
      let tree = Tree {
        tag: widget.tag(),
        state: widget.state(),
        children: widget.children(),
      };
      Self {
        viewport,
        tree,
        renderer: iced::Renderer::new(iced::Font::with_name("rowser-test"), 14.0_f32.into()),
      }
    }

    /// Deliver one event with the cursor at `cursor_at` (widget-local);
    /// `None` simulates an unavailable cursor. Returns the messages the
    /// viewport published for this event.
    fn send(&mut self, event: &Event, cursor_at: Option<Point>) -> Vec<Message> {
      let bounds = Rectangle {
        x: 0.0,
        y: 0.0,
        width: 800.0,
        height: 600.0,
      };
      let node = layout::Node::new(Size::new(800.0, 600.0));
      let layout = Layout::new(&node);
      let cursor = match cursor_at {
        Some(position) => mouse::Cursor::Available(position),
        None => mouse::Cursor::Unavailable,
      };
      let mut messages = Vec::new();
      let mut clipboard = iced::advanced::clipboard::Null;
      let widget: &mut dyn Widget<Message, iced::Theme, iced::Renderer> = &mut self.viewport;
      {
        let mut shell = IcedShell::new(&mut messages);
        widget.update(
          &mut self.tree,
          event,
          layout,
          cursor,
          &self.renderer,
          &mut clipboard,
          &mut shell,
          &bounds,
        );
      }
      messages
    }
  }

  fn left_press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
  }

  fn left_release() -> Event {
    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
  }

  /// The stuck-button regression: press on the page, drag the cursor off
  /// the window entirely, release — the page must still see its button
  /// released (clamped to the nearest edge of the displayed frame) instead
  /// of holding it down forever.
  #[test]
  fn a_release_after_leaving_the_viewport_still_reaches_the_page() {
    let mut harness = ViewportHarness::new(1600, 900);

    match harness
      .send(&left_press(), Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: true,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected press messages: {other:?}"),
    }

    match harness
      .send(&left_release(), Some(Point { x: 2000.0, y: 2000.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: false,
        }),
      ] => assert_eq!((*x, *y, *button), (1600.0, 900.0, 0_u8)),
      other => panic!("unexpected release messages: {other:?}"),
    }
  }

  /// A release over the letterbox bars is still a release for the page: it
  /// clamps onto the nearest edge of the displayed frame instead of being
  /// dropped (the bars have no page content, but the held button does).
  #[test]
  fn a_release_over_a_letterbox_bar_still_reaches_the_page() {
    let mut harness = ViewportHarness::new(1600, 900);
    harness.send(&left_press(), Some(Point { x: 400.0, y: 300.0 }));

    // The top bar sits at widget y 0..75; the release clamps to y 75, which
    // maps to page y 0.
    match harness
      .send(&left_release(), Some(Point { x: 400.0, y: 30.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: false,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 0.0, 0_u8)),
      other => panic!("unexpected release messages: {other:?}"),
    }
  }

  /// Releases with no armed press are ignored: a gesture that began on a
  /// toolbar control (or over the bars, or with a button that has no page
  /// meaning) must never leak into the page.
  #[test]
  fn releases_without_a_page_press_are_ignored() {
    let mut harness = ViewportHarness::new(1600, 900);

    // Nothing armed: a plain release publishes nothing.
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // A press over the bars arms nothing, so a later in-page release is
    // still ignored.
    assert!(
      harness
        .send(&left_press(), Some(Point { x: 400.0, y: 30.0 }))
        .is_empty()
    );
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // Buttons without page meaning never reach the page at all — press or
    // release.
    let back = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back));
    assert!(harness.send(&back, Some(Point { x: 400.0, y: 300.0 })).is_empty());
    let back_release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Back));
    assert!(
      harness
        .send(&back_release, Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );
  }

  /// Presses that never landed on the page — cursor unavailable or outside
  /// the widget — publish nothing and arm nothing.
  #[test]
  fn presses_that_never_landed_on_the_page_never_arm() {
    let mut harness = ViewportHarness::new(1600, 900);

    assert!(harness.send(&left_press(), None).is_empty());
    assert!(
      harness
        .send(&left_press(), Some(Point { x: 2000.0, y: 2000.0 }))
        .is_empty()
    );
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );
  }

  /// Moves and wheel scrolling keep their page-only routing after the
  /// release-tracking rework: inside the displayed strip they publish,
  /// over a bar or outside the widget they do not.
  #[test]
  fn moves_and_wheels_stay_page_only() {
    let mut harness = ViewportHarness::new(1600, 900);

    let moved = Event::Mouse(mouse::Event::CursorMoved {
      position: Point { x: 400.0, y: 300.0 },
    });
    match harness.send(&moved, Some(Point { x: 400.0, y: 300.0 })).as_slice() {
      [Message::Input(InputEvent::PointerMoved { x, y })] => {
        assert_eq!((*x, *y), (800.0, 450.0));
      }
      other => panic!("unexpected move messages: {other:?}"),
    }
    let over_bar = Event::Mouse(mouse::Event::CursorMoved {
      position: Point { x: 400.0, y: 30.0 },
    });
    assert!(harness.send(&over_bar, Some(Point { x: 400.0, y: 30.0 })).is_empty());
    let outside = Event::Mouse(mouse::Event::CursorMoved {
      position: Point { x: 2000.0, y: 2000.0 },
    });
    assert!(harness.send(&outside, Some(Point { x: 2000.0, y: 2000.0 })).is_empty());

    let wheel = Event::Mouse(mouse::Event::WheelScrolled {
      delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -1.0 },
    });
    match harness.send(&wheel, Some(Point { x: 400.0, y: 300.0 })).as_slice() {
      [
        Message::Input(InputEvent::Scroll {
          x,
          y,
          delta_x,
          delta_y,
          lines,
        }),
      ] => {
        assert_eq!((*x, *y), (800.0, 450.0));
        assert_eq!((*delta_x, *delta_y, *lines), (0.0, -1.0, false));
      }
      other => panic!("unexpected wheel messages: {other:?}"),
    }
    // Line-based deltas travel flagged as lines.
    let wheel_lines = Event::Mouse(mouse::Event::WheelScrolled {
      delta: mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 },
    });
    match harness
      .send(&wheel_lines, Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [Message::Input(InputEvent::Scroll { delta_y, lines, .. })] => {
        assert!(*lines);
        assert_eq!(*delta_y, -3.0);
      }
      other => panic!("unexpected line-wheel messages: {other:?}"),
    }
    assert!(harness.send(&wheel, Some(Point { x: 400.0, y: 30.0 })).is_empty());
  }

  /// Losing focus mid-gesture can swallow the release — the OS delivers it
  /// to another window, or not at all: every held press is finished with a
  /// synthetic release (the unavailable cursor falls back to the page
  /// center) so the page never keeps a button stuck down.
  #[test]
  fn a_focus_loss_finishes_held_presses() {
    let unfocused = Event::Window(iced::window::Event::Unfocused);

    let mut harness = ViewportHarness::new(1600, 900);
    harness.send(&left_press(), Some(Point { x: 400.0, y: 300.0 }));
    match harness.send(&unfocused, None).as_slice() {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: false,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected unfocus messages: {other:?}"),
    }

    // The press was finished: the physical release that may still arrive
    // is ignored, and a later press starts clean (no duplicate press).
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );
    match harness
      .send(&left_press(), Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: true,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected re-press messages: {other:?}"),
    }

    // Nothing armed: an unfocus publishes nothing.
    let mut idle = ViewportHarness::new(1600, 900);
    assert!(idle.send(&unfocused, None).is_empty());

    // Several held buttons are finished in code order.
    let mut multi = ViewportHarness::new(1600, 900);
    multi.send(&left_press(), Some(Point { x: 400.0, y: 300.0 }));
    let middle = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle));
    multi.send(&middle, Some(Point { x: 400.0, y: 300.0 }));
    let released: Vec<(u8, bool)> = multi
      .send(&unfocused, None)
      .iter()
      .map(|message| match message {
        Message::Input(InputEvent::Pointer { button, pressed, .. }) => (*button, *pressed),
        other => panic!("unexpected unfocus message: {other:?}"),
      })
      .collect();
    assert_eq!(released, [(0_u8, false), (1_u8, false)]);
  }

  /// Content stand-in that claims every button release, simulating a
  /// toolbar control capturing a gesture before the viewport's guard sees
  /// it. The harness never lays it out or draws it — only `update` runs.
  struct CaptureOnRelease;

  impl<Message> Widget<Message, iced::Theme, iced::Renderer> for CaptureOnRelease {
    fn update(
      &mut self,
      _tree: &mut Tree,
      event: &Event,
      _layout: Layout<'_>,
      _cursor: mouse::Cursor,
      _renderer: &iced::Renderer,
      _clipboard: &mut dyn Clipboard,
      shell: &mut IcedShell<'_, Message>,
      _viewport: &Rectangle,
    ) {
      if matches!(event, Event::Mouse(mouse::Event::ButtonReleased(_))) {
        shell.capture_event();
      }
    }

    fn size(&self) -> Size<Length> {
      Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &iced::Renderer, _limits: &layout::Limits) -> layout::Node {
      layout::Node::new(Size::new(0.0, 0.0))
    }

    fn draw(
      &self,
      _tree: &Tree,
      _renderer: &mut iced::Renderer,
      _theme: &iced::Theme,
      _style: &renderer::Style,
      _layout: Layout<'_>,
      _cursor: mouse::Cursor,
      _viewport: &Rectangle,
    ) {
    }
  }

  /// The capture guard decides what belongs to the page when another widget
  /// claims an event: a release of a button the page pressed still reaches
  /// it (the armed bypass), while an unarmed one is dropped — a gesture
  /// that began elsewhere never leaks into the page.
  #[test]
  fn a_captured_release_still_reaches_an_armed_press() {
    let mut harness = ViewportHarness::with_content(Element::new(CaptureOnRelease), 1600, 900);
    harness.send(&left_press(), Some(Point { x: 400.0, y: 300.0 }));
    match harness
      .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: false,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected captured-release messages: {other:?}"),
    }

    // Nothing armed: the same capture drops the release entirely.
    let mut idle = ViewportHarness::with_content(Element::new(CaptureOnRelease), 1600, 900);
    assert!(
      idle
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );
  }

  /// Events that are not pointer events must leave page state alone:
  /// modifier changes, touch gestures, and window focus gains are neither
  /// forwarded to the page nor allowed to arm or disarm button tracking.
  #[test]
  fn non_pointer_events_leave_the_page_untouched() {
    let mut harness = ViewportHarness::new(1600, 900);

    assert!(
      harness
        .send(
          &Event::Keyboard(iced::keyboard::Event::ModifiersChanged(Modifiers::default())),
          None,
        )
        .is_empty()
    );
    assert!(
      harness
        .send(
          &Event::Touch(iced::touch::Event::FingerPressed {
            id: iced::touch::Finger(0),
            position: Point::ORIGIN,
          }),
          None,
        )
        .is_empty()
    );
    assert!(
      harness
        .send(&Event::Window(iced::window::Event::Focused), None)
        .is_empty()
    );

    // Nothing above armed a button: a release is still ignored.
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // The viewport still works after the non-pointer traffic.
    match harness
      .send(&left_press(), Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: true,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected press messages: {other:?}"),
    }
  }

  /// A frame collapse between press and release (a zero-width or
  /// zero-height frame, e.g. during window teardown) leaves the release
  /// unpublished — but tracking still disarms, so presses work normally
  /// once the frame recovers.
  #[test]
  fn a_release_after_the_frame_collapses_is_silently_dropped() {
    let mut harness = ViewportHarness::new(1600, 900);

    assert!(
      !harness
        .send(&left_press(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // The frame collapses before the release arrives: no coordinates can be
    // computed, so nothing is published — but the button disarms anyway.
    harness.viewport.frame_width = 0;
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // A second release for the same button is ignored: the first one
    // already consumed it.
    assert!(
      harness
        .send(&left_release(), Some(Point { x: 400.0, y: 300.0 }))
        .is_empty()
    );

    // The frame recovers: presses publish again at the restored scale.
    harness.viewport.frame_width = 1600;
    match harness
      .send(&left_press(), Some(Point { x: 400.0, y: 300.0 }))
      .as_slice()
    {
      [
        Message::Input(InputEvent::Pointer {
          x,
          y,
          button,
          pressed: true,
        }),
      ] => assert_eq!((*x, *y, *button), (800.0, 450.0, 0_u8)),
      other => panic!("unexpected press messages: {other:?}"),
    }
  }

  /// Button codes match the protocol's documented mapping; buttons without
  /// page meaning are dropped.
  #[test]
  fn button_codes_match_the_protocol() {
    assert_eq!(button_code(mouse::Button::Left), Some(0));
    assert_eq!(button_code(mouse::Button::Middle), Some(1));
    assert_eq!(button_code(mouse::Button::Right), Some(2));
    assert_eq!(button_code(mouse::Button::Back), None);
    assert_eq!(button_code(mouse::Button::Forward), None);
  }

  /// Named keys travel under their keyboard-types names; Space is the one
  /// exception (its DOM spelling is `" "`).
  #[test]
  fn named_keys_travel_under_their_keyboard_types_names() {
    assert_eq!(named_key_string(Named::Enter), "Enter");
    assert_eq!(named_key_string(Named::ArrowLeft), "ArrowLeft");
    assert_eq!(named_key_string(Named::Space), " ");
  }

  /// Produced text wins over the key name (a shifted character arrives as
  /// its real character); keys with neither are dropped.
  #[test]
  fn produced_text_wins_over_the_key_name() {
    assert_eq!(
      key_to_protocol(&Key::Character("a".into()), Some("A")).as_deref(),
      Some("A")
    );
    assert_eq!(
      key_to_protocol(&Key::Named(Named::Enter), None).as_deref(),
      Some("Enter")
    );
    assert_eq!(key_to_protocol(&Key::Unidentified, None), None);
  }

  /// Empty produced text is not text: the base key name travels instead.
  /// A key with neither a name nor a character is dropped even when empty
  /// "text" arrived with it.
  #[test]
  fn empty_text_falls_through_to_the_base_key() {
    assert_eq!(
      key_to_protocol(&Key::Character("a".into()), Some("")).as_deref(),
      Some("a")
    );
    assert_eq!(
      key_to_protocol(&Key::Named(Named::Enter), Some("")).as_deref(),
      Some("Enter")
    );
    assert_eq!(key_to_protocol(&Key::Character("".into()), None), None);
    assert_eq!(key_to_protocol(&Key::Character("".into()), Some("")), None);
  }

  /// Modifier bits use keyboard-types values, not iced's bit positions.
  #[test]
  fn modifier_bits_use_keyboard_types_values() {
    assert_eq!(modifier_bits(Modifiers::SHIFT), 0x200);
    assert_eq!(modifier_bits(Modifiers::CTRL), 0x008);
    assert_eq!(modifier_bits(Modifiers::ALT), 0x001);
    assert_eq!(modifier_bits(Modifiers::LOGO), 0x040);
    assert_eq!(modifier_bits(Modifiers::SHIFT | Modifiers::CTRL), 0x208);
    assert_eq!(
      modifier_bits(Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::LOGO),
      0x249
    );
    assert_eq!(modifier_bits(Modifiers::NONE), 0);
  }

  /// The keyboard listener routes only uncaptured key events: a captured
  /// press belongs to the focused widget, and non-key events belong to the
  /// viewport widget (or nowhere).
  #[test]
  fn keyboard_listener_routes_only_uncaptured_key_events() {
    let pressed = Event::Keyboard(iced::keyboard::Event::KeyPressed {
      key: Key::Named(Named::Enter),
      modified_key: Key::Named(Named::Enter),
      physical_key: iced::keyboard::key::Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified),
      location: iced::keyboard::Location::Standard,
      modifiers: Modifiers::NONE,
      text: None,
      repeat: false,
    });
    // Captured: a widget (the address bar, say) owns the key.
    assert!(keyboard_event_to_message(pressed.clone(), Status::Captured, iced::window::Id::unique()).is_none());
    // Ignored: the page gets it.
    match keyboard_event_to_message(pressed, Status::Ignored, iced::window::Id::unique()) {
      Some(Message::Input(InputEvent::Key {
        key,
        pressed,
        modifiers,
        repeat,
      })) => {
        assert_eq!(key, "Enter");
        assert!(pressed);
        assert_eq!(modifiers, 0);
        assert!(!repeat);
      }
      other => panic!("unexpected: {other:?}"),
    }
    // Non-key events are not the listener's business, captured or not.
    let moved = Event::Mouse(mouse::Event::CursorEntered);
    assert!(keyboard_event_to_message(moved, Status::Ignored, iced::window::Id::unique()).is_none());
  }

  /// A release must travel under the same key string as its press: a
  /// shifted character pressed as "A" (its produced text) releases under
  /// `modified_key`, not the base key — and with Ctrl held both sides use
  /// the base key, since Ctrl combos produce no text.
  #[test]
  fn key_releases_mirror_their_presses() {
    let physical = iced::keyboard::key::Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified);

    // Shift+A: press carried the text "A"; the release must not regress to
    // the base key "a".
    let shifted = Event::Keyboard(iced::keyboard::Event::KeyReleased {
      key: Key::Character("a".into()),
      modified_key: Key::Character("A".into()),
      physical_key: physical,
      location: iced::keyboard::Location::Standard,
      modifiers: Modifiers::SHIFT,
    });
    match keyboard_event_to_message(shifted, Status::Ignored, iced::window::Id::unique()) {
      Some(Message::Input(InputEvent::Key {
        key,
        pressed,
        modifiers,
        ..
      })) => {
        assert_eq!(key, "A");
        assert!(!pressed);
        assert_eq!(modifiers, 0x200);
      }
      other => panic!("unexpected: {other:?}"),
    }

    // Ctrl+Shift+A: no text exists for a Ctrl combo, so the press used the
    // base key; the release must as well.
    let ctrl_combo = Event::Keyboard(iced::keyboard::Event::KeyReleased {
      key: Key::Character("a".into()),
      modified_key: Key::Character("A".into()),
      physical_key: physical,
      location: iced::keyboard::Location::Standard,
      modifiers: Modifiers::CTRL | Modifiers::SHIFT,
    });
    match keyboard_event_to_message(ctrl_combo, Status::Ignored, iced::window::Id::unique()) {
      Some(Message::Input(InputEvent::Key { key, .. })) => assert_eq!(key, "a"),
      other => panic!("unexpected: {other:?}"),
    }
  }

  /// A release whose key has no spelling on either side (Unidentified) and
  /// modifier-only events are dropped: the protocol carries key state, not
  /// bare modifier state.
  #[test]
  fn releases_without_a_key_string_and_modifier_only_events_are_dropped() {
    let physical = iced::keyboard::key::Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified);
    let unidentified_release = Event::Keyboard(iced::keyboard::Event::KeyReleased {
      key: Key::Unidentified,
      modified_key: Key::Unidentified,
      physical_key: physical,
      location: iced::keyboard::Location::Standard,
      modifiers: Modifiers::NONE,
    });
    assert!(keyboard_event_to_message(unidentified_release, Status::Ignored, iced::window::Id::unique()).is_none());

    let modifiers_only = Event::Keyboard(iced::keyboard::Event::ModifiersChanged(Modifiers::CTRL));
    assert!(keyboard_event_to_message(modifiers_only, Status::Ignored, iced::window::Id::unique()).is_none());
  }

  /// Input routes to the selected tab only: with no selection it goes
  /// nowhere, and once a tab is selected it becomes an engine command
  /// carrying that view's id. The shell is wired to channels the test
  /// controls so the command can be observed without spawning an engine.
  #[test]
  fn input_routes_to_the_selected_tab_only() {
    let (_events_tx, events_rx) = crossbeam_channel::unbounded();
    let (shell_tx, command_rx) = crossbeam_channel::unbounded();
    let mut state = browser_core::BrowserState::default();
    let id = state.new_tab("https://example.com".into());
    let mut app = App {
      shell: Shell::with_channels(state, shell_tx, events_rx),
      address: String::new(),
      selected: None,
      show_settings: false,
      viewport_frame: None,
    };

    // No selection: the event goes nowhere.
    send(&mut app, Message::Input(InputEvent::PointerMoved { x: 1.0, y: 2.0 }));
    assert!(command_rx.try_recv().is_err());

    app.select(id);
    send(
      &mut app,
      Message::Input(InputEvent::Key {
        key: "Enter".to_string(),
        pressed: true,
        modifiers: 0,
        repeat: false,
      }),
    );
    match command_rx.try_recv() {
      Ok(browser_protocol::Command::InputEvent { id: received_id, event }) => {
        assert_eq!(received_id, id);
        match event {
          InputEvent::Key { key, .. } => assert_eq!(key, "Enter"),
          other => panic!("unexpected event: {other:?}"),
        }
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }
}
