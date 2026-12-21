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
  reload <id>              reload the tab's current document
  zoom <id> <level>        set the tab's page zoom (0.1 to 10)
  media <id> <action>      act on the tab's media session
  close <id>               close a tab
  tabs                     list open tabs
  pending <id>             list requests awaiting a decision
  allow <id> <permission>  grant a pending permission
  deny <id> <permission>   refuse a pending permission
  auth <id> <n> <u> <p>    supply credentials for request n (password may have spaces)
  cancel <id> <n>          cancel request n without credentials
  dialog <id> <n> ok       answer dialog n (a prompt's entry is trailing text)
  dialog <id> <n> cancel   cancel dialog n without an answer
  menu <id>                list the tab's open context menu
  menu <id> <action>       answer the menu with the action (cancel = no selection)
  features                 show the declared feature table
  set <key> <true|false>   toggle a declared feature
  help                     this text
  quit | exit              leave the console shell

permissions: location, camera, microphone, notifications
lines starting with `#` are comments; blank lines do nothing";

/// One parsed REPL line. Parsing is pure and total: anything the grammar
/// does not accept comes back as an error message, never a panic.
/// `PartialEq` but not `Eq`: the zoom level is an `f32`.
#[derive(Debug, PartialEq)]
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
  Reload {
    id: browser_protocol::ViewId,
  },
  Zoom {
    id: browser_protocol::ViewId,
    zoom: f32,
  },
  MediaAction {
    id: browser_protocol::ViewId,
    action: browser_protocol::MediaAction,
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
  /// Supply credentials for the nth pending authentication request of a
  /// tab (1-based, as `pending` numbers them).
  Auth {
    id: browser_protocol::ViewId,
    nth: usize,
    username: String,
    password: String,
  },
  /// Cancel the nth pending authentication request of a tab without
  /// credentials.
  CancelAuthentication {
    id: browser_protocol::ViewId,
    nth: usize,
  },
  /// Decide the nth pending dialog of a tab (1-based, as `pending` numbers
  /// them): `accepted` is the Ok/Cancel choice and `text` the prompt entry
  /// (`None` when no text was typed).
  Dialog {
    id: browser_protocol::ViewId,
    nth: usize,
    accepted: bool,
    text: Option<String>,
  },
  /// List a tab's open context menu, or answer it: `action` is the menu
  /// entry to select. A missing second field is the listing; `cancel` is
  /// the dismissal with no selection — what closing the menu communicates.
  Menu {
    id: browser_protocol::ViewId,
    choice: MenuChoice,
  },
  Features,
  Set {
    key: String,
    enabled: bool,
  },
  Help,
  Quit,
}

/// What `menu <id>` was asked to do with the tab's open context menu.
#[derive(Debug, PartialEq, Eq)]
pub enum MenuChoice {
  /// Show the menu's entries and leave it held.
  List,
  /// Select an entry.
  Select(browser_protocol::ContextMenuAction),
  /// Dismiss with no selection — what closing the menu communicates.
  Dismiss,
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
    "reload" => Ok(Some(ReplCommand::Reload {
      id: parse_id(one_field(rest, "reload <id>")?)?,
    })),
    "zoom" => {
      let (id, level) = two_fields(rest, "zoom <id> <level>")?;
      Ok(Some(ReplCommand::Zoom {
        id: parse_id(id)?,
        zoom: parse_zoom(level)?,
      }))
    }
    "media" => {
      let (id, name) = two_fields(rest, "media <id> <action>")?;
      Ok(Some(ReplCommand::MediaAction {
        id: parse_id(id)?,
        action: parse_action(name)?,
      }))
    }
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
    "auth" => {
      let (id_field, nth_field, username, password) = fields_and_remainder(rest, "auth <id> <n> <u> <p>")?;
      Ok(Some(ReplCommand::Auth {
        id: parse_id(id_field)?,
        nth: parse_nth(nth_field)?,
        username: username.to_string(),
        password: password.to_string(),
      }))
    }
    "cancel" => {
      let (id_field, nth_field) = two_fields(rest, "cancel <id> <n>")?;
      Ok(Some(ReplCommand::CancelAuthentication {
        id: parse_id(id_field)?,
        nth: parse_nth(nth_field)?,
      }))
    }
    "dialog" => {
      let (id_field, nth_field, decision, text) = fields_and_remainder(rest, "dialog <id> <n> ok|cancel [text]")?;
      let accepted = match decision {
        "ok" => true,
        "cancel" => false,
        other => return Err(format!("'{other}' is not a dialog decision (expected ok or cancel)")),
      };
      // A cancel answers nothing: text riding along would be ignored by the
      // seam, so the grammar refuses it rather than accept a lie. An empty
      // prompt submission is likewise unrepresentable in this grammar
      // (tokens are whitespace-separated); the seam's fail-closed rule turns
      // that absence into a refusal, never a fabricated answer.
      if !accepted && !text.is_empty() {
        return Err("dialog cancel takes no text".to_string());
      }
      Ok(Some(ReplCommand::Dialog {
        id: parse_id(id_field)?,
        nth: parse_nth(nth_field)?,
        accepted,
        text: (!text.is_empty()).then(|| text.to_string()),
      }))
    }
    "menu" => {
      // The bare form lists; with a second field it answers. `cancel` is the
      // dismissal (no selection); any other word must be an action the menu
      // carries — the error names every accepted word, like the media and
      // permission parsers.
      let mut fields = rest.split_whitespace();
      let Some(id_field) = fields.next() else {
        return Err("usage: menu <id> [action]".to_string());
      };
      let id = parse_id(id_field)?;
      let choice = match fields.next() {
        None => MenuChoice::List,
        Some("cancel") => MenuChoice::Dismiss,
        Some(other) => MenuChoice::Select(parse_menu_action(other)?),
      };
      if fields.next().is_some() {
        return Err("usage: menu <id> [action]".to_string());
      }
      Ok(Some(ReplCommand::Menu { id, choice }))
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

/// The three leading whitespace-separated fields of a line, with the
/// remainder after them.
///
/// Scanning by position — not `split_whitespace` — keeps a trailing field
/// with spaces representable: the first three tokens are the id, the
/// request/dialog number, and the answer's leading word; everything after
/// the third token's whitespace run is the remainder, trimmed, which may be
/// empty (an `auth` password, a `dialog` prompt entry). A middle field is
/// unrepresentable as empty in this grammar (tokens are separated by
/// whitespace), so the lenient rules of the seams they feed simply cannot be
/// reached from the prompt.
fn fields_and_remainder<'a>(rest: &'a str, usage: &str) -> Result<(&'a str, &'a str, &'a str, &'a str), String> {
  let mut pos = 0;
  let mut fields = [""; 3];
  for field in fields.iter_mut() {
    // Skip the whitespace run before the token; running out means a missing
    // argument. Every position lands on a char boundary: tokens end at
    // whitespace found by `find`, which is always ASCII.
    while rest[pos..].starts_with(char::is_whitespace) {
      pos += 1;
    }
    if pos >= rest.len() {
      return Err(format!("usage: {usage}"));
    }
    let start = pos;
    pos += rest[pos..].find(char::is_whitespace).unwrap_or(rest.len() - pos);
    *field = &rest[start..pos];
  }
  // The password is the trimmed remainder after the third token's whitespace
  // run — possibly empty.
  while rest[pos..].starts_with(char::is_whitespace) {
    pos += 1;
  }
  Ok((fields[0], fields[1], fields[2], rest[pos..].trim()))
}

/// A pending request's number as `pending` shows it: 1-based. Zero is not a
/// request number — the list starts at 1 — so it is refused here rather
/// than silently shifted onto request 1.
fn parse_nth(field: &str) -> Result<usize, String> {
  let nth = field
    .parse::<usize>()
    .map_err(|_| format!("'{field}' is not a request number (a positive number like 1)"))?;
  if nth == 0 {
    return Err(format!("'{field}' is not a request number (numbers start at 1)"));
  }
  Ok(nth)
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
/// `shell-iced` (see `docs/how-to/add-a-permission.md`, step 4); the
/// round-trip test pins the parse/render name pairing against drift.
fn parse_permission(name: &str) -> Result<browser_protocol::Permission, String> {
  match name {
    "location" => Ok(browser_protocol::Permission::Geolocation),
    "camera" => Ok(browser_protocol::Permission::Camera),
    "microphone" => Ok(browser_protocol::Permission::Microphone),
    "notifications" => Ok(browser_protocol::Permission::Notifications),
    _ => Err(format!(
      "'{name}' is not a permission (expected one of: location, camera, microphone, notifications)"
    )),
  }
}

/// The user-facing name of a permission; the mirror of [`parse_permission`].
fn permission_name(permission: browser_protocol::Permission) -> &'static str {
  match permission {
    browser_protocol::Permission::Geolocation => "location",
    browser_protocol::Permission::Camera => "camera",
    browser_protocol::Permission::Microphone => "microphone",
    browser_protocol::Permission::Notifications => "notifications",
  }
}

/// The kind name of a JavaScript dialog — the word the `pending` listing
/// and the `dialog` grammar's answers use, mirroring [`permission_name`].
fn dialog_kind_name(kind: browser_protocol::DialogKind) -> &'static str {
  match kind {
    browser_protocol::DialogKind::Alert => "alert",
    browser_protocol::DialogKind::Confirm => "confirm",
    browser_protocol::DialogKind::Prompt => "prompt",
  }
}

/// A media-session action by its console name: the plain words a transport
/// control uses, mapped onto the W3C action set the protocol carries. The
/// error names every accepted word, like [`parse_permission`]; the pairing
/// is pinned against drift by `media_action_names_round_trip`.
fn parse_action(name: &str) -> Result<browser_protocol::MediaAction, String> {
  match name {
    "play" => Ok(browser_protocol::MediaAction::Play),
    "pause" => Ok(browser_protocol::MediaAction::Pause),
    "rewind" => Ok(browser_protocol::MediaAction::SeekBackward),
    "fastforward" => Ok(browser_protocol::MediaAction::SeekForward),
    "previous" => Ok(browser_protocol::MediaAction::PreviousTrack),
    "next" => Ok(browser_protocol::MediaAction::NextTrack),
    "skipad" => Ok(browser_protocol::MediaAction::SkipAd),
    "stop" => Ok(browser_protocol::MediaAction::Stop),
    _ => Err(format!(
      "'{name}' is not a media action (expected one of: play, pause, rewind, fastforward, previous, next, skipad, stop)"
    )),
  }
}

/// The console name of a media action; the mirror of [`parse_action`].
fn media_action_name(action: browser_protocol::MediaAction) -> &'static str {
  match action {
    browser_protocol::MediaAction::Play => "play",
    browser_protocol::MediaAction::Pause => "pause",
    browser_protocol::MediaAction::SeekBackward => "rewind",
    browser_protocol::MediaAction::SeekForward => "fastforward",
    browser_protocol::MediaAction::PreviousTrack => "previous",
    browser_protocol::MediaAction::NextTrack => "next",
    browser_protocol::MediaAction::SkipAd => "skipad",
    browser_protocol::MediaAction::Stop => "stop",
  }
}

/// A context-menu action by its console name — the word `menu <id> <action>`
/// accepts. The error names every accepted word, like [`parse_action`];
/// the pairing is pinned against drift by `menu_actions_round_trip`.
fn parse_menu_action(name: &str) -> Result<browser_protocol::ContextMenuAction, String> {
  match name {
    "back" => Ok(browser_protocol::ContextMenuAction::GoBack),
    "forward" => Ok(browser_protocol::ContextMenuAction::GoForward),
    "reload" => Ok(browser_protocol::ContextMenuAction::Reload),
    "copylink" => Ok(browser_protocol::ContextMenuAction::CopyLink),
    "openlink" => Ok(browser_protocol::ContextMenuAction::OpenLinkInNewTab),
    "copyimage" => Ok(browser_protocol::ContextMenuAction::CopyImageLink),
    "openimage" => Ok(browser_protocol::ContextMenuAction::OpenImageInNewTab),
    _ => Err(format!(
      "'{name}' is not a menu action (expected one of: back, forward, reload, copylink, openlink, copyimage, openimage)"
    )),
  }
}

/// The console name of a context-menu action; the mirror of [`parse_menu_action`].
fn menu_action_name(action: browser_protocol::ContextMenuAction) -> &'static str {
  match action {
    browser_protocol::ContextMenuAction::GoBack => "back",
    browser_protocol::ContextMenuAction::GoForward => "forward",
    browser_protocol::ContextMenuAction::Reload => "reload",
    browser_protocol::ContextMenuAction::CopyLink => "copylink",
    browser_protocol::ContextMenuAction::OpenLinkInNewTab => "openlink",
    browser_protocol::ContextMenuAction::CopyImageLink => "copyimage",
    browser_protocol::ContextMenuAction::OpenImageInNewTab => "openimage",
  }
}

/// Render a context menu's entries for the `pending` listing and `menu <id>`:
/// labels as the engine gave them, separators as rules, and a tag on an entry
/// the engine marked disabled. The answer grammar takes the action word, not
/// this line's position — no numbering here. Labels are engine-authored text
/// and render where the user decides, never on a log line.
fn menu_lines(items: &[browser_protocol::ContextMenuItem]) -> Vec<String> {
  items
    .iter()
    .map(|item| match item {
      browser_protocol::ContextMenuItem::Separator => "  ---".to_string(),
      browser_protocol::ContextMenuItem::Item { label, enabled, .. } => {
        let tag = if *enabled { "" } else { " [disabled]" };
        format!("  {label}{tag}")
      }
    })
    .collect()
}

/// Render a tab's reported media session for the `tabs` listing: what is
/// playing, by whom, from which album, and whether. Empty fields are
/// omitted, and the state tag appears only once content has stated one;
/// when nothing is reportable the summary is empty and the listing line
/// stays as it was.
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

/// A page-zoom level as typed at the prompt: any `f32` syntax, including
/// `nan`/`inf` spellings — those parse and are then refused by the seam's
/// zoom rule in `execute` with a reason, rather than being silently dropped
/// here. The grammar checks syntax; the range is policy.
fn parse_zoom(field: &str) -> Result<f32, String> {
  field
    .parse::<f32>()
    .map_err(|_| format!("'{field}' is not a zoom level (a number like 1.5)"))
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
    ReplCommand::Reload { id } => {
      if shell.reload(id) {
        (Outcome::Stay, format!("tab {id}: reloading"))
      } else {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      }
    }
    ReplCommand::Zoom { id, zoom } => {
      // The tab check comes first so an unknown id is named as such even
      // when the level would also have been refused.
      if !shell.has_tab(id) {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      } else if shell.set_page_zoom(id, zoom) {
        (Outcome::Stay, format!("tab {id}: zoom set to {zoom}"))
      } else {
        (
          Outcome::Stay,
          format!(
            "tab {id}: refused — page zoom must be a finite number from {} to {}",
            browser_protocol::MIN_PAGE_ZOOM,
            browser_protocol::MAX_PAGE_ZOOM
          ),
        )
      }
    }
    ReplCommand::MediaAction { id, action } => {
      if shell.notify_media_action(id, action) {
        (
          Outcome::Stay,
          format!("tab {id}: {} requested", media_action_name(action)),
        )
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
        // The same rule for the view's status text: appended only when the
        // page set one, never in a log line (content-supplied text).
        if let Some(status) = tab.map(|tab| tab.status_text.as_str()).filter(|s| !s.is_empty()) {
          line.push_str("  [status: ");
          line.push_str(status);
          line.push(']');
        }
        lines.push(line);
      }
      (Outcome::Stay, lines.join("\n"))
    }
    ReplCommand::Pending { id } => {
      if !shell.has_tab(id) {
        return (Outcome::Stay, format!("tab {id}: no such tab"));
      }
      let permissions = shell.pending_permissions(id);
      let authentications = shell.pending_authentications(id);
      let dialogs = shell.pending_dialogs(id);
      let menu = shell.pending_menu(id);
      if permissions.is_empty() && authentications.is_empty() && dialogs.is_empty() && menu.is_none() {
        return (Outcome::Stay, format!("tab {id}: no pending requests"));
      }
      let mut lines: Vec<String> = Vec::new();
      if !permissions.is_empty() {
        lines.push(format!("tab {id} is asking for:"));
        for permission in permissions {
          lines.push(format!("  {}", permission_name(permission)));
        }
      }
      if !authentications.is_empty() {
        // Numbered from 1, matching the `auth`/`cancel` grammar; the proxy
        // tag distinguishes a 407 challenge from an origin 401 at the same
        // url. The url is rendered because the user must recognise what the
        // page is asking credentials for — but never echoed into logs.
        lines.push(format!("tab {id} awaits credentials at:"));
        for (number, (url, for_proxy)) in authentications.iter().enumerate() {
          let proxy_tag = if *for_proxy { " [proxy]" } else { "" };
          lines.push(format!("  {}. {url}{proxy_tag}", number + 1));
        }
        lines.push(format!(
          "answer with `auth {id} <n> <user> <pass>` or cancel with `cancel {id} <n>`"
        ));
      }
      if !dialogs.is_empty() {
        // Numbered from 1, matching the `dialog` grammar. The message is
        // content-supplied text: it renders here, where the user must see
        // what the page is asking, and never into a log line. A prompt's
        // pre-filled entry shows too, so the user can tell what `ok`
        // without text would submit.
        lines.push(format!("tab {id} is showing:"));
        for (number, dialog) in dialogs.iter().enumerate() {
          let mut line = format!("  {}. {}", number + 1, dialog_kind_name(dialog.kind));
          if !dialog.message.is_empty() {
            line.push_str(": ");
            line.push_str(&dialog.message);
          }
          if dialog.kind == browser_protocol::DialogKind::Prompt && !dialog.default_value.is_empty() {
            line.push_str(&format!(" [default: {}]", dialog.default_value));
          }
          lines.push(line);
        }
        lines.push(format!(
          "answer with `dialog {id} <n> ok [text]` or cancel with `dialog {id} <n> cancel`"
        ));
      }
      if let Some(menu) = &menu {
        // Labels are engine-authored text: they render here, where the user
        // decides, and never ride a log line.
        lines.push(format!("tab {id} is showing a context menu:"));
        lines.extend(menu_lines(&menu.items));
        lines.push(format!(
          "answer with `menu {id} <action>` (see `help`) or dismiss with `menu {id} cancel`"
        ));
      }
      (Outcome::Stay, lines.join("\n"))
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
    ReplCommand::Auth {
      id,
      nth,
      username,
      password,
    } => {
      // The tab check comes first so an unknown id is named as such even
      // when the credentials would also have been refused (same ordering as
      // `zoom`). The credential cap is the seam's rule: refuse, never
      // truncate into wrong credentials — and never echo either field.
      if !shell.has_tab(id) {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      } else if !browser_protocol::is_valid_credentials(&username, &password) {
        (
          Outcome::Stay,
          format!(
            "tab {id}: refused — username and password are each at most {} bytes",
            browser_protocol::MAX_CREDENTIAL_LEN
          ),
        )
      } else {
        match shell.pending_authentications(id).get(nth - 1) {
          Some((url, for_proxy)) => {
            if shell.resolve_authentication(id, url.clone(), *for_proxy, Some((username, password))) {
              (
                Outcome::Stay,
                format!("tab {id}: credentials supplied for request {nth}"),
              )
            } else {
              (Outcome::Stay, format!("tab {id}: nothing pending for request {nth}"))
            }
          }
          None => (
            Outcome::Stay,
            format!("tab {id}: no request number {nth} (see `pending {id}`)"),
          ),
        }
      }
    }
    ReplCommand::CancelAuthentication { id, nth } => {
      if !shell.has_tab(id) {
        return (Outcome::Stay, format!("tab {id}: no such tab"));
      }
      match shell.pending_authentications(id).get(nth - 1) {
        Some((url, for_proxy)) => {
          if shell.resolve_authentication(id, url.clone(), *for_proxy, None) {
            (Outcome::Stay, format!("tab {id}: cancelled request {nth}"))
          } else {
            (Outcome::Stay, format!("tab {id}: nothing pending for request {nth}"))
          }
        }
        None => (
          Outcome::Stay,
          format!("tab {id}: no request number {nth} (see `pending {id}`)"),
        ),
      }
    }
    ReplCommand::Dialog {
      id,
      nth,
      accepted,
      text,
    } => {
      // The tab check comes first so an unknown id is named as such even
      // when the decision would also have been refused (same ordering as
      // `zoom` and `auth`). The seam's rules apply: refuse, never fabricate
      // an answer — and never echo the dialog's message text.
      if !shell.has_tab(id) {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      } else if let Some(text) = &text {
        if !browser_protocol::is_valid_prompt_text(text) {
          (
            Outcome::Stay,
            format!(
              "tab {id}: refused — a prompt answer is at most {} bytes",
              browser_protocol::MAX_PROMPT_TEXT_LEN
            ),
          )
        } else {
          answer_dialog(shell, id, nth, accepted, Some(text.clone()))
        }
      } else {
        answer_dialog(shell, id, nth, accepted, None)
      }
    }
    ReplCommand::Menu { id, choice } => {
      // The tab check comes first so an unknown id is named as such even
      // when the answer would also have found nothing held (same ordering as
      // `dialog` and `auth`). Labels render only under `pending`, never in
      // this reply — the action word names the outcome.
      if !shell.has_tab(id) {
        (Outcome::Stay, format!("tab {id}: no such tab"))
      } else {
        match choice {
          MenuChoice::List => match shell.pending_menu(id) {
            Some(menu) => {
              let mut lines = menu_lines(&menu.items);
              lines.push(format!(
                "answer with `menu {id} <action>` (see `help`) or dismiss with `menu {id} cancel`"
              ));
              (Outcome::Stay, lines.join("\n"))
            }
            None => (
              Outcome::Stay,
              format!("tab {id}: no context menu open (see `pending {id}`)"),
            ),
          },
          MenuChoice::Select(action) => {
            let name = menu_action_name(action);
            // Read the held id out first: `resolve_menu` needs `&mut self`,
            // which the matched borrow would hold.
            let held_id = shell.pending_menu(id).map(|menu| menu.menu_id);
            match held_id {
              Some(menu_id) if shell.resolve_menu(id, menu_id, Some(action)) => {
                (Outcome::Stay, format!("tab {id}: menu answered with {name}"))
              }
              Some(_) => (
                Outcome::Stay,
                format!("tab {id}: refused — that selection was not carried"),
              ),
              None => (
                Outcome::Stay,
                format!("tab {id}: no context menu open (see `pending {id}`)"),
              ),
            }
          }
          MenuChoice::Dismiss => {
            let held_id = shell.pending_menu(id).map(|menu| menu.menu_id);
            match held_id {
              Some(menu_id) if shell.resolve_menu(id, menu_id, None) => {
                (Outcome::Stay, format!("tab {id}: dismissed the context menu"))
              }
              Some(_) => (
                Outcome::Stay,
                format!("tab {id}: refused — that dismissal was not carried"),
              ),
              None => (
                Outcome::Stay,
                format!("tab {id}: no context menu open (see `pending {id}`)"),
              ),
            }
          }
        }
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
        if browser_config::takes_effect_at_launch(&key) {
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

/// Apply a dialog decision to the nth pending dialog of a tab (1-based, as
/// `pending` numbers them). Every outcome is named, including the refusals
/// a user can act on: a prompt accept needs its entry, and a kind that
/// cannot express the decision says so instead of failing silently. The
/// dialog's message text is never echoed here.
fn answer_dialog(
  shell: &mut ConsoleShell,
  id: browser_protocol::ViewId,
  nth: usize,
  accepted: bool,
  text: Option<String>,
) -> (Outcome, String) {
  match shell.pending_dialogs(id).get(nth - 1) {
    // A prompt accept without an entry is the one refusal worth spelling
    // out: the fix is typing the text, and the hint carries the exact
    // command shape.
    Some(pending) if pending.kind == browser_protocol::DialogKind::Prompt && accepted && text.is_none() => (
      Outcome::Stay,
      format!("tab {id}: dialog {nth} is a prompt — accepting needs the entry: `dialog {id} {nth} ok <text>`"),
    ),
    Some(pending) => {
      if shell.resolve_dialog(id, pending.dialog_id, accepted, text) {
        (Outcome::Stay, format!("tab {id}: answered dialog {nth}"))
      } else {
        // Unreachable in practice — the decision was just judged against
        // the same held record — but a refusal must never read as success.
        (
          Outcome::Stay,
          format!(
            "tab {id}: refused — {} cannot take that decision",
            dialog_kind_name(pending.kind)
          ),
        )
      }
    }
    None => (
      Outcome::Stay,
      format!("tab {id}: no dialog number {nth} (see `pending {id}`)"),
    ),
  }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
#[path = "tests/repl.rs"]
mod tests;
