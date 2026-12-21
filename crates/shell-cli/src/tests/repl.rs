use super::*;
use browser_core::BrowserState;
use browser_protocol::{Command, DialogKind, MediaAction, Permission};
use crossbeam_channel::{Receiver, Sender};

/// `parse` succeeded and yielded a command (or confirmed the no-op).
fn parsed(line: &str) -> Option<ReplCommand> {
  match parse(line) {
    Ok(command) => command,
    Err(message) => panic!("expected {line:?} to parse, got: {message}"),
  }
}

/// `parse` refused the line; return why.
fn rejected(line: &str) -> String {
  match parse(line) {
    Ok(_) => panic!("{line:?} must not parse"),
    Err(message) => message,
  }
}

/// A shell over injected channels with one known tab, for exercising
/// `execute` end to end.
fn shell_with_tab() -> (ConsoleShell, Receiver<Command>, Sender<browser_protocol::Event>) {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, command_rx) = crossbeam_channel::unbounded();
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  (shell, command_rx, events_tx)
}

#[test]
fn blank_and_comment_lines_are_no_ops() {
  assert_eq!(parsed(""), None);
  assert_eq!(parsed("   "), None);
  assert_eq!(parsed("# even a comment with words in it"), None);
}

#[test]
fn parses_each_verb() {
  assert_eq!(
    parsed("open https://example.com"),
    Some(ReplCommand::Open {
      url: "https://example.com".into(),
    })
  );
  assert_eq!(
    parsed("go 3 https://example.com/a"),
    Some(ReplCommand::Go {
      id: 3,
      url: "https://example.com/a".into(),
    })
  );
  assert_eq!(parsed("back 2"), Some(ReplCommand::Back { id: 2 }));
  assert_eq!(parsed("forward 2"), Some(ReplCommand::Forward { id: 2 }));
  assert_eq!(parsed("reload 2"), Some(ReplCommand::Reload { id: 2 }));
  assert_eq!(parsed("zoom 2 1.5"), Some(ReplCommand::Zoom { id: 2, zoom: 1.5 }));
  assert_eq!(
    parsed("media 2 next"),
    Some(ReplCommand::MediaAction {
      id: 2,
      action: MediaAction::NextTrack,
    })
  );
  assert_eq!(parsed("close 2"), Some(ReplCommand::Close { id: 2 }));
  assert_eq!(parsed("tabs"), Some(ReplCommand::Tabs));
  assert_eq!(parsed("pending 1"), Some(ReplCommand::Pending { id: 1 }));
  assert_eq!(
    parsed("allow 1 camera"),
    Some(ReplCommand::Allow {
      id: 1,
      permission: Permission::Camera,
    })
  );
  assert_eq!(
    parsed("deny 1 notifications"),
    Some(ReplCommand::Deny {
      id: 1,
      permission: Permission::Notifications,
    })
  );
  assert_eq!(
    parsed("auth 1 2 alice hunter2"),
    Some(ReplCommand::Auth {
      id: 1,
      nth: 2,
      username: "alice".into(),
      password: "hunter2".into(),
    })
  );
  // The password is the rest of the line: its spaces are part of it.
  assert_eq!(
    parsed("auth 1 2 alice hunter 2"),
    Some(ReplCommand::Auth {
      id: 1,
      nth: 2,
      username: "alice".into(),
      password: "hunter 2".into(),
    })
  );
  // An omitted password is empty, not a usage error.
  assert_eq!(
    parsed("auth 1 2 alice"),
    Some(ReplCommand::Auth {
      id: 1,
      nth: 2,
      username: "alice".into(),
      password: String::new(),
    })
  );
  assert_eq!(
    parsed("cancel 1 3"),
    Some(ReplCommand::CancelAuthentication { id: 1, nth: 3 })
  );
  assert_eq!(
    parsed("dialog 1 2 ok"),
    Some(ReplCommand::Dialog {
      id: 1,
      nth: 2,
      accepted: true,
      text: None,
    })
  );
  // The prompt entry is the rest of the line: its spaces are part of it.
  assert_eq!(
    parsed("dialog 1 2 ok ada lovelace"),
    Some(ReplCommand::Dialog {
      id: 1,
      nth: 2,
      accepted: true,
      text: Some("ada lovelace".to_string()),
    })
  );
  assert_eq!(
    parsed("dialog 1 2 cancel"),
    Some(ReplCommand::Dialog {
      id: 1,
      nth: 2,
      accepted: false,
      text: None,
    })
  );
  assert_eq!(parsed("features"), Some(ReplCommand::Features));
  assert_eq!(
    parsed("set network.http3 false"),
    Some(ReplCommand::Set {
      key: "network.http3".into(),
      enabled: false,
    })
  );
  assert_eq!(parsed("help"), Some(ReplCommand::Help));
  assert_eq!(parsed("quit"), Some(ReplCommand::Quit));
  assert_eq!(parsed("exit"), Some(ReplCommand::Quit));
}

/// Surrounding and doubled whitespace is not the user's problem: the
/// grammar splits on any run of whitespace.
#[test]
fn parsing_ignores_surrounding_and_doubled_whitespace() {
  assert_eq!(
    parsed("  open   https://example.com  "),
    Some(ReplCommand::Open {
      url: "https://example.com".into(),
    })
  );
  assert_eq!(parsed("\tclose\t1\t"), Some(ReplCommand::Close { id: 1 }));
}

#[test]
fn rejects_malformed_lines_with_a_reason() {
  assert!(rejected("frobnicate").starts_with("unknown command"));
  // Missing arguments.
  assert!(rejected("open").contains("usage"));
  assert!(rejected("go 0").contains("usage"));
  assert!(rejected("allow 0").contains("usage"));
  assert!(rejected("set network.http3").contains("usage"));
  assert!(rejected("zoom 0").contains("usage"));
  assert!(rejected("media 0").contains("usage"));
  assert!(rejected("auth").contains("usage"));
  assert!(rejected("auth 0").contains("usage"));
  assert!(rejected("auth 0 1").contains("usage"));
  assert!(rejected("cancel").contains("usage"));
  assert!(rejected("cancel 0").contains("usage"));
  // Too many arguments.
  assert!(rejected("open a b").contains("usage"));
  assert!(rejected("go 0 https://example.com extra").contains("usage"));
  assert!(rejected("zoom 0 1 2").contains("usage"));
  assert!(rejected("media 0 next extra").contains("usage"));
  assert!(rejected("cancel 0 1 2").contains("usage"));
  // Bad values.
  assert!(rejected("go zero https://example.com").contains("tab id"));
  assert!(rejected("back -1").contains("tab id"));
  assert!(rejected("zoom 0 twelve").contains("zoom level"));
  assert!(rejected("allow 0 telepathy").contains("permission"));
  assert!(rejected("media 0 telepathy").contains("media action"));
  assert!(rejected("set network.http3 maybe").contains("boolean"));
  assert!(rejected("auth zero 1 alice pass").contains("tab id"));
  assert!(rejected("cancel zero 1").contains("tab id"));
  assert!(rejected("auth 0 0 alice pass").contains("request number"));
  assert!(rejected("cancel 0 x").contains("request number"));
  // Dialog decisions.
  assert!(rejected("dialog").contains("usage"));
  assert!(rejected("dialog 0").contains("usage"));
  assert!(rejected("dialog 0 1").contains("usage"));
  assert!(rejected("dialog zero 1 ok").contains("tab id"));
  assert!(rejected("dialog 0 0 ok").contains("request number"));
  assert!(rejected("dialog 0 1 maybe").contains("not a dialog decision"));
  // A cancel answers nothing: text riding along is refused, not ignored.
  assert!(rejected("dialog 0 1 cancel extra").contains("takes no text"));
  // Verbs that take nothing.
  assert!(rejected("tabs now").contains("no arguments"));
  assert!(rejected("quit 42").contains("no arguments"));
}

/// Every capability the broker knows has exactly one REPL name, and every
/// name parses back to the variant it came from (drift guard for the
/// duplicated vocabulary).
#[test]
fn permission_names_round_trip() {
  let all = [
    Permission::Geolocation,
    Permission::Camera,
    Permission::Microphone,
    Permission::Notifications,
  ];
  for permission in all {
    let name = permission_name(permission);
    assert!(!name.is_empty());
    assert_eq!(parse_permission(name), Ok(permission));
  }
}

/// Every media action the broker knows has exactly one console name, and
/// every name parses back to the variant it came from (drift guard for the
/// duplicated vocabulary).
#[test]
fn media_action_names_round_trip() {
  let all = [
    MediaAction::Play,
    MediaAction::Pause,
    MediaAction::SeekBackward,
    MediaAction::SeekForward,
    MediaAction::PreviousTrack,
    MediaAction::NextTrack,
    MediaAction::SkipAd,
    MediaAction::Stop,
  ];
  for action in all {
    let name = media_action_name(action);
    assert!(!name.is_empty());
    assert_eq!(parse_action(name), Ok(action));
  }
}

#[test]
fn open_executes_and_reports_the_new_tab() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (outcome, message) = execute(
    &mut shell,
    ReplCommand::Open {
      url: "https://target.example".into(),
    },
  );
  assert_eq!(outcome, Outcome::Stay);
  // The seeded tab is id 0; the new one is id 1.
  assert_eq!(message, "opened tab 1");
  assert!(shell.has_tab(1));
}

#[test]
fn refused_urls_are_reported_not_opened() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (outcome, message) = execute(
    &mut shell,
    ReplCommand::Open {
      url: "file:///etc/passwd".into(),
    },
  );
  assert_eq!(outcome, Outcome::Stay);
  assert!(message.contains("refused"), "{message}");
  assert!(!shell.has_tab(1), "the refused URL opened nothing");
}

/// `go` navigates a known tab; an unknown tab or a non-navigable URL is
/// reported, and nothing reaches the wire in either case.
#[test]
fn go_navigates_known_tabs_and_reports_refusals() {
  let (mut shell, commands, _events_tx) = shell_with_tab();
  let command = ReplCommand::Go {
    id: 0,
    url: "https://other.example".into(),
  };
  let (_, message) = execute(&mut shell, command);
  assert!(message.contains("navigating"), "{message}");
  match commands.recv().expect("navigate command") {
    Command::Navigate { id, url } => {
      assert_eq!(id, 0);
      assert_eq!(url, "https://other.example");
    }
    other => panic!("unexpected command: {other:?}"),
  }
  let unknown = ReplCommand::Go {
    id: 9_999,
    url: "https://other.example".into(),
  };
  let (_, message) = execute(&mut shell, unknown);
  assert!(message.contains("no such tab"), "{message}");
  let refused = ReplCommand::Go {
    id: 0,
    url: "file:///etc/passwd".into(),
  };
  let (_, message) = execute(&mut shell, refused);
  assert!(message.contains("not navigable"), "{message}");
}

/// `back`/`forward` on a known tab are pure commands — history lives with
/// content, so the broker only forwards the step: the reply names the
/// direction and the command carries the tab's id. (The unknown-tab branch
/// is pinned by `unknown_tabs_are_reported_precisely`.)
#[test]
fn back_and_forward_step_known_tabs() {
  let (mut shell, commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Back { id: 0 });
  assert_eq!(message, "tab 0: stepping back");
  match commands.recv().expect("back command") {
    Command::GoBack { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
  let (_, message) = execute(&mut shell, ReplCommand::Forward { id: 0 });
  assert_eq!(message, "tab 0: stepping forward");
  match commands.recv().expect("forward command") {
    Command::GoForward { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
}

/// `reload` on a known tab is likewise a pure command — the engine owns
/// "current", so the broker only forwards the request: the reply names the
/// verb and the command carries the tab's id. (The unknown-tab branch is
/// pinned by `unknown_tabs_are_reported_precisely`.)
#[test]
fn reload_reloads_a_known_tab() {
  let (mut shell, commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Reload { id: 0 });
  assert_eq!(message, "tab 0: reloading");
  match commands.recv().expect("reload command") {
    Command::Reload { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
}

/// `zoom` on a known tab forwards the factor unchanged — the broker keeps
/// no zoom state of its own — and refuses an out-of-range one without
/// sending anything, naming the accepted range.
#[test]
fn zoom_forwards_a_valid_factor_and_refuses_an_invalid_one() {
  let (mut shell, commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Zoom { id: 0, zoom: 1.5 });
  assert_eq!(message, "tab 0: zoom set to 1.5");
  match commands.recv().expect("zoom command") {
    Command::SetPageZoom { id, zoom } => {
      assert_eq!(id, 0);
      assert_eq!(zoom, 1.5);
    }
    other => panic!("unexpected command: {other:?}"),
  }
  // Non-finite and out-of-range factors are both refused, with nothing sent
  // (the syntax parses; the seam's range rule is what rejects).
  for zoom in [f32::NAN, f32::INFINITY, 0.0, 10.5] {
    let (_, message) = execute(&mut shell, ReplCommand::Zoom { id: 0, zoom });
    assert!(message.contains("refused"), "{message}");
    assert!(message.contains("0.1") && message.contains("10"), "{message}");
    assert!(commands.try_recv().is_err(), "a refused zoom must not be sent");
  }
}

/// `media` on a known tab forwards the requested action unchanged —
/// whether anything happens is the page's decision — and the reply names
/// the action. (The unknown-tab branch is pinned by
/// `unknown_tabs_are_reported_precisely`.)
#[test]
fn media_action_forwards_to_a_known_tab() {
  let (mut shell, commands, _events_tx) = shell_with_tab();
  let command = ReplCommand::MediaAction {
    id: 0,
    action: MediaAction::NextTrack,
  };
  let (_, message) = execute(&mut shell, command);
  assert_eq!(message, "tab 0: next requested");
  match commands.recv().expect("media command") {
    Command::MediaAction { id, action } => {
      assert_eq!(id, 0);
      assert_eq!(action, MediaAction::NextTrack);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

#[test]
fn quit_ends_the_session_without_a_message() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (outcome, message) = execute(&mut shell, ReplCommand::Quit);
  assert_eq!(outcome, Outcome::Quit);
  assert!(message.is_empty());
}

/// Toggling the process model or the OS sandbox policy cannot take effect
/// mid-session (both are read at spawn); the reply must say so rather than
/// imply an instant switch. An undeclared key is rejected with the reason.
#[test]
fn topology_toggles_say_they_need_a_restart() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let command = ReplCommand::Set {
    key: browser_config::keys::SPLIT_PROCESS.into(),
    enabled: false,
  };
  let (_, message) = execute(&mut shell, command);
  assert!(message.contains("next launch"), "{message}");
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Set {
      key: browser_config::keys::OS_POLICY.into(),
      enabled: false,
    },
  );
  assert!(message.contains("next launch"), "{message}");
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Set {
      key: "not.a.feature".into(),
      enabled: true,
    },
  );
  assert!(message.contains("no such feature"), "{message}");
}

/// A toggle that takes effect immediately is confirmed exactly — the value
/// echoed, no restart caveat (that is reserved for the launch-time keys).
#[test]
fn immediate_toggles_confirm_with_the_recorded_value() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Set {
      key: browser_config::keys::HTTP3.into(),
      enabled: false,
    },
  );
  assert_eq!(message, format!("set {} = false", browser_config::keys::HTTP3));
}

/// The console renders the same table the entry binary reports: every
/// declared feature exactly once, carrying its enforcement status.
#[test]
fn features_lists_every_declared_feature() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Features);
  let lines: Vec<&str> = message.lines().collect();
  assert_eq!(lines.len(), browser_config::FEATURES.len());
  for feature in browser_config::FEATURES {
    assert!(message.contains(feature.key), "missing {}", feature.key);
  }
}

/// `pending` shows what content is asking for; `deny` answers it with a
/// `RevokePermission` on the wire; a second decision is stale and says so.
#[test]
fn permission_commands_drive_the_broker() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, commands) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: Permission::Camera,
    })
    .expect("inject event");
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  shell.pump_events();

  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert!(message.contains("camera"), "{message}");

  let deny = ReplCommand::Deny {
    id: 0,
    permission: Permission::Camera,
  };
  let (outcome, message) = execute(&mut shell, deny);
  assert_eq!(outcome, Outcome::Stay);
  assert!(message.contains("denied"), "{message}");
  match commands.recv().expect("revoke command") {
    Command::RevokePermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, Permission::Camera);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  let stale = ReplCommand::Allow {
    id: 0,
    permission: Permission::Camera,
  };
  let (_, message) = execute(&mut shell, stale);
  assert!(message.contains("nothing pending"), "{message}");
}

/// `allow` answers a pending request: the grant goes on the wire and the
/// reply names the permission. (Deny and the stale second decision are
/// pinned by `permission_commands_drive_the_broker`; the shell-level
/// mechanics by the crate's own tests.)
#[test]
fn allow_grants_a_pending_permission_and_reports_it() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, commands) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::PermissionRequested {
      id: 0,
      permission: Permission::Camera,
    })
    .expect("inject event");
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  shell.pump_events();

  let (outcome, message) = execute(
    &mut shell,
    ReplCommand::Allow {
      id: 0,
      permission: Permission::Camera,
    },
  );
  assert_eq!(outcome, Outcome::Stay);
  assert_eq!(message, "granted camera to tab 0");
  match commands.recv().expect("grant command") {
    Command::GrantPermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, Permission::Camera);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// A known tab with nothing awaiting a decision gets an explicit answer
/// instead of silence.
#[test]
fn pending_with_nothing_pending_says_so() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert_eq!(message, "tab 0: no pending requests");
}

/// `pending` numbers credential requests in arrival order and tags the
/// proxy one; `cancel` answers without credentials, `auth` supplies them —
/// verbatim on the wire, spaces in the password included. After both are
/// answered nothing is pending, an unknown tab is its own mistake, and an
/// over-long credential is refused with the seam's cap named.
#[test]
fn authentication_commands_drive_the_broker() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, commands) = crossbeam_channel::unbounded();
  events_tx
    .send(browser_protocol::Event::AuthenticationRequested {
      id: 0,
      url: "https://secret.example/vault".into(),
      for_proxy: false,
    })
    .expect("inject event");
  events_tx
    .send(browser_protocol::Event::AuthenticationRequested {
      id: 0,
      url: "https://proxy.example/".into(),
      for_proxy: true,
    })
    .expect("inject event");
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  shell.pump_events();

  // The prompt numbers the requests in arrival order and tags the proxy.
  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert!(message.contains("1. https://secret.example/vault"), "{message}");
  assert!(message.contains("2. https://proxy.example/ [proxy]"), "{message}");

  // Cancelling the second request sends no credentials at all.
  let (_, message) = execute(&mut shell, ReplCommand::CancelAuthentication { id: 0, nth: 2 });
  assert!(message.contains("cancelled request 2"), "{message}");
  match commands.recv().expect("cancel command") {
    Command::CancelAuthentication { id, url, for_proxy } => {
      assert_eq!(id, 0);
      assert_eq!(url, "https://proxy.example/");
      assert!(for_proxy);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Supplying credentials for the remaining request puts the exact fields
  // on the wire — the password verbatim, spaces included.
  let (outcome, message) = execute(
    &mut shell,
    ReplCommand::Auth {
      id: 0,
      nth: 1,
      username: "alice".into(),
      // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
      password: "hunter2 with spaces".into(),
    },
  );
  assert_eq!(outcome, Outcome::Stay);
  assert!(message.contains("credentials supplied for request 1"), "{message}");
  match commands.recv().expect("supply command") {
    Command::SupplyCredentials {
      id,
      url,
      for_proxy,
      username,
      password,
    } => {
      assert_eq!(id, 0);
      assert_eq!(url, "https://secret.example/vault");
      assert!(!for_proxy);
      assert_eq!(username, "alice");
      assert_eq!(password, "hunter2 with spaces");
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Nothing is pending any more: the number no longer exists.
  let (_, message) = execute(&mut shell, ReplCommand::CancelAuthentication { id: 0, nth: 1 });
  assert!(message.contains("no request number 1"), "{message}");

  // An unknown tab is a distinct mistake from "nothing pending".
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Auth {
      id: 404,
      nth: 1,
      username: "alice".into(),
      // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
      password: "x".into(),
    },
  );
  assert!(message.contains("no such tab"), "{message}");

  // Over-long credentials are refused with the cap named — never truncated
  // into wrong credentials, and neither field is echoed.
  let long = "x".repeat(browser_protocol::MAX_CREDENTIAL_LEN + 1);
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Auth {
      id: 0,
      nth: 1,
      username: long,
      // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
      password: "pass".into(),
    },
  );
  assert!(message.contains("at most"), "{message}");
}

/// `pending` numbers a tab's held dialogs by position and shows their kind,
/// message, and a prompt's pre-filled entry; the `dialog` verb answers them
/// — the decision verbatim on the wire, a prompt's entry spaces included. The
/// refusals are pinned too: an alert cannot be cancelled, a prompt accept
/// needs its entry (the hint carries the command shape), over-long text is
/// refused with the cap named, and an unknown tab or a spent number is its
/// own mistake. Nothing a refusal touched rides the wire.
#[test]
fn dialog_commands_drive_the_broker() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, commands) = crossbeam_channel::unbounded();
  for ev in [
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 11,
      kind: DialogKind::Alert,
      message: "hello".into(),
      default_value: String::new(),
    },
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 12,
      kind: DialogKind::Prompt,
      message: "name?".into(),
      default_value: "ada".into(),
    },
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 13,
      kind: DialogKind::Confirm,
      message: "sure?".into(),
      default_value: String::new(),
    },
  ] {
    events_tx.send(ev).expect("inject event");
  }
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  shell.pump_events();

  // The prompt numbers the held dialogs by position, naming each kind and
  // showing a prompt's pre-filled entry.
  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert!(message.contains("1. alert: hello"), "{message}");
  assert!(message.contains("2. prompt: name? [default: ada]"), "{message}");
  assert!(message.contains("3. confirm: sure?"), "{message}");

  // A prompt accept without its entry is refused with the fix spelled out —
  // and nothing rides the wire.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 2,
      accepted: true,
      text: None,
    },
  );
  assert!(message.contains("accepting needs the entry"), "{message}");
  assert!(commands.try_recv().is_err(), "a refusal sends nothing");

  // An alert cannot be cancelled: the kind rule refuses, the dialog stays
  // held, and nothing rides the wire.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 1,
      accepted: false,
      text: None,
    },
  );
  assert!(message.contains("refused"), "{message}");
  assert!(commands.try_recv().is_err(), "a refusal sends nothing");

  // Answering the prompt puts the decision and its entry verbatim on the
  // wire — spaces included.
  let (outcome, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 2,
      accepted: true,
      text: Some("ada lovelace".to_string()),
    },
  );
  assert_eq!(outcome, Outcome::Stay);
  assert!(message.contains("answered dialog 2"), "{message}");
  match commands.recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!(id, 0);
      assert_eq!(dialog_id, 12);
      assert!(accepted);
      assert_eq!(text.as_deref(), Some("ada lovelace"));
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Answering renumbers positionally — the confirm is now 2 — and
  // cancelling it sends the choice with no text at all.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 2,
      accepted: false,
      text: None,
    },
  );
  assert!(message.contains("answered dialog 2"), "{message}");
  match commands.recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!((id, dialog_id), (0, 13));
      assert!(!accepted);
      assert_eq!(text, None);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Only the alert is left, so every number past 1 is out of range.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 2,
      accepted: true,
      text: Some("late".into()),
    },
  );
  assert!(message.contains("no dialog number 2"), "{message}");

  // An unknown tab is a distinct mistake from "no such dialog".
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 404,
      nth: 1,
      accepted: true,
      text: None,
    },
  );
  assert!(message.contains("no such tab"), "{message}");

  // Over-long prompt text is refused with the cap named — never truncated
  // into a wrong answer, and the dialog's message is never echoed.
  let long = "x".repeat(browser_protocol::MAX_PROMPT_TEXT_LEN + 1);
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 1,
      accepted: true,
      text: Some(long),
    },
  );
  assert!(message.contains("at most"), "{message}");
  assert!(commands.try_recv().is_err(), "a refusal sends nothing");

  // The last held dialog answers, and the tab is clear.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Dialog {
      id: 0,
      nth: 1,
      accepted: true,
      text: None,
    },
  );
  assert!(message.contains("answered dialog 1"), "{message}");
  match commands.recv().expect("decision command") {
    Command::DialogDecision {
      dialog_id, accepted, ..
    } => {
      assert_eq!(dialog_id, 11);
      assert!(accepted);
    }
    other => panic!("unexpected command: {other:?}"),
  }
  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert_eq!(message, "tab 0: no pending requests");
}

#[test]
fn tabs_lists_open_tabs_until_the_last_one_closes() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(message.contains('0'), "{message}");
  assert!(message.contains("https://known.example"), "{message}");
  let (_, message) = execute(&mut shell, ReplCommand::Close { id: 0 });
  assert_eq!(message, "closed tab 0");
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert_eq!(message, "no open tabs");
}

#[test]
fn tabs_listing_includes_reported_media_state() {
  let (mut shell, _commands, events_tx) = shell_with_tab();
  // Playback state sent first on purpose: metadata and playback state are
  // separate events and either can arrive first; both orders must
  // accumulate into one snapshot.
  events_tx
    .send(browser_protocol::Event::MediaPlaybackState {
      id: 0,
      state: browser_protocol::PlaybackState::Playing,
    })
    .expect("inject event");
  events_tx
    .send(browser_protocol::Event::MediaMetadata {
      id: 0,
      title: "Song".into(),
      artist: "Artist".into(),
      album: String::new(),
    })
    .expect("inject event");
  shell.pump_events();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(message.contains("media: Song - Artist [playing]"), "{message}");

  // A fresh tab whose content reported nothing keeps the plain line.
  let _ = execute(&mut shell, ReplCommand::Close { id: 0 });
  let _ = execute(
    &mut shell,
    ReplCommand::Open {
      url: "https://second.example".into(),
    },
  );
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(!message.contains("media:"), "{message}");
}

/// The listing renders the album suffix and a `[paused]` tag; a tab whose
/// content reported metadata but never stated playback keeps the summary
/// with no state tag at all. (The title/artist join, `[playing]`, and the
/// empty-album omission are pinned by `tabs_listing_includes_reported_media_state`.)
#[test]
fn tabs_listing_renders_album_and_missing_state_tags() {
  let (mut shell, _commands, events_tx) = shell_with_tab();
  events_tx
    .send(browser_protocol::Event::MediaMetadata {
      id: 0,
      title: "Song".into(),
      artist: "Artist".into(),
      album: "Album".into(),
    })
    .expect("inject event");
  events_tx
    .send(browser_protocol::Event::MediaPlaybackState {
      id: 0,
      state: browser_protocol::PlaybackState::Paused,
    })
    .expect("inject event");
  shell.pump_events();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(message.contains("media: Song - Artist (Album) [paused]"), "{message}");

  // Ids are monotonic, so the reopened tab is 1.
  let _ = execute(&mut shell, ReplCommand::Close { id: 0 });
  let _ = execute(
    &mut shell,
    ReplCommand::Open {
      url: "https://second.example".into(),
    },
  );
  events_tx
    .send(browser_protocol::Event::MediaMetadata {
      id: 1,
      title: "Song".into(),
      artist: "Artist".into(),
      album: "Album".into(),
    })
    .expect("inject event");
  shell.pump_events();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(message.contains("media: Song - Artist (Album)"), "{message}");
  assert!(!message.contains('['), "{message}");
}

/// The listing appends a `[status: ...]` fragment only when the page set
/// status text, and clears it when the page empties it again (the same
/// present-only-when-reported rule as the media summary).
#[test]
fn tabs_listing_renders_reported_status_text() {
  let (mut shell, _commands, events_tx) = shell_with_tab();
  events_tx
    .send(browser_protocol::Event::StatusTextChanged {
      id: 0,
      text: "https://hover.example/".into(),
    })
    .expect("inject event");
  shell.pump_events();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(message.contains("[status: https://hover.example/]"), "{message}");

  // A cleared status returns the tab to its plain line.
  events_tx
    .send(browser_protocol::Event::StatusTextChanged {
      id: 0,
      text: String::new(),
    })
    .expect("inject event");
  shell.pump_events();
  let (_, message) = execute(&mut shell, ReplCommand::Tabs);
  assert!(!message.contains("[status:"), "{message}");
}

#[test]
fn unknown_tabs_are_reported_precisely() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  for command in [
    ReplCommand::Pending { id: 9_999 },
    ReplCommand::Back { id: 9_999 },
    ReplCommand::Forward { id: 9_999 },
    ReplCommand::Reload { id: 9_999 },
    ReplCommand::Zoom { id: 9_999, zoom: 1.0 },
    ReplCommand::MediaAction {
      id: 9_999,
      action: MediaAction::NextTrack,
    },
    ReplCommand::Close { id: 9_999 },
    ReplCommand::Allow {
      id: 9_999,
      permission: Permission::Camera,
    },
    ReplCommand::Deny {
      id: 9_999,
      permission: Permission::Camera,
    },
  ] {
    let (_, message) = execute(&mut shell, command);
    assert!(message.contains("no such tab"), "{message}");
  }
}

#[test]
fn help_shows_the_usage() {
  let (mut shell, _commands, _events_tx) = shell_with_tab();
  let (outcome, message) = execute(&mut shell, ReplCommand::Help);
  assert_eq!(outcome, Outcome::Stay);
  assert!(message.contains("open <url>"), "{message}");
  assert!(message.contains("dialog <id> <n> ok"), "{message}");
  assert!(message.contains("quit"), "{message}");
}

#[test]
fn menu_commands_parse_their_grammar() {
  use browser_protocol::ContextMenuAction;
  assert_eq!(
    parsed("menu 2"),
    Some(ReplCommand::Menu {
      id: 2,
      choice: MenuChoice::List
    })
  );
  assert_eq!(
    parsed("menu 2 cancel"),
    Some(ReplCommand::Menu {
      id: 2,
      choice: MenuChoice::Dismiss
    })
  );
  assert_eq!(
    parsed("menu 2 openimage"),
    Some(ReplCommand::Menu {
      id: 2,
      choice: MenuChoice::Select(ContextMenuAction::OpenImageInNewTab),
    })
  );
}

#[test]
fn menu_grammar_refuses_what_it_cannot_answer() {
  // No tab id at all.
  assert!(rejected("menu").contains("usage"));
  // A non-numeric id.
  assert!(rejected("menu zero").contains("tab id"));
  // An action word the menu does not carry — the error names every one.
  let message = rejected("menu 2 sideways");
  assert!(message.contains("not a menu action"), "{message}");
  for word in [
    "back",
    "forward",
    "reload",
    "copylink",
    "openlink",
    "copyimage",
    "openimage",
  ] {
    assert!(message.contains(word), "the error names {word}: {message}");
  }
  // A second word after the action.
  assert!(rejected("menu 2 back now").contains("usage"));
}

/// The two directions of the action vocabulary must not drift apart: every
/// action round-trips through its console name, and the names are distinct.
#[test]
fn menu_actions_round_trip() {
  let all = [
    browser_protocol::ContextMenuAction::GoBack,
    browser_protocol::ContextMenuAction::GoForward,
    browser_protocol::ContextMenuAction::Reload,
    browser_protocol::ContextMenuAction::CopyLink,
    browser_protocol::ContextMenuAction::OpenLinkInNewTab,
    browser_protocol::ContextMenuAction::CopyImageLink,
    browser_protocol::ContextMenuAction::OpenImageInNewTab,
  ];
  let mut names: Vec<&str> = Vec::new();
  for action in all {
    let name = menu_action_name(action);
    assert!(!name.is_empty());
    assert_eq!(parse_menu_action(name), Ok(action));
    names.push(name);
  }
  names.sort_unstable();
  names.dedup();
  assert_eq!(names.len(), all.len(), "action names must be distinct");
}

/// The `menu` command end to end: the listing renders the engine's labels,
/// a selection rides as `ContextMenuAction`, a dismissal rides as
/// `ContextMenuDismissed`, and every outcome — including the refusals a
/// user can act on — is named. Labels never ride a log line; the reply may
/// carry them, which is why it is not one.
#[test]
fn menu_commands_drive_the_broker() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, commands) = crossbeam_channel::unbounded();
  let ev = browser_protocol::Event::ContextMenuOpened {
    id: 0,
    menu_id: 8,
    items: vec![
      browser_protocol::ContextMenuItem::Item {
        label: "Open image in new tab".into(),
        action: browser_protocol::ContextMenuAction::OpenImageInNewTab,
        enabled: true,
      },
      browser_protocol::ContextMenuItem::Item {
        label: "Back".into(),
        action: browser_protocol::ContextMenuAction::GoBack,
        enabled: false,
      },
      browser_protocol::ContextMenuItem::Separator,
    ],
  };
  events_tx.send(ev).expect("inject event");
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell = ConsoleShell::with_channels(state, to_engine_tx, events_rx);
  shell.pump_events();

  // `pending` shows the menu among the tab's held requests; the engine's
  // disabled entry renders tagged and the separator as a rule.
  let (_, message) = execute(&mut shell, ReplCommand::Pending { id: 0 });
  assert!(message.contains("Open image in new tab"), "{message}");
  assert!(message.contains("Back [disabled]"), "{message}");

  // The listing form shows the entries and leaves the menu held.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Menu {
      id: 0,
      choice: MenuChoice::List,
    },
  );
  assert!(message.contains("Open image in new tab"), "{message}");
  assert!(shell.pending_menu(0).is_some(), "listing holds the menu");

  // A selection rides with the action word; the reply names it, not labels.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Menu {
      id: 0,
      choice: MenuChoice::Select(browser_protocol::ContextMenuAction::OpenImageInNewTab),
    },
  );
  assert!(message.contains("openimage"), "{message}");
  match commands.recv().expect("menu command") {
    Command::ContextMenuAction { id, menu_id, action } => {
      assert_eq!((id, menu_id), (0, 8));
      assert_eq!(action, browser_protocol::ContextMenuAction::OpenImageInNewTab);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // Answered menus are gone: the next answer finds nothing held.
  let (_, message) = execute(
    &mut shell,
    ReplCommand::Menu {
      id: 0,
      choice: MenuChoice::Select(browser_protocol::ContextMenuAction::GoBack),
    },
  );
  assert!(message.contains("no context menu open"), "{message}");
  assert!(commands.try_recv().is_err(), "a stale answer sends nothing");

  // A fresh menu takes a dismissal, and the tab is clear afterwards.
  let (events_tx2, events_rx2) = crossbeam_channel::unbounded();
  let (to_engine_tx2, commands2) = crossbeam_channel::unbounded();
  events_tx2
    .send(browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 9,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    })
    .expect("inject event");
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let mut shell2 = ConsoleShell::with_channels(state, to_engine_tx2, events_rx2);
  shell2.pump_events();
  let (_, message) = execute(
    &mut shell2,
    ReplCommand::Menu {
      id: 0,
      choice: MenuChoice::Dismiss,
    },
  );
  assert!(message.contains("dismissed"), "{message}");
  match commands2.recv().expect("menu command") {
    Command::ContextMenuDismissed { id, menu_id } => assert_eq!((id, menu_id), (0, 9)),
    other => panic!("unexpected command: {other:?}"),
  }
  let (_, message) = execute(
    &mut shell2,
    ReplCommand::Menu {
      id: 0,
      choice: MenuChoice::Dismiss,
    },
  );
  assert!(message.contains("no context menu open"), "{message}");

  // An unknown tab is a distinct mistake from "no menu open".
  for choice in [MenuChoice::List, MenuChoice::Dismiss] {
    let (_, message) = execute(&mut shell2, ReplCommand::Menu { id: 404, choice });
    assert!(message.contains("no such tab"), "{message}");
  }
}
