//! The iced frontend: window, tab strip, menu bar, address bar, and viewport
//! placeholder.
//!
//! Pure presentation on top of [`Shell`](crate::Shell): every mutation goes
//! through the broker API (`open_tab`, `close_tab`, `pump_events`,
//! `set_feature`, `decide_permission`), so the security posture (validation,
//! feature gates) is unchanged by having a UI. The engine is still a stub — the viewport shows
//! tab state, not pixels; real rendering lands with the Servo adapter.
//!
//! Layout follows the modern browser convention: a tab strip across the top
//! (tabs with close buttons, plus a "+" to add), a menu/navigation row
//! beneath it, then the viewport. Menu items are plain buttons in a row —
//! iced 0.14 has no native menu-bar widget, and a button row is the
//! dependency-free way to get the same affordance.

use crate::Shell;
use crate::theme::{spacing, typography, window};
use browser_config::{BROWSER_NAME, FeatureRow, ThemePreference};
use browser_protocol::{Permission, ViewId};
use iced::widget::Row;
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Subscription, Task};
use std::time::Duration;

/// Poll interval for draining engine events. The stub engine replies
/// immediately; a real engine will push frames on its own schedule instead.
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
}

/// Application state: the broker plus the presentation data the UI needs.
#[derive(Debug, Default)]
pub struct App {
  shell: Shell,
  address: String,
  selected: Option<ViewId>,
  show_settings: bool,
}

impl App {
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
pub fn run() -> iced::Result {
  iced::application(App::default, App::update, App::view)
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
    }
    Task::none()
  }

  /// Drain engine events on a timer. The stub engine answers immediately,
  /// so a periodic poll is enough; a real engine will push `FrameReady`
  /// events and this becomes event-driven.
  fn subscription(&self) -> Subscription<Message> {
    iced::time::every(EVENT_POLL).map(|_| Message::EngineEvents)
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

  /// The page area: a placeholder describing the selected tab, or an empty
  /// state when no tab is selected. Real rendering lands with the engine.
  fn viewport(&self) -> Element<'_, Message> {
    match self.selected.and_then(|id| self.shell.tab(id)) {
      Some(tab) => container(
        column![
          text(tab.url.clone()).size(typography::TITLE),
          text(format!("view {} — rendering lands with the engine adapter", tab.id)),
        ]
        .spacing(spacing::MD)
        .align_x(Alignment::Center),
      )
      .width(Length::Fill)
      .height(Length::Fill)
      .center(Length::Fill)
      .style(crate::theme::panel),
      None => container(text("No tab selected"))
        .width(Length::Fill)
        .height(Length::Fill)
        .center(Length::Fill)
        .style(crate::theme::panel),
    }
    .into()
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
    row![
      text(feature.label).width(Length::Fill),
      text(if feature.enabled { "on" } else { "off" }),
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
    };
    send(&mut app, Message::EngineEvents);
    assert_eq!(app.address, "https://moved.example");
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
}
