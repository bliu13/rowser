use super::*;

/// Injected events + a command sink, mirroring shell-iced's harness: the
/// console must behave identically over hand-made events. `events_tx` is
/// returned so a test can keep (or drop) the engine side at will — an
/// abandoned sender is what trips the disconnect latch, and a test that
/// does not hold it would latch spuriously after its first pump.
fn harness(
  state: BrowserState,
  events: Vec<browser_protocol::Event>,
) -> (ConsoleShell, Receiver<Command>, Sender<browser_protocol::Event>) {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, command_rx) = crossbeam_channel::unbounded();
  for ev in events {
    events_tx.send(ev).expect("inject event");
  }
  let shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  (shell, command_rx, events_tx)
}

/// One known tab (id 0), the harness's baseline state.
fn seeded_state() -> BrowserState {
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  state
}

/// The vertical slice on the console side: engine events update the tab
/// and the REPL-visible state follows.
#[test]
fn pump_applies_url_and_title_for_known_tabs() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::UrlChanged {
        id: 0,
        url: "https://moved.example".into(),
      },
      browser_protocol::Event::TitleChanged {
        id: 0,
        title: "Moved".into(),
      },
    ],
  );
  shell.pump_events();
  let tab = shell.tab(0).expect("tab");
  assert_eq!(tab.url, "https://moved.example");
  assert_eq!(tab.title, "Moved");
}

/// The minor signals ride the same path: status text lands on the tab for
/// the `tabs` listing, and the fullscreen bit is recorded in broker state.
#[test]
fn pump_records_minor_signals_for_known_tabs() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::StatusTextChanged {
        id: 0,
        text: "https://moved.example/".into(),
      },
      browser_protocol::Event::FullscreenChanged {
        id: 0,
        fullscreen: true,
      },
    ],
  );
  shell.pump_events();
  let tab = shell.tab(0).expect("tab");
  assert_eq!(tab.status_text, "https://moved.example/");
  assert!(tab.fullscreen);

  // Both signals also carry the rest state: an emptied status and leaving
  // fullscreen must apply like any other update.
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::StatusTextChanged {
        id: 0,
        text: String::new(),
      },
      browser_protocol::Event::FullscreenChanged {
        id: 0,
        fullscreen: false,
      },
    ],
  );
  shell.pump_events();
  let tab = shell.tab(0).expect("tab");
  assert!(tab.status_text.is_empty());
  assert!(!tab.fullscreen);
}

/// The pump must not drop load-state events on the floor: mapping states to
/// outcomes is browser-core's policy (pinned by its own tests), but broker
/// state has to learn how each load ended — a dropped event would leave the
/// tab reporting a load that already finished.
#[test]
fn pump_records_load_state_for_known_tabs() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::LoadState {
      id: 0,
      state: browser_protocol::LoadState::Complete,
    }],
  );
  shell.pump_events();
  assert_eq!(shell.tab(0).expect("tab").load, browser_core::LoadOutcome::Ready);
}

/// Opening a tab registers it and forwards `CreateView` with the default
/// bounds — the same command the windowed shell sends.
#[test]
fn open_tab_registers_the_tab_and_forwards_create_view() {
  let (mut shell, commands, _events_tx) = harness(BrowserState::default(), vec![]);
  let id = shell.open_tab("https://target.example").expect("navigable URL opens");
  match commands.recv().expect("command") {
    Command::CreateView {
      id: cmd_id,
      url,
      bounds,
    } => {
      assert_eq!(cmd_id, id);
      assert_eq!(url, "https://target.example");
      assert!(bounds.is_valid());
      assert_eq!(
        (bounds.width, bounds.height),
        (
          browser_protocol::DEFAULT_VIEW_WIDTH,
          browser_protocol::DEFAULT_VIEW_HEIGHT
        )
      );
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert_eq!(shell.tab_urls(), vec![(id, "https://target.example".to_string())]);
}

/// Hostile events are dropped without touching state or crashing: an id
/// the broker never gave, and an oversized payload under strict
/// validation.
#[test]
fn hostile_events_are_dropped() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::UrlChanged {
        id: 9_999,
        url: "https://evil.example".into(),
      },
      browser_protocol::Event::UrlChanged {
        id: 0,
        url: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
      },
      browser_protocol::Event::StatusTextChanged {
        id: 9_999,
        text: "https://evil.example/".into(),
      },
      browser_protocol::Event::StatusTextChanged {
        id: 0,
        text: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
      },
      browser_protocol::Event::FullscreenChanged {
        id: 9_999,
        fullscreen: true,
      },
    ],
  );
  shell.pump_events();
  let tab = shell.tab(0).expect("tab");
  assert_eq!(tab.url, "https://known.example", "hostile event applied");
  assert!(tab.status_text.is_empty(), "hostile status text applied");
  assert!(!tab.fullscreen, "hostile fullscreen event applied");
}

/// A dead engine (its command receiver gone) must not swallow commands in
/// silence: the drop is latched so the binary can report it on stdout —
/// this crate's binary installs no logging backend where `send_command`'s
/// warning would otherwise go. Broker state still updates (the tab exists
/// whether or not the engine can render it).
#[test]
fn dropped_commands_are_latched_for_the_binary_to_report() {
  let (mut shell, commands, _events_tx) = harness(BrowserState::default(), vec![]);
  assert!(!shell.take_command_drops());
  drop(commands); // the engine side is gone: every send now fails
  let id = shell
    .open_tab("https://target.example")
    .expect("the tab still registers");
  assert!(shell.has_tab(id), "broker state must survive a dropped command");
  assert!(shell.take_command_drops(), "the dropped command must be latched");
  assert!(!shell.take_command_drops(), "the latch clears after draining");
}

/// A content-process crash must not be silent on the console either: it is
/// recorded in arrival order so the binary can report it on stdout (this
/// crate's binary installs no logging backend), and the tab's load outcome
/// records the crash in broker state. The tab survives — it stays listed
/// until the user closes or reopens it.
#[test]
fn crashes_are_recorded_for_the_binary_to_report() {
  let (mut shell, _commands, _events_tx) = harness(seeded_state(), vec![browser_protocol::Event::Crashed { id: 0 }]);
  assert!(shell.take_crashed_tabs().is_empty());
  shell.pump_events();
  assert_eq!(shell.take_crashed_tabs(), vec![0]);
  assert!(shell.take_crashed_tabs().is_empty(), "the record clears after draining");
  assert!(shell.has_tab(0), "a crash must not close the tab");
  assert_eq!(
    shell.tab(0).expect("tab").load,
    browser_core::LoadOutcome::Crashed,
    "broker state records the crash"
  );
}

/// Page console output must not vanish in the console shell either: it is
/// recorded on the tab's bounded ring AND buffered in arrival order so the
/// binary can report it on stdout (this crate's binary installs no logging
/// backend). Each message reaches stdout exactly once — the buffer clears
/// on drain, like every other stdout report here.
#[test]
fn console_messages_are_buffered_for_the_binary_to_report() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::ConsoleMessage {
        id: 0,
        level: browser_protocol::ConsoleLevel::Error,
        text: "boom".into(),
      },
      browser_protocol::Event::ConsoleMessage {
        id: 0,
        level: browser_protocol::ConsoleLevel::Log,
        text: "hello".into(),
      },
    ],
  );
  assert!(shell.take_console_messages().is_empty());
  shell.pump_events();
  let drained = shell.take_console_messages();
  assert_eq!(drained.len(), 2, "arrival order is preserved");
  assert_eq!(drained[0].0, 0);
  assert_eq!(drained[0].1.level, browser_protocol::ConsoleLevel::Error);
  assert_eq!(drained[0].1.text, "boom");
  assert_eq!(drained[1].1.level, browser_protocol::ConsoleLevel::Log);
  assert_eq!(drained[1].1.text, "hello");
  assert!(
    shell.take_console_messages().is_empty(),
    "the buffer clears after draining"
  );

  // The broker's ring records the same messages for state readers.
  let tab = shell.tab(0).expect("tab");
  assert_eq!(
    tab.console.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
    vec!["boom", "hello"]
  );
}

/// Console output for an unknown view dies in validation — the boundary
/// that stops content impersonating a tab it was not given — so it reaches
/// neither stdout nor the ring.
#[test]
fn console_messages_for_unknown_views_never_reach_stdout() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ConsoleMessage {
      id: 9_999,
      level: browser_protocol::ConsoleLevel::Error,
      text: "orphan".into(),
    }],
  );
  shell.pump_events();
  assert!(shell.take_console_messages().is_empty());
}

/// The stdout line shape is pinned: `[tab <id>] console.<level>: <text>`,
/// with the level spelled as the `console.*` method name that produced it.
/// A renamed level or rebracketed shape would change what the user sees,
/// so every level's spelling is pinned here.
#[test]
fn console_message_format_is_pinned() {
  let all = [
    (browser_protocol::ConsoleLevel::Log, "log"),
    (browser_protocol::ConsoleLevel::Debug, "debug"),
    (browser_protocol::ConsoleLevel::Info, "info"),
    (browser_protocol::ConsoleLevel::Warn, "warn"),
    (browser_protocol::ConsoleLevel::Error, "error"),
    (browser_protocol::ConsoleLevel::Trace, "trace"),
    (browser_protocol::ConsoleLevel::Dir, "dir"),
    (browser_protocol::ConsoleLevel::Table, "table"),
  ];
  for (level, name) in all {
    let entry = browser_core::ConsoleEntry {
      level,
      text: "boom".into(),
    };
    assert_eq!(
      format_console_message(3, &entry),
      format!("[tab 3] console.{name}: boom")
    );
  }
}

/// Dialog requests are held on the broker in arrival order AND their
/// arrival buffered for the binary's stdout report: the page's script stays
/// blocked until a dialog is answered, so an unreported arrival would read
/// as a frozen tab. Each report reaches stdout exactly once — the buffer
/// clears on drain, like every other report here. Only view id and kind ride
/// the buffer; the dialog's text does not.
#[test]
fn dialog_requests_are_held_and_reported_for_the_binary() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 7,
        kind: browser_protocol::DialogKind::Alert,
        message: "hello".into(),
        default_value: String::new(),
      },
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 8,
        kind: browser_protocol::DialogKind::Prompt,
        message: "your name?".into(),
        default_value: "ada".into(),
      },
    ],
  );
  assert!(shell.take_dialog_reports().is_empty());
  shell.pump_events();
  let reports = shell.take_dialog_reports();
  assert_eq!(
    reports,
    vec![
      (0, browser_protocol::DialogKind::Alert),
      (0, browser_protocol::DialogKind::Prompt),
    ],
    "arrival order is preserved"
  );
  assert!(
    shell.take_dialog_reports().is_empty(),
    "the buffer clears after draining"
  );

  // The broker holds both records in arrival order, with the engine-assigned
  // ids and the content text intact for the prompt to render.
  let held = shell.pending_dialogs(0);
  assert_eq!(held.len(), 2);
  assert_eq!(held[0].dialog_id, 7);
  assert_eq!(held[0].kind, browser_protocol::DialogKind::Alert);
  assert_eq!(held[0].message, "hello");
  assert_eq!(held[1].dialog_id, 8);
  assert_eq!(held[1].default_value, "ada");
}

/// A dialog request naming an unknown view dies in validation — the boundary
/// that stops content impersonating a tab it was not given — so it is held
/// nowhere and reported nowhere.
#[test]
fn dialog_requests_for_unknown_views_are_never_held_or_reported() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::DialogRequested {
      id: 9_999,
      dialog_id: 1,
      kind: browser_protocol::DialogKind::Confirm,
      message: "orphan".into(),
      default_value: String::new(),
    }],
  );
  shell.pump_events();
  assert!(shell.take_dialog_reports().is_empty());
  assert!(shell.pending_dialogs(9_999).is_empty());
}

/// A decision rides the wire only when it is valid for the dialog's kind and
/// its text is bounded; every refusal leaves the record held (the page stays
/// blocked, correctly, until a correctable answer arrives). Stale ids, spent
/// records, and unknown tabs change nothing. This is the shell-level mechanics
/// test; the kind rule's branch table is pinned in `browser-protocol`.
#[test]
fn dialog_decisions_ride_the_wire_only_when_valid() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 1,
        kind: browser_protocol::DialogKind::Alert,
        message: "a".into(),
        default_value: String::new(),
      },
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 2,
        kind: browser_protocol::DialogKind::Confirm,
        message: "b".into(),
        default_value: String::new(),
      },
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 3,
        kind: browser_protocol::DialogKind::Prompt,
        message: "c".into(),
        default_value: String::new(),
      },
    ],
  );
  shell.pump_events();

  // An alert acknowledges: accepted, no text.
  assert!(shell.resolve_dialog(0, 1, true, None));
  match commands.try_recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!((id, dialog_id), (0, 1));
      assert!(accepted);
      assert_eq!(text, None);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // The spent id is stale: nothing held under it, nothing sent.
  assert!(!shell.resolve_dialog(0, 1, true, None));
  assert!(commands.try_recv().is_err(), "a stale decision sends nothing");

  // A confirm cancels: the choice rides with no text.
  assert!(shell.resolve_dialog(0, 2, false, None));
  match commands.try_recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!((id, dialog_id), (0, 2));
      assert!(!accepted);
      assert_eq!(text, None);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // A prompt accept without text is refused — fail-closed, never fabricated
  // — and the dialog stays held.
  assert!(!shell.resolve_dialog(0, 3, true, None));
  assert!(commands.try_recv().is_err(), "a refusal sends nothing");
  assert_eq!(shell.pending_dialogs(0).len(), 1, "the prompt is still held");

  // Over-long text is refused rather than clamped — same posture as the
  // credential cap.
  let long = "x".repeat(browser_protocol::MAX_PROMPT_TEXT_LEN + 1);
  assert!(!shell.resolve_dialog(0, 3, true, Some(long)));
  assert!(commands.try_recv().is_err(), "a refusal sends nothing");
  assert_eq!(shell.pending_dialogs(0).len(), 1, "the prompt is still held");

  // The bounded entry rides the wire verbatim.
  assert!(shell.resolve_dialog(0, 3, true, Some("ada".into())));
  match commands.try_recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!(id, 0);
      assert_eq!(dialog_id, 3);
      assert!(accepted);
      assert_eq!(text.as_deref(), Some("ada"));
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // An unknown tab holds nothing to decide.
  assert!(!shell.resolve_dialog(9_999, 1, true, None));
  assert!(commands.try_recv().is_err(), "an unknown tab sends nothing");
}

/// The dismissal notice forgets the record without touching the wire: the
/// engine's drop semantics already resolved the dialog (alert →
/// acknowledged, confirm/prompt → cancelled), so there is nothing left to
/// answer. A late decision for the forgotten id finds nothing held.
#[test]
fn dialog_dismissal_forgets_the_record_without_a_command() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::DialogRequested {
        id: 0,
        dialog_id: 5,
        kind: browser_protocol::DialogKind::Confirm,
        message: "sure?".into(),
        default_value: String::new(),
      },
      browser_protocol::Event::DialogDismissed { id: 0, dialog_id: 5 },
    ],
  );
  shell.pump_events();
  assert!(shell.pending_dialogs(0).is_empty());
  assert!(commands.try_recv().is_err(), "a dismissal carries no decision");
  // A late decision for the dismissed id is stale.
  assert!(!shell.resolve_dialog(0, 5, true, None));
  assert!(commands.try_recv().is_err());
}

/// The stdout line shape is pinned: `[tab <id>] content raised a {kind}
/// dialog; ...`, with the kind spelled as the DOM method that raised it. The
/// line names no dialog text — that belongs to the `pending` listing where
/// the user decides it.
#[test]
fn dialog_report_format_is_pinned() {
  let all = [
    (browser_protocol::DialogKind::Alert, "alert"),
    (browser_protocol::DialogKind::Confirm, "confirm"),
    (browser_protocol::DialogKind::Prompt, "prompt"),
  ];
  for (kind, name) in all {
    assert_eq!(
      format_dialog_report(3, kind),
      format!("[tab 3] content raised a {name} dialog; the page is blocked until it is answered (see `pending 3`)")
    );
  }
}

/// Page notifications must not vanish in the console shell either: they are
/// the page's message to the user, so each is buffered in arrival order for
/// the binary's stdout report. Each notice reaches stdout exactly once —
/// the buffer clears on drain, like every other stdout report here.
#[test]
fn notifications_are_buffered_for_the_binary_to_report() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id: 1,
        title: "first".into(),
        body: "body one".into(),
      },
      browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id: 2,
        title: "second".into(),
        body: String::new(),
      },
    ],
  );
  assert!(shell.take_notifications().is_empty());
  shell.pump_events();
  let drained = shell.take_notifications();
  assert_eq!(drained.len(), 2, "arrival order is preserved");
  assert_eq!(drained[0], (0, 1, "first".to_string(), "body one".to_string()));
  // An empty body is legitimate content and rides verbatim.
  assert_eq!(drained[1], (0, 2, "second".to_string(), String::new()));
  assert!(
    shell.take_notifications().is_empty(),
    "the buffer clears after draining"
  );
}

/// Notification edge cases die in validation — the boundary that stops
/// content impersonating a tab it was not given, and the ceiling that keeps
/// a loop-minting page's memory bounded — so only the valid notice reaches
/// stdout.
#[test]
fn notifications_are_validated_before_they_reach_stdout() {
  let oversized = "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize);
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![
      // Unknown view: dropped whatever the payload.
      browser_protocol::Event::NotificationRequested {
        id: 9_999,
        notification_id: 1,
        title: "orphan".into(),
        body: String::new(),
      },
      // Oversized title for a known view: dropped.
      browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id: 2,
        title: oversized.clone(),
        body: String::new(),
      },
      // Oversized body for a known view: dropped.
      browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id: 3,
        title: String::new(),
        body: oversized,
      },
      // The valid one survives.
      browser_protocol::Event::NotificationRequested {
        id: 0,
        notification_id: 4,
        title: "fine".into(),
        body: "bounds checked".into(),
      },
    ],
  );
  shell.pump_events();
  let drained = shell.take_notifications();
  assert_eq!(drained.len(), 1, "only the valid notice survives validation");
  assert_eq!(drained[0], (0, 4, "fine".to_string(), "bounds checked".to_string()));
}

/// The stdout line shape is pinned: `[tab <id>] notification <notification
/// id>: <title> — <body>`, em dash between title and body. Empty strings are
/// legitimate content and ride verbatim.
#[test]
fn notification_format_is_pinned() {
  assert_eq!(
    format_notification(3, 7, "update available", "restart to finish"),
    "[tab 3] notification 7: update available — restart to finish"
  );
  assert_eq!(format_notification(0, 1, "", ""), "[tab 0] notification 1:  — ");
}

/// Operations on unknown tabs are refused everywhere with no command on
/// the wire: the REPL must be able to report "no such tab" rather than
/// guess from silence.
#[test]
fn operations_on_unknown_tabs_send_nothing() {
  let (mut shell, commands, _events_tx) = harness(seeded_state(), vec![]);
  assert!(!shell.has_tab(9_999));
  assert!(!shell.navigate(9_999, "https://evil.example"));
  assert!(!shell.go_back(9_999));
  assert!(!shell.go_forward(9_999));
  assert!(!shell.close_tab(9_999));
  assert!(commands.try_recv().is_err());
}

/// A refused URL opens nothing and navigates nothing: no tab, no command —
/// the engine never learns of the attempt (the same fail-closed rule the
/// windowed shell's address bar follows).
#[test]
fn non_navigable_urls_are_refused() {
  for url in [
    "file:///etc/passwd",
    "data:text/html,<script>alert(1)</script>",
    "javascript:alert(1)",
    "about:config",
    "not a url",
    "",
  ] {
    let (mut shell, commands, _events_tx) = harness(seeded_state(), vec![]);
    assert!(shell.open_tab(url).is_none(), "{url:?} must not open a tab");
    assert!(!shell.navigate(0, url), "{url:?} must not navigate");
    assert_eq!(
      shell.tab_urls(),
      vec![(0, "https://known.example".to_string())],
      "no tab added for {url:?}"
    );
    assert!(commands.try_recv().is_err(), "no command for {url:?}");
  }
}

/// Brokered permissions (the default): a request waits for the user;
/// deciding "allow" records the grant and notifies content over the same
/// seam — content never self-grants.
#[test]
fn allowed_permission_is_recorded_and_notified() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Camera,
    }],
  );
  shell.pump_events();
  assert_eq!(shell.pending_permissions(0), vec![browser_protocol::Permission::Camera]);
  assert!(!shell.has_permission(0, &browser_protocol::Permission::Camera));

  assert!(shell.decide_permission(0, browser_protocol::Permission::Camera, true));
  assert!(shell.pending_permissions(0).is_empty());
  assert!(shell.has_permission(0, &browser_protocol::Permission::Camera));
  match commands.recv().expect("grant command") {
    Command::GrantPermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Camera);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// A denial is notified as `RevokePermission` so content can observe the
/// outcome; nothing is recorded as granted. A decision for something no
/// longer pending is stale: it changes nothing and sends nothing.
#[test]
fn denied_permission_notifies_without_granting() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Microphone,
    }],
  );
  shell.pump_events();
  assert!(shell.decide_permission(0, browser_protocol::Permission::Microphone, false));
  assert!(!shell.has_permission(0, &browser_protocol::Permission::Microphone));
  match commands.recv().expect("revoke command") {
    Command::RevokePermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Microphone);
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(!shell.decide_permission(0, browser_protocol::Permission::Microphone, true));
  assert!(commands.try_recv().is_err());
}

/// With brokering off (the declared downgrade), a request is granted
/// directly at pump time and notified without a prompt.
#[test]
fn unbrokered_permission_requests_grant_immediately() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: browser_protocol::Permission::Geolocation,
    }],
  );
  shell.set_feature(browser_config::keys::BROKERED_PERMISSIONS, false);
  shell.pump_events();
  assert!(shell.has_permission(0, &browser_protocol::Permission::Geolocation));
  assert!(shell.pending_permissions(0).is_empty());
  match commands.recv().expect("grant command") {
    Command::GrantPermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Geolocation);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// A dead engine (its event sender dropped) is reported once and latches:
/// the pump keeps working, and the REPL can surface `engine_gone()` at
/// the prompt instead of silently frozen state.
#[test]
fn engine_disconnect_latches() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, _commands) = crossbeam_channel::unbounded();
  let mut shell = ConsoleShell::with_channels(BrowserState::default(), to_engine_tx, events_rx);
  assert!(!shell.engine_gone());
  drop(events_tx); // the engine is gone: nothing more will ever arrive
  shell.pump_events();
  assert!(shell.engine_gone());
  // The latch holds: further pumps change nothing and do not panic.
  shell.pump_events();
  assert!(shell.engine_gone());
}

#[test]
fn default_matches_new() {
  let a = ConsoleShell::default();
  let b = ConsoleShell::new();
  assert_eq!(a.spawn_mode(), b.spawn_mode());
  assert_eq!(a.feature_rows().len(), b.feature_rows().len());
}

/// The console keeps the windowed shell's shutdown contract (the
/// duplication pair exists to catch drift — lifecycle included): shutdown
/// signals by closing the command channel, and is idempotent.
#[test]
fn shutdown_closes_the_command_channel_and_is_idempotent() {
  let (mut shell, command_rx, _events_tx) = harness(seeded_state(), vec![]);
  shell.shutdown();
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
  shell.shutdown();
}

/// After shutdown no engine exists to reach: commands sent afterwards are
/// dropped by design — and unlike a delivery failure, a deliberate
/// end-of-session drop is not a fault for `take_command_drops` to report.
#[test]
fn commands_after_shutdown_reach_no_engine() {
  let (mut shell, command_rx, _events_tx) = harness(seeded_state(), vec![]);
  shell.shutdown();
  shell.open_tab("https://example.com").expect("navigable URL opens");
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
  assert!(!shell.take_command_drops());
}

/// Dropping the shell signals the engine exactly as `shutdown` does: the
/// REPL owns the shell for the whole session, and its drop must end the
/// session without explicit wiring.
#[test]
fn dropping_the_shell_signals_the_engine() {
  let (shell, command_rx, _events_tx) = harness(seeded_state(), vec![]);
  drop(shell);
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
}

/// The production constructor owns a live worker thread; shutdown must
/// wait for its teardown ack (bounded) and join it — the join is what keeps
/// the engine's teardown inside this process. Channel-injected shells never
/// carry a worker, so this is the only test that exercises the bounded-join
/// branch: a running stub worker must ack and join promptly rather than
/// deadlock or panic.
#[test]
fn shutdown_joins_a_live_worker() {
  let mut shell = ConsoleShell::new();
  shell.open_tab("https://example.com").expect("navigable URL opens");
  shell.shutdown();
}

/// A menu content opened is held on the tab and its arrival buffered for the
/// binary's stdout report: the menu asks for a selection or a dismissal, so
/// silence would leave it invisible. The buffer carries ids and the item
/// count — never the labels — and clears on drain so each report reaches
/// stdout exactly once.
#[test]
fn menu_arrivals_are_held_and_buffered_for_the_binary() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 7,
      items: vec![
        browser_protocol::ContextMenuItem::Item {
          label: "Open link in new tab".into(),
          action: browser_protocol::ContextMenuAction::OpenLinkInNewTab,
          enabled: true,
        },
        browser_protocol::ContextMenuItem::Separator,
      ],
    }],
  );
  shell.pump_events();

  let menu = shell.pending_menu(0).expect("menu held");
  assert_eq!(menu.menu_id, 7);
  assert_eq!(menu.items.len(), 2);

  assert_eq!(shell.take_menu_reports(), vec![(0, 7, 2)]);
  assert!(shell.take_menu_reports().is_empty(), "the drain clears the buffer");
}

/// A menu for a view this broker never issued is dropped by validation: it
/// reaches neither the tab nor the stdout report.
#[test]
fn menu_arrivals_for_unknown_views_are_never_held_or_reported() {
  let (mut shell, _commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ContextMenuOpened {
      id: 9_999,
      menu_id: 1,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    }],
  );
  shell.pump_events();
  assert!(shell.pending_menu(9_999).is_none());
  assert!(shell.take_menu_reports().is_empty());
}

/// The answer rides the wire in exactly one shape per choice: a selection is
/// `ContextMenuAction`, a dismissal (no selection) is
/// `ContextMenuDismissed`. Only a held menu answers — a spent id, another
/// tab's menu, and a newer menu's stale id all change nothing.
#[test]
fn menu_answers_ride_the_wire_only_for_held_menus() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 3,
      items: vec![browser_protocol::ContextMenuItem::Item {
        label: "Back".into(),
        action: browser_protocol::ContextMenuAction::GoBack,
        enabled: true,
      }],
    }],
  );
  shell.pump_events();

  // A selection: the action rides with the ids.
  assert!(shell.resolve_menu(0, 3, Some(browser_protocol::ContextMenuAction::Reload)));
  match commands.try_recv().expect("menu command") {
    Command::ContextMenuAction { id, menu_id, action } => {
      assert_eq!((id, menu_id), (0, 3));
      assert_eq!(action, browser_protocol::ContextMenuAction::Reload);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // The spent id is stale: nothing held under it, nothing sent.
  assert!(!shell.resolve_menu(0, 3, Some(browser_protocol::ContextMenuAction::GoBack)));
  assert!(commands.try_recv().is_err(), "a stale answer sends nothing");

  // A fresh menu takes a dismissal — `None` rides as the dismissal command.
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 4,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    }],
  );
  shell.pump_events();
  assert!(shell.resolve_menu(0, 4, None));
  match commands.try_recv().expect("menu command") {
    Command::ContextMenuDismissed { id, menu_id } => assert_eq!((id, menu_id), (0, 4)),
    other => panic!("unexpected command: {other:?}"),
  }

  // An answer naming a different menu id is stale even though a menu is held.
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 5,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    }],
  );
  shell.pump_events();
  assert!(!shell.resolve_menu(0, 99, None));
  assert!(commands.try_recv().is_err(), "a mismatched id sends nothing");

  // An unknown tab holds nothing to answer.
  assert!(!shell.resolve_menu(9_999, 1, None));
  assert!(commands.try_recv().is_err(), "an unknown tab sends nothing");
}

/// The engine's withdrawal forgets the record without touching the wire: its
/// drop semantics already resolved the menu ("no selection"), so there is
/// nothing left to answer. A late answer for the dismissed id finds nothing
/// held, and a dismissal notice for an unknown view changes nothing.
#[test]
fn menu_withdrawal_forgets_the_record_without_a_command() {
  let (mut shell, commands, _events_tx) = harness(
    seeded_state(),
    vec![
      browser_protocol::Event::ContextMenuOpened {
        id: 0,
        menu_id: 6,
        items: vec![browser_protocol::ContextMenuItem::Separator],
      },
      browser_protocol::Event::ContextMenuDismissed { id: 0, menu_id: 6 },
      // The same notice again for a view this broker never issued.
      browser_protocol::Event::ContextMenuDismissed { id: 9_999, menu_id: 1 },
    ],
  );
  shell.pump_events();
  assert!(shell.pending_menu(0).is_none());
  assert!(commands.try_recv().is_err(), "a withdrawal carries no answer");
  // A late answer for the withdrawn id is stale.
  assert!(!shell.resolve_menu(0, 6, Some(browser_protocol::ContextMenuAction::GoBack)));
  assert!(commands.try_recv().is_err());
}

/// The stdout line shape is pinned: `[tab <id>] content opened context menu
/// <menu id> (<n> items); ...`. The ids and the count ride the line; the
/// labels never do — they belong to `pending <id>` where the user reads them.
#[test]
fn menu_report_format_is_pinned() {
  assert_eq!(
    format_menu_report(3, 7, 2),
    "[tab 3] content opened context menu 7 (2 items); answer with `menu 3 <action>` or dismiss it (see `pending 3`)"
  );
  assert_eq!(
    format_menu_report(0, 1, 0),
    "[tab 0] content opened context menu 1 (0 items); answer with `menu 0 <action>` or dismiss it (see `pending 0`)"
  );
}
