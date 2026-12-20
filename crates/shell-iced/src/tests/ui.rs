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

/// Reload is like Back/Forward: it never opens a tab, and with no
/// selection it is ignored.
#[test]
fn reload_never_opens_tabs() {
  let mut app = App::default();
  send(&mut app, Message::Reload);
  assert!(app.shell.tab_urls().is_empty());
  let (_first, second) = open_two_tabs(&mut app);
  send(&mut app, Message::Reload);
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

/// Launch-time rows carry the next-launch caveat in their state label;
/// every other row does not. Pinned against the key constants rather than
/// the shared helper, so a change on either side fails here instead of
/// cancelling out.
#[test]
fn feature_state_labels_flag_launch_time_toggles() {
  let rows = FeatureConfig::with_defaults().rows();
  for row in &rows {
    let label = feature_state_label(row);
    let launch_time = row.key == browser_config::keys::SPLIT_PROCESS || row.key == browser_config::keys::OS_POLICY;
    assert_eq!(label.contains("next launch"), launch_time, "{}: {label}", row.key);
  }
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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
  };
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.address, "https://moved.example");
}

/// The engine poll must not clobber in-progress address edits: the field
/// keeps what the user typed until the selected tab's URL actually changes
/// (an engine-driven `UrlChanged`), which then lands on the next poll.
/// Selecting a different tab force-syncs regardless.
#[test]
fn engine_poll_preserves_address_edits_until_the_url_changes() {
  use browser_core::BrowserState;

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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
  };

  // First poll adopts the tab's URL (nothing synced yet).
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.address, "https://known.example");

  // The user starts typing: edits survive an idle poll ...
  send(&mut app, Message::AddressChanged("https://typed.example".into()));
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.address, "https://typed.example", "an idle poll clobbered the edit");

  // ... but an engine-driven URL change still lands.
  events_tx
    .send(browser_protocol::Event::UrlChanged {
      id: 0,
      url: "https://moved.example".into(),
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.address, "https://moved.example");

  // Selecting a tab force-syncs even when nothing changed.
  send(&mut app, Message::AddressChanged("https://mid-edit.example".into()));
  let other = app
    .shell
    .open_tab("https://other.example")
    .expect("navigable URL opens");
  send(&mut app, Message::SelectTab(other));
  assert_eq!(app.address, "https://other.example");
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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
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

/// The tab strip caches its icon handles the same way the viewport caches
/// frame handles: an idle poll with nothing new reuses the handle, a new
/// favicon replaces it, and a clear drops the entry (the tab shows no icon).
#[test]
fn tab_icon_handles_follow_the_favicon_generation() {
  use browser_core::BrowserState;

  let name_a = "ui-test-favicon-a";
  let name_b = "ui-test-favicon-b";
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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
  };

  // Nothing published yet: the strip holds no icon entry for the tab.
  send(&mut app, Message::EngineEvents);
  assert!(app.tab_icons.is_empty());

  events_tx
    .send(browser_protocol::Event::FaviconChanged {
      id: 0,
      handle: Some(browser_protocol::FrameHandle::SharedMemory {
        name: name_a.to_string(),
        size: 4,
      }),
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  // Borrow, never move: compare handle ids (which are `Copy`) like the
  // viewport test does.
  let first_id = app.tab_icons.get(&0).expect("icon cached").1.id();

  // An idle tick with no new favicon reuses the cached handle.
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.tab_icons.get(&0).expect("handle kept").1.id(), first_id);

  // A different favicon replaces it with a fresh handle.
  events_tx
    .send(browser_protocol::Event::FaviconChanged {
      id: 0,
      handle: Some(browser_protocol::FrameHandle::SharedMemory {
        name: name_b.to_string(),
        size: 4,
      }),
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  let second_id = app.tab_icons.get(&0).expect("new icon").1.id();
  assert_ne!(second_id, first_id);

  // A clear drops the entry: the tab shows no icon any more.
  events_tx
    .send(browser_protocol::Event::FaviconChanged { id: 0, handle: None })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  assert!(app.tab_icons.is_empty(), "a cleared favicon leaves no entry");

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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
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
/// bounds; a 1600x900 frame letterboxes top and bottom (scale 0.5,
/// displayed strip y 75..525), a 900x1600 frame sideways (scale 0.375,
/// strip x 231.25..568.75); every value is exactly representable in
/// binary floating point.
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

  // The sideways letterbox clamps on the x axis instead: a release dragged
  // off either side lands on the strip's matching edge.
  let off_left = release_coordinates(
    bounds,
    900,
    1600,
    mouse::Cursor::Available(Point { x: -500.0, y: 300.0 }),
  );
  assert_eq!(off_left, Some((0.0, 800.0)));
  let off_right = release_coordinates(
    bounds,
    900,
    1600,
    mouse::Cursor::Available(Point { x: 2000.0, y: 300.0 }),
  );
  assert_eq!(off_right, Some((900.0, 800.0)));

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

/// Pointer input that cannot reach the page publishes nothing: releases
/// with no armed press are ignored, presses that never landed (over the
/// bars, cursor unavailable, or outside the widget) arm nothing, and
/// buttons without page meaning never route at all — a gesture that began
/// on a toolbar control must never leak into the page.
#[test]
fn pointer_input_that_cannot_reach_the_page_publishes_nothing() {
  let mut harness = ViewportHarness::new(1600, 900);

  // Nothing armed yet: a plain release publishes nothing.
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

  // Presses that never landed on the page — cursor unavailable or outside
  // the widget — publish nothing and arm nothing either.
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
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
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

/// A bare host typed in the address bar loads https first, with the http
/// sibling armed as a one-shot fallback on the tab that owns the load.
#[test]
fn bare_host_address_loads_https_with_http_fallback() {
  let mut app = App::default();
  send(&mut app, Message::AddressChanged("google.com".into()));
  send(&mut app, Message::Navigate);
  let id = app.selected.expect("a tab was opened");
  assert_eq!(app.shell.tab_urls().len(), 1);
  assert_eq!(
    app.shell.tab(id).map(|tab| tab.url.as_str()),
    Some("https://google.com/")
  );
  assert_eq!(
    app.shell.tab(id).and_then(|tab| tab.scheme_fallback.as_deref()),
    Some("http://google.com/")
  );
}

/// An explicit URL navigation disarms any fallback left on the tab: what
/// was typed with a scheme is a decision, and inference never downgrades
/// it later. Here the tab still carried a stale fallback from an earlier
/// bare-host navigation; navigating in place clears it.
#[test]
fn explicit_url_navigation_disarms_a_stale_fallback() {
  let mut app = App::default();
  let (first, _second) = open_two_tabs(&mut app);
  app
    .shell
    .set_scheme_fallback(first, Some("http://stale.example".into()));
  send(&mut app, Message::SelectTab(first));
  send(&mut app, Message::AddressChanged("https://example.com/next".into()));
  send(&mut app, Message::Navigate);
  assert_eq!(app.shell.tab_urls().len(), 2);
  assert_eq!(app.selected, Some(first));
  assert_eq!(
    app.shell.tab(first).and_then(|tab| tab.scheme_fallback.as_deref()),
    None
  );
}

/// Input that is neither a URL nor a bare host opens nothing: without a
/// search integration there is nowhere sensible to send prose, and the
/// miss is logged rather than guessed at.
#[test]
fn unresolvable_address_opens_nothing() {
  let mut app = App::default();
  send(&mut app, Message::AddressChanged("hello world".into()));
  send(&mut app, Message::Navigate);
  assert!(app.shell.tab_urls().is_empty());
  assert_eq!(app.selected, None);
}
