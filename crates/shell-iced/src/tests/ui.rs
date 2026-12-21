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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.address, "https://moved.example");
}

/// History availability reported by the engine lands on the tab, driving
/// the back/forward buttons' enabled state.
#[test]
fn history_state_lands_on_the_tab() {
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };

  // A new tab starts with no steps in either direction.
  let tab = app.shell.tab(0).expect("tab exists");
  assert!(!tab.can_go_back && !tab.can_go_forward);

  events_tx
    .send(browser_protocol::Event::HistoryState {
      id: 0,
      can_go_back: true,
      can_go_forward: false,
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  let tab = app.shell.tab(0).expect("tab exists");
  assert!(tab.can_go_back);
  assert!(!tab.can_go_forward);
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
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

/// The dialog prompt appears for held requests on the selected tab; a
/// decision answers the dialog, clears its record, and rides to the engine
/// as `Command::DialogDecision`. Only an acceptance carries an entry — a
/// cancel sends none.
#[test]
fn dialog_prompt_decision_flow() {
  use browser_core::BrowserState;
  use browser_protocol::Command;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  for (dialog_id, kind) in [(7u64, DialogKind::Alert), (8, DialogKind::Confirm)] {
    events_tx
      .send(browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id,
        kind,
        message: format!("message {dialog_id}"),
        default_value: String::new(),
      })
      .expect("inject event");
  }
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.shell.pending_dialogs(0).len(), 2, "both requests are held");
  let _ = app.view(); // prompts rendered

  // An alert acknowledges; the decision carries no entry.
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 7,
      accepted: true,
    },
  );
  assert_eq!(app.shell.pending_dialogs(0).len(), 1, "the alert is answered");
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!((id, dialog_id), (0, 7));
      assert!(accepted);
      assert_eq!(text, None, "an alert carries no entry");
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // A confirm's cancel is a decision too — and carries no entry.
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 8,
      accepted: false,
    },
  );
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision {
      dialog_id,
      accepted,
      text,
      ..
    } => {
      assert_eq!(dialog_id, 8);
      assert!(!accepted);
      assert_eq!(text, None, "a cancel carries no entry");
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(app.shell.pending_dialogs(0).is_empty(), "the record is cleared");
  let _ = app.view(); // prompts gone
}

/// The notification toast appears for the selected tab's latest undismissed
/// notice and clears when dismissed. Newest wins per view: two notices on
/// one pump leave only the newer held, so a close button drawn from an
/// earlier render carries a stale id — dismissing with it changes nothing,
/// and only the held id clears the toast.
#[test]
fn notification_toast_flow() {
  use browser_core::BrowserState;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  for (notification_id, title) in [(5u64, "update available"), (6, "second notice")] {
    events_tx
      .send(browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id,
        title: title.into(),
        body: "restart to finish".into(),
      })
      .expect("inject event");
  }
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  let held = app.shell.notification(0).expect("the notice is held");
  assert_eq!(held.0, 6, "newest wins per view");
  let _ = app.view(); // toast rendered

  // The stale close button (drawn while id 5 was the newest) changes nothing.
  send(
    &mut app,
    Message::DismissNotification {
      view: 0,
      notification_id: 5,
    },
  );
  assert!(app.shell.notification(0).is_some(), "a stale dismissal changes nothing");

  // The held id clears the toast.
  send(
    &mut app,
    Message::DismissNotification {
      view: 0,
      notification_id: 6,
    },
  );
  assert!(app.shell.notification(0).is_none(), "the held id clears it");
  let _ = app.view(); // toast gone
}

/// The status bar appears for the selected tab's reported status text and
/// clears with it; a background tab's status stays invisible until the
/// user switches to it. (Full screen has no UI surface yet — the state is
/// recorded, see the shell's pump arm.)
#[test]
fn status_bar_flow() {
  use browser_core::BrowserState;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  state.new_tab("https://second.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::StatusTextChanged {
      id: 0,
      text: "https://hover.example/".into(),
    })
    .expect("inject event");
  let shell = Shell::with_channels(state, shell_tx, events_rx);
  let mut app = App {
    shell,
    address: String::new(),
    selected: None,
    show_settings: false,
    viewport_frame: None,
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  // No selection: nothing renders, so the status bar cannot appear.
  let _ = app.view();

  send(&mut app, Message::SelectTab(0));
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.shell.tab(0).expect("tab").status_text, "https://hover.example/");
  let _ = app.view(); // status bar rendered

  // A cleared status empties the bar again.
  events_tx
    .send(browser_protocol::Event::StatusTextChanged {
      id: 0,
      text: String::new(),
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  let _ = app.view(); // status bar gone
}

/// A prompt submission carries its entry: the typed text when the user
/// edited the field, the page's pre-filled default otherwise (the field
/// renders that default, so Ok must submit what it shows). An empty entry
/// is still an entry; a cancel carries none. Entries are keyed by (view,
/// dialog id) and pruned once the dialog is answered.
#[test]
fn prompt_dialog_submits_its_entry() {
  use browser_core::BrowserState;
  use browser_protocol::Command;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  let prompts = [(4u64, "ada"), (5, ""), (6, ""), (7, "x")];
  for (dialog_id, default_value) in prompts {
    events_tx
      .send(browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id,
        kind: DialogKind::Prompt,
        message: "your name?".into(),
        default_value: default_value.into(),
      })
      .expect("inject event");
  }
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.shell.pending_dialogs(0).len(), prompts.len());
  let _ = app.view(); // every prompt renders its entry field

  // Unedited: the page's default rides as the entry.
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 4,
      accepted: true,
    },
  );
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision { dialog_id, text, .. } => {
      assert_eq!(dialog_id, 4);
      assert_eq!(text.as_deref(), Some("ada"));
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Edited: the typed entry replaces the default.
  send(
    &mut app,
    Message::DialogTextChanged {
      view: 0,
      dialog_id: 5,
      value: "paris".into(),
    },
  );
  assert_eq!(app.dialog_inputs.get(&(0, 5)).map(String::as_str), Some("paris"));
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 5,
      accepted: true,
    },
  );
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision { dialog_id, text, .. } => {
      assert_eq!(dialog_id, 5);
      assert_eq!(text.as_deref(), Some("paris"));
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(app.dialog_inputs.is_empty(), "the answered entry is pruned");

  // Unedited and empty: an empty entry is still an entry.
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 6,
      accepted: true,
    },
  );
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision { dialog_id, text, .. } => {
      assert_eq!(dialog_id, 6);
      assert_eq!(text.as_deref(), Some(""));
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Cancelled: no entry rides, whatever the field showed.
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 7,
      accepted: false,
    },
  );
  match command_rx.recv().expect("decision command") {
    Command::DialogDecision {
      dialog_id,
      accepted,
      text,
      ..
    } => {
      assert_eq!(dialog_id, 7);
      assert!(!accepted);
      assert_eq!(text, None);
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(app.shell.pending_dialogs(0).is_empty());
}

/// Every dialog kind renders its prompt — an alert with Ok only, a confirm
/// with Cancel and Ok, a prompt with its entry field — without panicking.
#[test]
fn every_dialog_kind_renders_its_prompt() {
  use browser_core::BrowserState;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  for (dialog_id, kind) in [
    (1u64, DialogKind::Alert),
    (2, DialogKind::Confirm),
    (3, DialogKind::Prompt),
  ] {
    events_tx
      .send(browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id,
        kind,
        message: "hello".into(),
        default_value: "default".into(),
      })
      .expect("inject event");
  }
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  assert_eq!(app.shell.pending_dialogs(0).len(), 3);
  let _ = app.view(); // every kind's prompt renders
}

/// Deciding a dialog with no tab selected is a no-op, not a panic. An entry
/// typed for a dialog the shell does not hold is inserted and pruned within
/// the same update — the map never carries orphans.
#[test]
fn decide_dialog_with_no_selection_is_ignored() {
  let mut app = App::default();
  send(
    &mut app,
    Message::DecideDialog {
      dialog_id: 1,
      accepted: true,
    },
  );
  assert!(app.shell.tab_urls().is_empty());
  assert!(app.dialog_inputs.is_empty());

  send(
    &mut app,
    Message::DialogTextChanged {
      view: 9_999,
      dialog_id: 1,
      value: "x".into(),
    },
  );
  assert!(app.dialog_inputs.is_empty(), "an orphan entry is pruned at once");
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
    Self::with_content(
      iced::widget::space::Space::new().into(),
      frame_width,
      frame_height,
      false,
    )
  }

  /// Same, with a caller-chosen content element (the capture-guard tests
  /// need one that claims events) and the engine's editable-focus report
  /// (`ime_enabled`: whether the widget offers the OS input method).
  fn with_content(content: Element<'static, Message>, frame_width: u32, frame_height: u32, ime_enabled: bool) -> Self {
    let viewport = Viewport::new(content, frame_width, frame_height, ime_enabled);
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

  /// Deliver one event, also returning the shell's final input-method state
  /// — what the widget asked the runtime to do with the OS input method.
  fn send_with_ime_state(&mut self, event: &Event) -> (Vec<Message>, iced::advanced::input_method::InputMethod) {
    let bounds = Rectangle {
      x: 0.0,
      y: 0.0,
      width: 800.0,
      height: 600.0,
    };
    let node = layout::Node::new(Size::new(800.0, 600.0));
    let layout = Layout::new(&node);
    let mut messages = Vec::new();
    let mut clipboard = iced::advanced::clipboard::Null;
    let widget: &mut dyn Widget<Message, iced::Theme, iced::Renderer> = &mut self.viewport;
    let ime_state;
    {
      let mut shell = IcedShell::new(&mut messages);
      widget.update(
        &mut self.tree,
        event,
        layout,
        mouse::Cursor::Unavailable,
        &self.renderer,
        &mut clipboard,
        &mut shell,
        &bounds,
      );
      ime_state = shell.input_method().clone();
    }
    (messages, ime_state)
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
  // A move inside the page publishes twice: the window position (for the
  // context menu's anchor) and the page-relative pointer move.
  match harness.send(&moved, Some(Point { x: 400.0, y: 300.0 })).as_slice() {
    [
      Message::PointerPosition(position),
      Message::Input(InputEvent::PointerMoved { x, y }),
    ] => {
      assert_eq!((*position, *x, *y), (Point { x: 400.0, y: 300.0 }, 800.0, 450.0));
    }
    other => panic!("unexpected move messages: {other:?}"),
  }
  // The same position again publishes only the page-relative half: the
  // anchor is unchanged, so the app need not hear about it.
  match harness.send(&moved, Some(Point { x: 400.0, y: 300.0 })).as_slice() {
    [Message::Input(InputEvent::PointerMoved { .. })] => {}
    other => panic!("a repeated position published: {other:?}"),
  }
  let over_bar = Event::Mouse(mouse::Event::CursorMoved {
    position: Point { x: 400.0, y: 30.0 },
  });
  // Over a letterbox bar the page sees nothing, but the anchor still
  // moves: a menu opened from there belongs under the cursor.
  match harness.send(&over_bar, Some(Point { x: 400.0, y: 30.0 })).as_slice() {
    [Message::PointerPosition(position)] => assert_eq!(*position, Point { x: 400.0, y: 30.0 }),
    other => panic!("unexpected bar-move messages: {other:?}"),
  }
  let outside = Event::Mouse(mouse::Event::CursorMoved {
    position: Point { x: 2000.0, y: 2000.0 },
  });
  // Outside the widget entirely: the page sees nothing, but the anchor
  // still tracks — the window position is published whatever widget the
  // cursor happens to be over.
  match harness.send(&outside, Some(Point { x: 2000.0, y: 2000.0 })).as_slice() {
    [Message::PointerPosition(position)] => assert_eq!(*position, Point { x: 2000.0, y: 2000.0 }),
    other => panic!("unexpected outside-move messages: {other:?}"),
  }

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
  let mut harness = ViewportHarness::with_content(Element::new(CaptureOnRelease), 1600, 900, false);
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
  let mut idle = ViewportHarness::with_content(Element::new(CaptureOnRelease), 1600, 900, false);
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

/// Produced text that is not a valid key string never rides the wire:
/// control characters (Enter's "\r", Backspace's "\u{8}", Tab's "\t") are
/// rejected by the keyboard-types parser, so the key's own spelling travels
/// instead — otherwise the press would arrive unparseable at the engine and
/// be dropped, leaving the page an orphaned release (the bug where Enter
/// and Backspace did nothing in a focused field).
#[test]
fn control_character_text_falls_back_to_the_key_name() {
  assert_eq!(
    key_to_protocol(&Key::Named(Named::Enter), Some("\r")).as_deref(),
    Some("Enter")
  );
  assert_eq!(
    key_to_protocol(&Key::Named(Named::Backspace), Some("\u{8}")).as_deref(),
    Some("Backspace")
  );
  assert_eq!(
    key_to_protocol(&Key::Named(Named::Tab), Some("\t")).as_deref(),
    Some("Tab")
  );
  // A control character paired with a character key also falls back to the
  // base key rather than travelling unparseable.
  assert_eq!(
    key_to_protocol(&Key::Character("a".into()), Some("\u{1}")),
    Some("a".to_string())
  );
  // Non-control multi-char text is not a key string either: fall back.
  assert_eq!(
    key_to_protocol(&Key::Character("a".into()), Some("ab")),
    Some("a".to_string())
  );
}

/// The fallback keeps press and release paired: both sides spell the key
/// the same way once control-character text is rejected.
#[test]
fn enter_press_and_release_travel_under_the_same_spelling() {
  let physical = iced::keyboard::key::Physical::Unidentified(iced::keyboard::key::NativeCode::Unidentified);
  let press = Event::Keyboard(iced::keyboard::Event::KeyPressed {
    key: Key::Named(Named::Enter),
    modified_key: Key::Named(Named::Enter),
    physical_key: physical,
    location: iced::keyboard::Location::Standard,
    modifiers: Modifiers::NONE,
    text: Some("\r".into()),
    repeat: false,
  });
  let release = Event::Keyboard(iced::keyboard::Event::KeyReleased {
    key: Key::Named(Named::Enter),
    modified_key: Key::Named(Named::Enter),
    physical_key: physical,
    location: iced::keyboard::Location::Standard,
    modifiers: Modifiers::NONE,
  });
  let press_key = match runtime_event_to_message(press, Status::Ignored, iced::window::Id::unique()) {
    Some(Message::Input(InputEvent::Key { key, pressed, .. })) => {
      assert!(pressed);
      key
    }
    other => panic!("unexpected: {other:?}"),
  };
  let release_key = match runtime_event_to_message(release, Status::Ignored, iced::window::Id::unique()) {
    Some(Message::Input(InputEvent::Key { key, pressed, .. })) => {
      assert!(!pressed);
      key
    }
    other => panic!("unexpected: {other:?}"),
  };
  assert_eq!(press_key, release_key);
  assert_eq!(press_key, "Enter");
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
  assert!(runtime_event_to_message(pressed.clone(), Status::Captured, iced::window::Id::unique()).is_none());
  // Ignored: the page gets it.
  match runtime_event_to_message(pressed, Status::Ignored, iced::window::Id::unique()) {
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
  assert!(runtime_event_to_message(moved, Status::Ignored, iced::window::Id::unique()).is_none());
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
  match runtime_event_to_message(shifted, Status::Ignored, iced::window::Id::unique()) {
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
  match runtime_event_to_message(ctrl_combo, Status::Ignored, iced::window::Id::unique()) {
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
  assert!(runtime_event_to_message(unidentified_release, Status::Ignored, iced::window::Id::unique()).is_none());

  let modifiers_only = Event::Keyboard(iced::keyboard::Event::ModifiersChanged(Modifiers::CTRL));
  assert!(runtime_event_to_message(modifiers_only, Status::Ignored, iced::window::Id::unique()).is_none());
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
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

/// Build an app wired to channels the test controls: `tabs` tabs are
/// created (ids `0 .. tabs`), and the engine reports an editable focus
/// only for the views named in `focused`. Returns the app, the shell's
/// command channel (to observe IME commands) and the engine's event
/// channel (to inject `ImeContext` focus reports).
fn ime_test_app(
  tabs: usize,
  focused: &[ViewId],
) -> (
  App,
  crossbeam_channel::Receiver<browser_protocol::Command>,
  crossbeam_channel::Sender<browser_protocol::Event>,
) {
  let mut state = browser_core::BrowserState::default();
  for _ in 0..tabs {
    state.new_tab("https://example.com".into());
  }
  for &id in focused {
    assert!(
      state.set_ime_focused(id, true),
      "the broker records the engine's focus report"
    );
  }
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  let app = App {
    shell: Shell::with_channels(state, shell_tx, events_rx),
    address: String::new(),
    selected: Some(0),
    show_settings: false,
    viewport_frame: None,
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  (app, command_rx, events_tx)
}

/// Assert the next command is an IME composition step for `id`.
fn assert_composition_command(
  rx: &crossbeam_channel::Receiver<browser_protocol::Command>,
  id: ViewId,
  state: browser_protocol::ImeCompositionState,
  text: &str,
) {
  match rx.try_recv() {
    Ok(browser_protocol::Command::InputEvent {
      id: received_id,
      event:
        InputEvent::Ime(browser_protocol::ImeEvent::Composition {
          state: got_state,
          text: got_text,
        }),
    }) => {
      assert_eq!(received_id, id);
      assert_eq!(got_state, state);
      assert_eq!(got_text, text);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Assert no further commands are pending.
fn assert_no_commands(rx: &crossbeam_channel::Receiver<browser_protocol::Command>) {
  assert!(rx.try_recv().is_err(), "an unexpected command was emitted");
}

/// Input-method events travel the uncaptured-runtime-event road like keys:
/// a captured IME session belongs to the widget that owns it, an ignored
/// one reaches the app (which decides whether it belongs to the page).
#[test]
fn input_method_events_reach_the_app_only_when_uncaptured() {
  use iced::advanced::input_method::Event as ImeSession;

  let opened = Event::InputMethod(ImeSession::Opened);
  assert!(runtime_event_to_message(opened, Status::Captured, iced::window::Id::unique()).is_none());

  match runtime_event_to_message(
    Event::InputMethod(ImeSession::Commit("a".into())),
    Status::Ignored,
    iced::window::Id::unique(),
  ) {
    Some(Message::InputMethod(ImeSession::Commit(text))) => assert_eq!(text, "a"),
    other => panic!("unexpected: {other:?}"),
  }
}

/// The full composition lifecycle: the first preedit opens a composition
/// with Servo's canonical start-then-update sequence, later preedits
/// replace it, a cleared preedit is an empty update, and a commit ends it
/// carrying its text. After the end, the next preedit starts over.
#[test]
fn ime_lifecycle_maps_onto_the_engine_seam() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[0]);

  // First preedit: start (empty initial value), then the full update.
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");
  assert!(app.ime_composing);

  // A later preedit replaces the in-flight one (the range is ignored: the
  // engine's seam carries the full text, not cursor positions).
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほんご".into(), Some(0..3))),
  );
  assert_composition_command(
    &command_rx,
    0,
    browser_protocol::ImeCompositionState::Update,
    "にほんご",
  );

  // A cleared preedit inside a composition: an empty update.
  send(&mut app, Message::InputMethod(ImeSession::Preedit(String::new(), None)));
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "");

  // A commit ends the composition carrying its text.
  send(&mut app, Message::InputMethod(ImeSession::Commit("日本語".into())));
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::End, "日本語");
  assert!(!app.ime_composing);

  // After the end, a fresh preedit starts a new composition from scratch.
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "かんじ");
  assert_no_commands(&command_rx);
}

/// A commit outside any composition commits directly — Servo accepts a
/// commit without an active composition (a candidate picked outright).
#[test]
fn commit_without_a_composition_commits_directly() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[0]);
  send(&mut app, Message::InputMethod(ImeSession::Commit("x".into())));
  match command_rx.try_recv() {
    Ok(browser_protocol::Command::InputEvent {
      id,
      event: InputEvent::Ime(browser_protocol::ImeEvent::Commit(text)),
    }) => {
      assert_eq!(id, 0);
      assert_eq!(text, "x");
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(!app.ime_composing);
}

/// A session that closes mid-composition abandons it (dismissed, not
/// committed); a close outside one has nothing to drop.
#[test]
fn a_closed_session_dismisses_an_open_composition() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[0]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  // Drain the start-then-update pair.
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");

  send(&mut app, Message::InputMethod(ImeSession::Closed));
  match command_rx.try_recv() {
    Ok(browser_protocol::Command::InputEvent {
      id,
      event: InputEvent::Ime(browser_protocol::ImeEvent::Dismissed),
    }) => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(!app.ime_composing);

  // Closed outside a composition: nothing to abandon, nothing sent.
  send(&mut app, Message::InputMethod(ImeSession::Closed));
  assert_no_commands(&command_rx);
}

/// A session reopening without a close in between starts over: the open
/// alone tells the engine nothing, and the next preedit opens a fresh
/// composition rather than updating the stale one.
#[test]
fn a_reopened_session_starts_over() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[0]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");

  send(&mut app, Message::InputMethod(ImeSession::Opened));
  assert!(!app.ime_composing);
  assert_no_commands(&command_rx);

  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "かんじ");
}

/// IME events reach the page only while the engine reports a focused
/// editable element for the selected view: without that report, preedit
/// chatter would land on a page with nothing to compose into. With no
/// selection there is no view to deliver to either — and an open
/// composition's tracking is forgotten rather than kept stale.
#[test]
fn ime_events_need_an_editable_focus_and_a_selection() {
  use iced::advanced::input_method::Event as ImeSession;

  // No editable focus reported for the tab.
  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  send(&mut app, Message::InputMethod(ImeSession::Commit("かんじ".into())));
  assert_no_commands(&command_rx);
  assert!(!app.ime_composing);

  // Focus returns, but no tab is selected: still nowhere to deliver.
  let (mut app, command_rx, _events_tx) = ime_test_app(1, &[0]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");
  app.selected = None;
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_no_commands(&command_rx);
  assert!(!app.ime_composing, "the stale composition tracking was kept");
}

/// The engine's `ImeContext` reports drive the gate: focus lost mid-
/// composition halts delivery (and resets the tracking on the next
/// event), focus regained resumes with a fresh composition.
#[test]
fn engine_ime_context_reports_drive_the_gate() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, events_tx) = ime_test_app(1, &[0]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");

  // The editable element loses focus mid-composition.
  events_tx
    .send(browser_protocol::Event::ImeContext { id: 0, focused: false })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_no_commands(&command_rx);
  assert!(!app.ime_composing, "the tracking survived a lost focus");

  // Focus returns: the next preedit starts a fresh composition.
  events_tx
    .send(browser_protocol::Event::ImeContext { id: 0, focused: true })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "かんじ");
}

/// A composition never spans tabs: switching selection forgets the
/// previous view's open composition, so a commit on the new tab commits
/// directly instead of ending a composition that belongs to another page.
#[test]
fn switching_tabs_forgets_an_open_composition() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(2, &[0, 1]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");

  send(&mut app, Message::SelectTab(1));
  assert!(!app.ime_composing);

  send(&mut app, Message::InputMethod(ImeSession::Commit("kan".into())));
  match command_rx.try_recv() {
    Ok(browser_protocol::Command::InputEvent {
      id,
      event: InputEvent::Ime(browser_protocol::ImeEvent::Commit(text)),
    }) => {
      assert_eq!(id, 1, "the commit must reach the selected tab");
      assert_eq!(text, "kan");
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Closing the selected tab forgets its composition tracking; the
/// surviving neighbour keeps receiving events (its own fresh session).
#[test]
fn closing_the_selected_tab_forgets_an_open_composition() {
  use iced::advanced::input_method::Event as ImeSession;

  let (mut app, command_rx, _events_tx) = ime_test_app(2, &[0, 1]);
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("にほん".into(), None)),
  );
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 0, browser_protocol::ImeCompositionState::Update, "にほん");

  send(&mut app, Message::CloseTab(0));
  match command_rx.try_recv() {
    Ok(browser_protocol::Command::CloseView { id }) => assert_eq!(id, 0),
    other => panic!("unexpected command after close: {other:?}"),
  }
  assert!(!app.ime_composing);
  assert_eq!(app.selected, Some(1));

  // The survivor starts its own composition fresh.
  send(
    &mut app,
    Message::InputMethod(ImeSession::Preedit("かんじ".into(), None)),
  );
  assert_composition_command(&command_rx, 1, browser_protocol::ImeCompositionState::Start, "");
  assert_composition_command(&command_rx, 1, browser_protocol::ImeCompositionState::Update, "かんじ");
}

/// The viewport offers the OS input method only while the engine reports a
/// focused editable element, and only on the redraw cadence iced honors
/// requests on: no request without focus, no request outside redraws.
#[test]
fn viewport_offers_the_input_method_only_for_a_focused_page() {
  use iced::advanced::input_method::InputMethod;

  let redraw = || Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));

  // Focus reported: the redraw asks for the input method at the widget's
  // bounds, with no overlay (the page draws its own preedit).
  let mut focused = ViewportHarness::with_content(iced::widget::space::Space::new().into(), 1600, 900, true);
  let (_, state) = focused.send_with_ime_state(&redraw());
  match state {
    InputMethod::Enabled {
      cursor,
      purpose,
      preedit,
    } => {
      assert_eq!(
        cursor,
        Rectangle {
          x: 0.0,
          y: 0.0,
          width: 800.0,
          height: 600.0
        }
      );
      assert_eq!(purpose, iced::advanced::input_method::Purpose::Normal);
      assert_eq!(preedit, None);
    }
    other => panic!("unexpected input method state: {other:?}"),
  }

  // No focus reported: the same redraw asks nothing.
  let mut unfocused = ViewportHarness::new(1600, 900);
  let (_, state) = unfocused.send_with_ime_state(&redraw());
  assert_eq!(state, InputMethod::Disabled);

  // Outside a redraw, even a focused page asks nothing: iced honors input
  // method requests only during RedrawRequested.
  let (_, state) = focused.send_with_ime_state(&left_press());
  assert_eq!(state, InputMethod::Disabled);
}

/// The context-menu panel appears for a held menu on the selected tab; a
/// selection rides as `Command::ContextMenuAction` and clears its record,
/// the close affordance rides as `Command::ContextMenuDismissed`. Both
/// messages carry the menu id as rendered, so a click drawn for a withdrawn
/// menu answers nothing.
#[test]
fn context_menu_decision_flow() {
  use browser_core::BrowserState;
  use browser_protocol::{Command, ContextMenuAction};

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 9,
      items: vec![
        browser_protocol::ContextMenuItem::Item {
          label: "Open link in new tab".into(),
          action: ContextMenuAction::OpenLinkInNewTab,
          enabled: true,
        },
        browser_protocol::ContextMenuItem::Item {
          label: "Back".into(),
          action: ContextMenuAction::GoBack,
          enabled: false,
        },
        browser_protocol::ContextMenuItem::Separator,
      ],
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);
  assert!(app.shell.pending_menu(0).is_some(), "the menu is held");
  // The overlay — not the layout tree — is what carries the panel now, so
  // this is where its presence shows up.
  assert!(app.menu_overlay().is_some(), "the overlay carries the panel");

  // A selection on an enabled entry answers the menu.
  send(
    &mut app,
    Message::ContextMenuAction {
      view: 0,
      menu_id: 9,
      action: ContextMenuAction::OpenLinkInNewTab,
    },
  );
  assert!(app.shell.pending_menu(0).is_none(), "the record is cleared");
  match command_rx.recv().expect("menu command") {
    Command::ContextMenuAction { id, menu_id, action } => {
      assert_eq!((id, menu_id), (0, 9));
      assert_eq!(action, ContextMenuAction::OpenLinkInNewTab);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // A click drawn for the answered menu is stale and changes nothing.
  send(
    &mut app,
    Message::ContextMenuAction {
      view: 0,
      menu_id: 9,
      action: ContextMenuAction::GoBack,
    },
  );
  assert!(command_rx.try_recv().is_err(), "a stale click sends nothing");
  assert!(app.menu_overlay().is_none(), "no menu held: no overlay");

  // The close affordance dismisses a fresh menu with no selection.
  events_tx
    .send(browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 10,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    })
    .expect("inject event");
  send(&mut app, Message::EngineEvents);
  send(&mut app, Message::DismissContextMenu { view: 0, menu_id: 10 });
  assert!(app.shell.pending_menu(0).is_none(), "the record is cleared");
  match command_rx.recv().expect("menu command") {
    Command::ContextMenuDismissed { id, menu_id } => assert_eq!((id, menu_id), (0, 10)),
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Answering or dismissing a context menu with no tab selected is a no-op,
/// not a panic — the same posture as the dialog and permission prompts.
#[test]
fn context_menu_messages_with_no_selection_are_ignored() {
  let mut app = App::default();
  send(
    &mut app,
    Message::ContextMenuAction {
      view: 9_999,
      menu_id: 1,
      action: browser_protocol::ContextMenuAction::GoBack,
    },
  );
  send(
    &mut app,
    Message::DismissContextMenu {
      view: 9_999,
      menu_id: 1,
    },
  );
  assert!(app.shell.tab_urls().is_empty());
}

/// The shortcut resolver matches the bound letters under the primary
/// modifier only: bare, Shift-only, Alt-only, and Logo (non-macOS) all stay
/// with the page, while Ctrl+letter — Shift or not — binds.
#[test]
fn shortcut_letters_bind_under_the_primary_modifier_only() {
  let ctrl = Modifiers::CTRL;
  assert_eq!(shortcut_for(&Key::Character("t".into()), ctrl), Some(Shortcut::NewTab));
  // Shift does not block a match (Ctrl+Shift+T binds like Ctrl+T).
  assert_eq!(
    shortcut_for(&Key::Character("t".into()), ctrl | Modifiers::SHIFT),
    Some(Shortcut::NewTab)
  );
  assert_eq!(
    shortcut_for(&Key::Character("w".into()), ctrl),
    Some(Shortcut::CloseTab)
  );
  assert_eq!(shortcut_for(&Key::Character("r".into()), ctrl), Some(Shortcut::Reload));
  // Uppercase arrivals bind the same as lowercase.
  assert_eq!(shortcut_for(&Key::Character("T".into()), ctrl), Some(Shortcut::NewTab));
  // Bare, Shift-only, Alt-only, and Logo stay with the page.
  assert_eq!(shortcut_for(&Key::Character("t".into()), Modifiers::NONE), None);
  assert_eq!(shortcut_for(&Key::Character("t".into()), Modifiers::SHIFT), None);
  assert_eq!(shortcut_for(&Key::Character("t".into()), Modifiers::ALT), None);
  assert_eq!(shortcut_for(&Key::Character("t".into()), Modifiers::LOGO), None);
  // Unbound letters stay with the page even under Ctrl.
  assert_eq!(shortcut_for(&Key::Character("f".into()), ctrl), None);
  // Digits bind 1-9; 0 is unbound.
  assert_eq!(
    shortcut_for(&Key::Character("3".into()), ctrl),
    Some(Shortcut::SelectTabByIndex(3))
  );
  assert_eq!(shortcut_for(&Key::Character("0".into()), ctrl), None);
}

/// Non-ASCII characters never bind, whatever the modifiers: accents, CJK,
/// and symbols are the page's to type. Multi-character strings bind on
/// their first character only.
#[test]
fn shortcut_letters_never_bind_non_ascii() {
  let ctrl = Modifiers::CTRL;
  assert_eq!(shortcut_for(&Key::Character("é".into()), ctrl), None);
  assert_eq!(shortcut_for(&Key::Character("日".into()), ctrl), None);
  assert_eq!(shortcut_for(&Key::Character("!".into()), ctrl), None);
  assert_eq!(shortcut_for(&Key::Character("tt".into()), ctrl), Some(Shortcut::NewTab));
  // An empty character string has nothing to bind on.
  assert_eq!(shortcut_for(&Key::Character("".into()), ctrl), None);
}

/// Tab cycles with the primary modifier: bare Tab is the page's focus
/// traversal, Shift+primary reverses direction, and Alt+Tab (the window
/// manager's own switcher) stays out of the binding set.
#[test]
fn tab_cycling_direction_follows_shift() {
  let ctrl = Modifiers::CTRL;
  assert_eq!(shortcut_for(&Key::Named(Named::Tab), ctrl), Some(Shortcut::NextTab));
  assert_eq!(
    shortcut_for(&Key::Named(Named::Tab), ctrl | Modifiers::SHIFT),
    Some(Shortcut::PreviousTab)
  );
  assert_eq!(shortcut_for(&Key::Named(Named::Tab), Modifiers::NONE), None);
  assert_eq!(shortcut_for(&Key::Named(Named::Tab), ctrl | Modifiers::ALT), None);
}

/// Alt+arrows are history steps and nothing else: the primary modifier must
/// be absent (Ctrl+Alt+arrow belongs to the page or the OS, not here), and
/// bare arrows stay with the page's scrolling.
#[test]
fn alt_arrows_step_history_without_the_primary_modifier() {
  let alt = Modifiers::ALT;
  assert_eq!(shortcut_for(&Key::Named(Named::ArrowLeft), alt), Some(Shortcut::GoBack));
  assert_eq!(
    shortcut_for(&Key::Named(Named::ArrowRight), alt),
    Some(Shortcut::GoForward)
  );
  assert_eq!(shortcut_for(&Key::Named(Named::ArrowLeft), Modifiers::NONE), None);
  assert_eq!(shortcut_for(&Key::Named(Named::ArrowLeft), alt | Modifiers::CTRL), None);
}

/// The release-side suppression pairs by identity: a release carrying a
/// binding's own key-and-modifier identity was pressed as that binding too,
/// so it never reaches the page (this covers the Linux quirk where Ctrl
/// combos arrive with their raw character). A plain letter typed with no
/// modifiers reaches the page on both sides; neither does an unbound letter
/// under any modifiers — Shift never blocks a match, so a Ctrl+Shift+letter
/// press was forwarded and its release must balance it.
#[test]
fn release_suppression_mirrors_the_press_side() {
  let ctrl = Modifiers::CTRL;
  // The same identity as a consumed press: suppressed.
  assert!(release_consumed(&Key::Character("t".into()), ctrl));
  assert!(release_consumed(&Key::Named(Named::Tab), ctrl));
  // Shift does not unbind (Ctrl+Shift+T was consumed): suppressed too.
  assert!(release_consumed(&Key::Character("t".into()), ctrl | Modifiers::SHIFT));
  // A plain letter release with nothing held rides the wire.
  assert!(!release_consumed(&Key::Character("t".into()), Modifiers::NONE));
  // An unbound letter release rides the wire even under Ctrl.
  assert!(!release_consumed(&Key::Character("f".into()), ctrl));
  // Named keys other than Tab ride the wire under any modifiers here.
  assert!(!release_consumed(&Key::Named(Named::Enter), ctrl));
}

/// A consumed shortcut never reaches the page: the press becomes
/// [`Message::Shortcut`], and its release is suppressed. An unbound key
/// still travels as page input, captured or not.
#[test]
fn consumed_shortcuts_never_reach_the_page() {
  use iced::keyboard::key::{NativeCode, Physical};
  let physical = Physical::Unidentified(NativeCode::Unidentified);
  let dispatch = |event: Event| runtime_event_to_message(event, Status::Ignored, iced::window::Id::unique());
  let press = |key: Key, modifiers: Modifiers| -> Event {
    Event::Keyboard(iced::keyboard::Event::KeyPressed {
      key: key.clone(),
      modified_key: key,
      physical_key: physical,
      location: iced::keyboard::Location::Standard,
      modifiers,
      text: None,
      repeat: false,
    })
  };
  // Ctrl+T: consumed as a shortcut.
  match dispatch(press(Key::Character("t".into()), Modifiers::CTRL)) {
    Some(Message::Shortcut(Shortcut::NewTab)) => {}
    other => panic!("unexpected: {other:?}"),
  }
  // Its release is suppressed — the page must not hear a release without
  // its press.
  let release = Event::Keyboard(iced::keyboard::Event::KeyReleased {
    key: Key::Character("t".into()),
    modified_key: Key::Character("t".into()),
    physical_key: physical,
    location: iced::keyboard::Location::Standard,
    modifiers: Modifiers::CTRL,
  });
  assert!(dispatch(release).is_none());
  // An unbound key still reaches the page.
  match dispatch(press(Key::Character("a".into()), Modifiers::NONE)) {
    Some(Message::Input(InputEvent::Key { key, pressed, .. })) => {
      assert_eq!(key, "a");
      assert!(pressed);
    }
    other => panic!("unexpected: {other:?}"),
  }
}

/// The tab-cycling shortcuts walk the strip in creation order and wrap at
/// both ends; with no valid selection, NextTab enters at the first tab and
/// PreviousTab at the last.
#[test]
fn tab_cycling_walks_the_strip_and_wraps() {
  let mut app = App::default();
  // No tabs: cycling is a no-op, not a panic.
  send(&mut app, Message::Shortcut(Shortcut::NextTab));
  send(&mut app, Message::Shortcut(Shortcut::PreviousTab));
  assert!(app.shell.tab_urls().is_empty());

  let (first, second) = open_two_tabs(&mut app);
  app.select(first);
  // Forward from the first wraps to the last.
  send(&mut app, Message::Shortcut(Shortcut::NextTab));
  assert_eq!(app.selected, Some(second));
  // Forward again wraps back to the first.
  send(&mut app, Message::Shortcut(Shortcut::NextTab));
  assert_eq!(app.selected, Some(first));
  // Backward from the first wraps to the last.
  send(&mut app, Message::Shortcut(Shortcut::PreviousTab));
  assert_eq!(app.selected, Some(second));

  // No selection (none was ever made, or the selected tab vanished): the
  // directions enter at their natural ends.
  let mut state = browser_core::BrowserState::default();
  for _ in 0..3 {
    state.new_tab("https://example.com".into());
  }
  let (_events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  let mut app = App {
    shell: Shell::with_channels(state, shell_tx, events_rx),
    address: String::new(),
    selected: None,
    show_settings: false,
    viewport_frame: None,
    tab_icons: HashMap::new(),
    synced_from: None,
    signalled: Arc::new(AtomicU8::new(0)),
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::Shortcut(Shortcut::NextTab));
  assert_eq!(app.selected, Some(0));
  let last = app.shell.tab_urls().len() - 1;
  app.selected = None;
  send(&mut app, Message::Shortcut(Shortcut::PreviousTab));
  assert_eq!(app.selected, Some(last as ViewId));
  // The stale commands never reached an engine: cycling is selection-only.
  assert_no_commands(&command_rx);
}

/// Ctrl+<digit> selects the Nth tab in strip order; an index past the end
/// selects nothing (the binding is 1-based and digits only reach 9).
#[test]
fn tab_index_shortcuts_select_by_position() {
  let mut app = App::default();
  let (first, second) = open_two_tabs(&mut app);
  // Index 2 selects the second tab; index 0 is unreachable (digits 1-9
  // only), and past-the-end selects nothing.
  send(&mut app, Message::Shortcut(Shortcut::SelectTabByIndex(2)));
  assert_eq!(app.selected, Some(second));
  send(&mut app, Message::Shortcut(Shortcut::SelectTabByIndex(1)));
  assert_eq!(app.selected, Some(first));
  let before = app.selected;
  send(&mut app, Message::Shortcut(Shortcut::SelectTabByIndex(9)));
  assert_eq!(app.selected, before);
}

/// The chrome shortcuts drive the same broker paths as their toolbar and
/// menu buttons: new tab, close tab, reload, and history steps — with no
/// selection they are no-ops, never panics.
#[test]
fn chrome_shortcuts_drive_the_broker_paths() {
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };

  // New tab opens and selects.
  send(&mut app, Message::Shortcut(Shortcut::NewTab));
  let opened = app.selected.expect("NewTab selects the new tab");
  assert_eq!(app.shell.tab_urls().len(), 2);
  assert_ne!(opened, id, "the new tab is a different view");

  // Close tab closes the selected one; the survivor keeps the selection.
  send(&mut app, Message::Shortcut(Shortcut::CloseTab));
  assert_eq!(app.shell.tab_urls().len(), 1);
  assert_eq!(app.selected, Some(id));

  // Reload and history steps reach the engine for the selected tab. The
  // two shortcuts above left their own commands (CreateView, CloseView) on
  // the channel; drain them before matching.
  send(&mut app, Message::Shortcut(Shortcut::Reload));
  let create = command_rx.recv().expect("create command");
  assert!(matches!(create, browser_protocol::Command::CreateView { .. }));
  let close = command_rx.recv().expect("close command");
  assert!(matches!(close, browser_protocol::Command::CloseView { .. }));
  match command_rx.recv().expect("reload command") {
    browser_protocol::Command::Reload { id: received } => assert_eq!(received, id),
    other => panic!("unexpected command: {other:?}"),
  }
  send(&mut app, Message::Shortcut(Shortcut::GoBack));
  match command_rx.recv().expect("back command") {
    browser_protocol::Command::GoBack { id: received } => assert_eq!(received, id),
    other => panic!("unexpected command: {other:?}"),
  }
  send(&mut app, Message::Shortcut(Shortcut::GoForward));
  match command_rx.recv().expect("forward command") {
    browser_protocol::Command::GoForward { id: received } => assert_eq!(received, id),
    other => panic!("unexpected command: {other:?}"),
  }

  // With no selection, the tab-dependent shortcuts are no-ops.
  app.selected = None;
  let tabs = app.shell.tab_urls().len();
  send(&mut app, Message::Shortcut(Shortcut::CloseTab));
  send(&mut app, Message::Shortcut(Shortcut::Reload));
  assert_eq!(app.shell.tab_urls().len(), tabs);
  assert_no_commands(&command_rx);
}

/// The placement rule: below the anchor when that side fits and has at least
/// as much room as the other, flipped upward otherwise, with both axes
/// clamped so a panel wider or taller than its space still stays in the
/// window.
#[test]
fn menu_position_prefers_below_and_clamps_into_the_window() {
  let bounds = Size::new(800.0, 600.0);
  let size = Size::new(200.0, 100.0);

  // Plenty of room below: the panel opens straight under the anchor.
  assert_eq!(
    menu_position(Point::new(100.0, 100.0), size, bounds),
    Point::new(100.0, 100.0)
  );

  // The exact boundary — the panel is precisely as tall as the space below —
  // still opens below rather than flipping on a hair's breadth.
  let edge = Size::new(800.0, 300.0);
  assert_eq!(
    menu_position(Point::new(0.0, 300.0), edge, bounds),
    Point::new(0.0, 300.0)
  );

  // Anchored on the bottom edge: it does not fit below at all, and above has
  // more room, so it opens upward.
  assert_eq!(
    menu_position(Point::new(400.0, 600.0), size, bounds),
    Point::new(400.0, 500.0)
  );

  // Less room below than above: flip upward so the panel's bottom edge meets
  // the anchor.
  assert_eq!(
    menu_position(Point::new(100.0, 500.0), size, bounds),
    Point::new(100.0, 400.0)
  );

  // Equal space on both sides favours below, matching the >= boundary.
  assert_eq!(
    menu_position(Point::new(0.0, 300.0), Size::new(100.0, 300.0), bounds),
    Point::new(0.0, 300.0)
  );

  // A panel taller than the whole window fits on neither side: it opens
  // where there was more room and then clamps to the top instead of hanging
  // off the bottom.
  let tall = Size::new(100.0, 700.0);
  assert_eq!(
    menu_position(Point::new(0.0, 500.0), tall, bounds),
    Point::new(0.0, 0.0)
  );

  // Horizontal clamp: an anchor within a panel-width of the right edge shifts
  // the panel left so its right edge meets the window's.
  assert_eq!(
    menu_position(Point::new(750.0, 100.0), size, bounds),
    Point::new(600.0, 100.0)
  );

  // A window narrower than the panel: the clamp floors at zero rather than
  // pushing the panel off the left edge.
  assert_eq!(
    menu_position(Point::new(50.0, 0.0), Size::new(900.0, 50.0), bounds),
    Point::new(0.0, 0.0)
  );

  // The top-left corner is the origin under either choice.
  assert_eq!(menu_position(Point::ORIGIN, size, bounds), Point::ORIGIN);
}

/// A pointer position the viewport publishes lands on the app, and a repeat
/// of the position it already holds changes nothing — the anchor is a
/// latest-value cache, not an event log.
#[test]
fn pointer_position_records_the_last_seen_anchor() {
  let mut app = App::default();
  assert_eq!(app.pointer, None, "no anchor before the pointer is seen");

  send(&mut app, Message::PointerPosition(Point::new(120.0, 60.0)));
  assert_eq!(app.pointer, Some(Point::new(120.0, 60.0)));

  send(&mut app, Message::PointerPosition(Point::new(120.0, 60.0)));
  assert_eq!(app.pointer, Some(Point::new(120.0, 60.0)), "a repeat is idempotent");

  send(&mut app, Message::PointerPosition(Point::new(300.0, 400.0)));
  assert_eq!(app.pointer, Some(Point::new(300.0, 400.0)));
}

/// A held menu with no pointer seen yet (the user navigated without ever
/// moving the mouse) anchors at the window centre rather than panicking.
#[test]
fn a_menu_without_a_pointer_anchors_at_the_window_centre() {
  use browser_core::BrowserState;
  use browser_protocol::ContextMenuAction;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 4,
      items: vec![browser_protocol::ContextMenuItem::Item {
        label: "Back".into(),
        action: ContextMenuAction::GoBack,
        enabled: true,
      }],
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };
  send(&mut app, Message::EngineEvents);

  let renderer = iced::Renderer::new(iced::Font::with_name("rowser-test"), 14.0_f32.into());
  let bounds = Size::new(window::SIZE.width, window::SIZE.height);
  let centre = Point::new(bounds.width / 2.0, bounds.height / 2.0);

  // The anchor is private to the overlay, so the placement it produces is
  // what to assert on: from the centre there is more room below than above,
  // so the panel opens with its top-left corner at the anchor.
  // The overlay's own anchor is what placement is built on; read it out
  // before the app is borrowed mutably again (the held element borrows the
  // app's state and cannot live across that).
  // The panel's top-left corner is where the anchor lands: assert placement
  // through the layout node, not through a concrete-type accessor that would
  // need `as_any` on the dyn Overlay.
  {
    let mut held = app.menu_overlay().expect("the menu is held");
    let node = held.as_overlay_mut().layout(&renderer, bounds);
    assert_eq!(node.bounds().position(), centre);
  }

  // Once the pointer moves, the same menu anchors there instead.
  send(&mut app, Message::PointerPosition(Point::new(50.0, 50.0)));
  {
    let mut held = app.menu_overlay().expect("still held");
    let node = held.as_overlay_mut().layout(&renderer, bounds);
    assert_eq!(node.bounds().position(), Point::new(50.0, 50.0));
  }
}

/// A cursor iced cannot locate publishes nothing at all: neither the anchor
/// nor a page-relative move can be derived from no position.
#[test]
fn an_unavailable_cursor_publishes_nothing() {
  let mut harness = ViewportHarness::new(1600, 900);
  let moved = Event::Mouse(mouse::Event::CursorMoved {
    position: Point::ORIGIN,
  });
  assert!(harness.send(&moved, None).is_empty());
}

/// The root widget hands the runtime the menu as the window's overlay — the
/// only route that reaches it — and nothing when no menu is held.
#[test]
fn the_root_widget_carries_the_menu_as_an_overlay() {
  use browser_core::BrowserState;

  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 7,
      items: vec![browser_protocol::ContextMenuItem::Separator],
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: Some(Point::new(10.0, 10.0)),
  };
  send(&mut app, Message::EngineEvents);

  let renderer = iced::Renderer::new(iced::Font::with_name("rowser-test"), 14.0_f32.into());
  let bounds = Rectangle {
    x: 0.0,
    y: 0.0,
    width: window::SIZE.width,
    height: window::SIZE.height,
  };
  let node = layout::Node::new(Size::new(bounds.width, bounds.height));
  let layout = Layout::new(&node);

  let mut root = Root::new(app.view(), app.menu_overlay());
  {
    let mut tree = Tree::empty();
    let mut overlay = root
      .overlay(&mut tree, layout, &renderer, &bounds, Vector::ZERO)
      .expect("a held menu becomes the window's overlay");
    // Laying it out against the window bounds places the panel at the
    // anchor: x is clamped only when the anchor is near the right edge.
    let node = overlay
      .as_overlay_mut()
      .layout(&renderer, Size::new(bounds.width, bounds.height));
    assert_eq!(node.bounds().position(), Point::new(10.0, 10.0));
  }

  // With no menu held the root contributes no overlay at all. The first
  // root's borrow of the app ends here so `send` can take the app again.
  drop(root);
  send(&mut app, Message::DismissContextMenu { view: 0, menu_id: 7 });
  let mut root = Root::new(app.view(), app.menu_overlay());
  let mut tree = Tree::empty();
  assert!(
    root
      .overlay(&mut tree, layout, &renderer, &bounds, Vector::ZERO)
      .is_none()
  );
}

/// A window resize tells every open view the new bounds and remembers the
/// size for tabs opened from now on. The engine's rendering context is
/// created at a fixed size; without this, resizing the window would leave
/// frames at the old size and the viewport's `Contain` fit would letterbox
/// them. The clamp keeps the engine from seeing a refused resize.
#[test]
fn window_resize_resizes_every_view_and_remembers_the_size() {
  use browser_core::BrowserState;
  use browser_protocol::Command;

  let mut state = BrowserState::default();
  state.new_tab("https://first.example".into());
  state.new_tab("https://second.example".into());
  let (_events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };

  send(&mut app, Message::WindowResized(Size::new(800.0, 600.0)));

  // Every open view got a resize command with the new bounds.
  for expected_id in [0u64, 1] {
    match command_rx.recv().expect("resize command") {
      Command::Resize { id, bounds } => {
        assert_eq!(id, expected_id);
        assert_eq!((bounds.width, bounds.height), (800, 600));
      }
      other => panic!("unexpected command: {other:?}"),
    }
  }

  // A tab opened from now on starts at the remembered size, not the
  // compile-time default.
  let id = app.shell.open_tab("https://third.example").expect("opens");
  match command_rx.recv().expect("create command") {
    Command::CreateView { bounds, .. } => assert_eq!((bounds.width, bounds.height), (800, 600)),
    other => panic!("unexpected command: {other:?}"),
  }
  let _ = id;
}

/// A degenerate size is clamped into the protocol's accepted range rather
/// than dropped: a zero-width window still remembers a usable size, and an
/// absurd one is capped at the maximum, so the engine never sees a refused
/// resize.
#[test]
fn window_resize_clamps_degenerate_sizes() {
  use browser_core::BrowserState;

  let mut state = BrowserState::default();
  state.new_tab("https://first.example".into());
  let (_events_tx, events_rx) = crossbeam_channel::unbounded();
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
    dialog_inputs: HashMap::new(),
    ime_composing: false,
    pointer: None,
  };

  // A zero width is clamped to 1 before remembering.
  send(&mut app, Message::WindowResized(Size::new(0.0, 400.0)));
  assert_eq!(app.shell.last_view_size(), Some((1, 400)));

  // An absurd size is clamped to the protocol's maximum.
  send(&mut app, Message::WindowResized(Size::new(1e9, 1e9)));
  assert_eq!(
    app.shell.last_view_size(),
    Some((browser_protocol::MAX_DIMENSION, browser_protocol::MAX_DIMENSION))
  );
}

/// With no tab selected a resize still remembers the size (there are no
/// views to resize, but the next tab opened should start at it).
#[test]
fn window_resize_with_no_tabs_remembers_the_size() {
  let mut app = App::default();
  send(&mut app, Message::WindowResized(Size::new(1024.0, 768.0)));
  assert_eq!(app.shell.last_view_size(), Some((1024, 768)));
}
