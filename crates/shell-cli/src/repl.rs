//! Parsing and execution of the console shell's commands.
//!
//! Split from [`ConsoleShell`](crate::ConsoleShell) so the broker wiring
//! stays free of presentation concerns: `parse` turns a typed line into a
//! [`ReplCommand`] (pure, total, testable), and `execute` applies it to the
//! shell and produces the reply text. Every failure is a message, never a
//! panic — a mistyped line can neither crash the session nor reach the
//! engine.

use crate::ConsoleShell;
use browser_config::FeatureStatus;

/// The command list shown by `help` (and summarised in the startup banner).
pub const USAGE: &str = "commands:
  open <url>               open a tab (http/https URLs only)
  go <id> <url>            navigate an open tab in place
  back <id>                step back through the tab's history
  forward <id>             step forward through the tab's history
  close <id>               close a tab
  tabs                     list open tabs
  pending <id>             list permission requests awaiting a decision
  allow <id> <permission>  grant a pending permission
  deny <id> <permission>   refuse a pending permission
  features                 show the declared feature table
  set <key> <true|false>   toggle a declared feature
  help                     this text
  quit | exit              leave the console shell

permissions: location, clipboard, camera, microphone, notifications
lines starting with `#` are comments; blank lines do nothing";

/// One parsed REPL line. Parsing is pure and total: anything the grammar
/// does not accept comes back as an error message, never a panic.
#[derive(Debug, PartialEq, Eq)]
pub enum ReplCommand {
  Open {
    url: String,
  },
  Go {
    id: browser_protocol::ViewId,
    url: String,
  },
  Back {
    id: browser_protocol::ViewId,
  },
  Forward {
    id: browser_protocol::ViewId,
  },
  Close {
    id: browser_protocol::ViewId,
  },
  Tabs,
  Pending {
    id: browser_protocol::ViewId,
  },
  Allow {
    id: browser_protocol::ViewId,
    permission: browser_protocol::Permission,
  },
  Deny {
    id: browser_protocol::ViewId,
    permission: browser_protocol::Permission,
  },
  Features,
  Set {
    key: String,
    enabled: bool,
  },
  Help,
  Quit,
}

/// What the REPL loop should do after a command ran.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
  /// Keep prompting.
  Stay,
  /// Leave the shell (`quit`/`exit`).
  Quit,
}

/// Parse one line of input into a command.
///
/// An empty line or a `#` comment is `Ok(None)` (nothing to do); anything
/// the grammar does not accept is `Err(message)` for the REPL to print.
pub fn parse(line: &str) -> Result<Option<ReplCommand>, String> {
  let line = line.trim();
  if line.is_empty() || line.starts_with('#') {
    return Ok(None);
  }
  let (verb, rest) = match line.split_once(char::is_whitespace) {
    Some((verb, rest)) => (verb, rest),
    None => (line, ""),
  };
  match verb {
    "open" => Ok(Some(ReplCommand::Open {
      url: one_field(rest, "open <url>")?.to_string(),
    })),
    "go" => {
      let (id, url) = two_fields(rest, "go <id> <url>")?;
      Ok(Some(ReplCommand::Go {
        id: parse_id(id)?,
        url: url.to_string(),
      }))
    }
    "back" => Ok(Some(ReplCommand::Back {
      id: parse_id(one_field(rest, "back <id>")?)?,
    })),
    "forward" => Ok(Some(ReplCommand::Forward {
      id: parse_id(one_field(rest, "forward <id>")?)?,
    })),
    "close" => Ok(Some(ReplCommand::Close {
      id: parse_id(one_field(rest, "close <id>")?)?,
    })),
    "tabs" => {
      no_args("tabs", rest)?;
      Ok(Some(ReplCommand::Tabs))
    }
    "pending" => Ok(Some(ReplCommand::Pending {
      id: parse_id(one_field(rest, "pending <id>")?)?,
    })),
    "allow" | "deny" => {
      let (id, name) = two_fields(rest, "allow|deny <id> <permission>")?;
      let permission = parse_permission(name)?;
      let id = parse_id(id)?;
      Ok(Some(if verb == "allow" {
        ReplCommand::Allow { id, permission }
      } else {
        ReplCommand::Deny { id, permission }
      }))
    }
    "features" => {
      no_args("features", rest)?;
      Ok(Some(ReplCommand::Features))
    }
    "set" => {
      let (key, value) = two_fields(rest, "set <key> <true|false>")?;
      Ok(Some(ReplCommand::Set {
        key: key.to_string(),
        enabled: parse_bool(value)?,
      }))
    }
    "help" => {
      no_args("help", rest)?;
      Ok(Some(ReplCommand::Help))
    }
    "quit" | "exit" => {
      no_args(verb, rest)?;
      Ok(Some(ReplCommand::Quit))
    }
    other => Err(format!("unknown command '{other}'; type `help` for the list")),
  }
}

/// The single field a verb expects, or its usage error.
fn one_field<'a>(rest: &'a str, usage: &str) -> Result<&'a str, String> {
  let mut fields = rest.split_whitespace();
  let Some(field) = fields.next() else {
    return Err(format!("usage: {usage}"));
  };
  if fields.next().is_some() {
    return Err(format!("usage: {usage}"));
  }
  Ok(field)
}

/// The two fields a verb expects, or its usage error.
fn two_fields<'a>(rest: &'a str, usage: &str) -> Result<(&'a str, &'a str), String> {
  let mut fields = rest.split_whitespace();
  let (Some(first), Some(second)) = (fields.next(), fields.next()) else {
    return Err(format!("usage: {usage}"));
  };
  if fields.next().is_some() {
    return Err(format!("usage: {usage}"));
  }
  Ok((first, second))
}

/// A verb that takes no arguments.
fn no_args(verb: &str, rest: &str) -> Result<(), String> {
  if rest.split_whitespace().next().is_some() {
    Err(format!("{verb} takes no arguments"))
  } else {
    Ok(())
  }
}

/// A tab id as the broker allocates them: a plain `u64` (`ViewId`).
fn parse_id(field: &str) -> Result<browser_protocol::ViewId, String> {
  field
    .parse::<browser_protocol::ViewId>()
    .map_err(|_| format!("'{field}' is not a tab id (a plain number like 0)"))
}

/// A permission by its user-facing name — the same vocabulary the windowed
/// shell's prompt uses, so `allow`/`deny` and the window's buttons ask about
/// the same capability under the same word. Deliberately duplicated from
/// `shell-iced` (see the crate docs); the round-trip test pins the pairing
/// against drift.
fn parse_permission(name: &str) -> Result<browser_protocol::Permission, String> {
  match name {
    "location" => Ok(browser_protocol::Permission::Geolocation),
    "clipboard" => Ok(browser_protocol::Permission::ClipboardRead),
    "camera" => Ok(browser_protocol::Permission::Camera),
    "microphone" => Ok(browser_protocol::Permission::Microphone),
    "notifications" => Ok(browser_protocol::Permission::Notifications),
    _ => Err(format!(
      "'{name}' is not a permission (expected one of: location, clipboard, camera, microphone, notifications)"
    )),
  }
}

/// The user-facing name of a permission; the mirror of [`parse_permission`].
fn permission_name(permission: browser_protocol::Permission) -> &'static str {
  match permission {
    browser_protocol::Permission::Geolocation => "location",
    browser_protocol::Permission::ClipboardRead => "clipboard",
    browser_protocol::Permission::Camera => "camera",
    browser_protocol::Permission::Microphone => "microphone",
    browser_protocol::Permission::Notifications => "notifications",
  }
}

/// Render a tab's reported media session for the `tabs` listing: what is
/// playing, by whom, from which album, and whether. Empty fields are
/// omitted (W3C MediaSession allows metadata with only a title), and the
/// state tag appears only once content has stated one; when nothing is
/// reportable the summary is empty and the listing line stays as it was.
/// Position state never rides this surface — the protocol defers it (see
/// `Event::MediaMetadata`).
fn media_summary(media: &browser_core::MediaState) -> String {
  let mut parts: Vec<String> = Vec::new();
  if !media.title.is_empty() {
    let mut named = media.title.clone();
    if !media.artist.is_empty() {
      named.push_str(" - ");
      named.push_str(&media.artist);
    }
    if !media.album.is_empty() {
      named.push_str(" (");
      named.push_str(&media.album);
      named.push(')');
    }
    parts.push(named);
  }
  let state_tag = match media.playback {
    browser_protocol::PlaybackState::Playing => "[playing]",
    browser_protocol::PlaybackState::Paused => "[paused]",
    browser_protocol::PlaybackState::None => "",
  };
  if !state_tag.is_empty() {
    parts.push(state_tag.to_string());
  }
  if parts.is_empty() {
    return String::new();
  }
  format!("media: {}", parts.join(" "))
}

/// A strict boolean: only `true`/`false`, no synonyms. A feature toggle is
/// security-relevant; "1"/"yes"/"on" would invite guessing about what was
/// actually recorded.
fn parse_bool(field: &str) -> Result<bool, String> {
  match field {
    "true" => Ok(true),
    "false" => Ok(false),
    _ => Err(format!("'{field}' is not a boolean (expected true or false)")),
  }
}

/// Apply a parsed command to the shell and produce the REPL's reply text.
///
/// The message is what the user sees; an empty string means "nothing to
/// report". Every branch answers the question the user asked, including the
/// negative ones — silence would be indistinguishable from a bug.
pub fn execute(shell: &mut ConsoleShell, command: ReplCommand) -> (Outcome, String) {
  match command {
    ReplCommand::Open { url } => match shell.open_tab(&url) {
      Some(id) => (Outcome::Stay, format!("opened tab {id}")),
      None => (
        Outcome::Stay,
        "refused: only http and https URLs can be opened".to_string(),
      ),
    },
    ReplCommand::Go { id, url } => {
      if shell.navigate(id, &url) {
        (Outcome::Stay, format!("tab {id}: navigating to {url}"))
      } else {
        (
          Outcome::Stay,
          format!("tab {id}: no such tab, or the URL is not navigable (http/https only)"),
        )
      }
    }
    ReplCommand::Back { id } => {
      if shell.go_back(id) {
        (Outcome::Stay, format!("tab {id}: stepping back"))
      } else {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      }
    }
    ReplCommand::Forward { id } => {
      if shell.go_forward(id) {
        (Outcome::Stay, format!("tab {id}: stepping forward"))
      } else {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      }
    }
    ReplCommand::Close { id } => {
      if shell.close_tab(id) {
        (Outcome::Stay, format!("closed tab {id}"))
      } else {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      }
    }
    ReplCommand::Tabs => {
      let tabs = shell.tab_urls();
      if tabs.is_empty() {
        return (Outcome::Stay, "no open tabs".to_string());
      }
      let mut lines: Vec<String> = Vec::new();
      for (id, url) in &tabs {
        let tab = shell.tab(*id);
        let title = tab.map_or("", |tab| tab.title.as_str());
        let mut line = if title.is_empty() {
          format!("  {id}  {url}")
        } else {
          format!("  {id}  {url}  ({title})")
        };
        // Appended only when the content reported something worth naming
        // (see `media_summary`); tabs without media keep their old line.
        if let Some(media) = tab.and_then(|tab| tab.media.as_ref()) {
          let summary = media_summary(media);
          if !summary.is_empty() {
            line.push_str("  ");
            line.push_str(&summary);
          }
        }
        lines.push(line);
      }
      (Outcome::Stay, lines.join("\n"))
    }
    ReplCommand::Pending { id } => {
      if !shell.has_tab(id) {
        return (Outcome::Stay, format!("tab {id}: no such tab"));
      }
      let pending = shell.pending_permissions(id);
      if pending.is_empty() {
        (Outcome::Stay, format!("tab {id}: no pending permission requests"))
      } else {
        let mut lines = vec![format!("tab {id} is asking for:")];
        for permission in pending {
          lines.push(format!("  {}", permission_name(permission)));
        }
        (Outcome::Stay, lines.join("\n"))
      }
    }
    ReplCommand::Allow { id, permission } => {
      // Same precise reporting as `pending`: an unknown tab is a distinct
      // mistake from "this tab has nothing pending".
      if !shell.has_tab(id) {
        return (Outcome::Stay, format!("tab {id}: no such tab"));
      }
      if shell.decide_permission(id, permission, true) {
        (
          Outcome::Stay,
          format!("granted {} to tab {id}", permission_name(permission)),
        )
      } else {
        (
          Outcome::Stay,
          format!("tab {id}: nothing pending for {}", permission_name(permission)),
        )
      }
    }
    ReplCommand::Deny { id, permission } => {
      if !shell.has_tab(id) {
        return (Outcome::Stay, format!("tab {id}: no such tab"));
      }
      if shell.decide_permission(id, permission, false) {
        (
          Outcome::Stay,
          format!("denied {} for tab {id}", permission_name(permission)),
        )
      } else {
        (
          Outcome::Stay,
          format!("tab {id}: nothing pending for {}", permission_name(permission)),
        )
      }
    }
    ReplCommand::Features => {
      // Same rendering as the entry binary's startup report: a checked box
      // only for enforced-and-enabled features, `(planned)` kept visible —
      // an enabled-but-unenforced row must not read as a live switch.
      let mut lines: Vec<String> = Vec::new();
      for row in shell.feature_rows() {
        let mark = match (row.enabled, row.status) {
          (true, FeatureStatus::Enforced) => 'x',
          (true, FeatureStatus::Planned) => ' ',
          (false, _) => ' ',
        };
        let planned = if row.status == FeatureStatus::Planned {
          " planned"
        } else {
          ""
        };
        // `key` is bound locally: inline format captures only accept plain
        // identifiers, not field accesses like `{row.key}`.
        let key = row.key;
        lines.push(format!("  [{mark}] {:<28} ({key}{planned})", row.label));
      }
      (Outcome::Stay, lines.join("\n"))
    }
    ReplCommand::Set { key, enabled } => {
      if shell.set_feature(&key, enabled) {
        let mut message = format!("set {key} = {enabled}");
        if key == browser_config::keys::SPLIT_PROCESS || key == browser_config::keys::OS_POLICY {
          // The worker is already running with the topology and confinement
          // it started with; say so instead of implying an instant switch.
          message.push_str(" (takes effect on next launch)");
        }
        (Outcome::Stay, message)
      } else {
        (Outcome::Stay, format!("no such feature: '{key}' (see `features`)"))
      }
    }
    ReplCommand::Help => (Outcome::Stay, USAGE.to_string()),
    ReplCommand::Quit => (Outcome::Quit, String::new()),
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use super::*;
  use browser_core::BrowserState;
  use browser_protocol::{Command, Permission};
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
    // Too many arguments.
    assert!(rejected("open a b").contains("usage"));
    assert!(rejected("go 0 https://example.com extra").contains("usage"));
    // Bad values.
    assert!(rejected("go zero https://example.com").contains("tab id"));
    assert!(rejected("back -1").contains("tab id"));
    assert!(rejected("allow 0 telepathy").contains("permission"));
    assert!(rejected("set network.http3 maybe").contains("boolean"));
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
      Permission::ClipboardRead,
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

  #[test]
  fn unknown_tabs_are_reported_precisely() {
    let (mut shell, _commands, _events_tx) = shell_with_tab();
    for command in [
      ReplCommand::Pending { id: 9_999 },
      ReplCommand::Back { id: 9_999 },
      ReplCommand::Forward { id: 9_999 },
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
    assert!(message.contains("quit"), "{message}");
  }
}
