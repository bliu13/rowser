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
      browser_protocol::Event::ImeUpdate {
        id: 0,
        text: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
      },
    ],
  );
  shell.pump_events();
  let tab = shell.tab(0).expect("tab");
  assert_eq!(tab.url, "https://known.example", "hostile event applied");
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
