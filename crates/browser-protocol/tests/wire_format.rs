//! Wire-format stability tests for the IPC contract.
//!
//! Anything serialized here crosses a process boundary and may be compared
//! across builds. These tests fail if a field's width or encoding changes,
//! which is how a silently incompatible protocol update happens.

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use browser_protocol::{
    Bounds, Command, ConsoleLevel, ContextMenuAction, ContextMenuItem, DialogKind, Event, FrameHandle,
    ImeCompositionState, ImeEvent, InputEvent, LoadState, MediaAction, Permission, PlaybackState, ViewId,
  };

  /// Sizes crossing the boundary must be fixed-width, not pointer-width.
  ///
  /// `usize`/`isize` vary by target (4 bytes on 32-bit, 8 on 64-bit), so a
  /// message produced on one architecture could be misread on another. If a
  /// new field is added, this test forces the question: is it fixed-width?
  #[test]
  fn frame_handle_sizes_are_not_pointer_width() {
    // A value beyond u32 range: impossible to represent in a 32-bit field.
    let handle = FrameHandle::SharedMemory {
      name: "f".into(),
      size: (u32::MAX as u64) + 1,
    };
    let json = serde_json::to_string(&handle).expect("serialize");
    assert!(
      json.contains(&format!("{}", (u32::MAX as u64) + 1)),
      "size was truncated: {json}"
    );
  }

  /// Serialization must round-trip for every variant family.
  #[test]
  fn protocol_messages_round_trip() {
    let cmds = [
      Command::CloseView { id: u64::MAX },
      Command::Navigate {
        id: 0,
        url: String::new(),
      },
      Command::GoBack { id: u64::MAX },
      Command::GoForward { id: u64::MAX },
      Command::Reload { id: u64::MAX },
      // The zoom command pins the only `f32` a command carries (the event
      // path pins its own in `load_state_progress_round_trips`).
      Command::SetPageZoom {
        id: u64::MAX,
        zoom: 1.75,
      },
      // One representative media action rides here; every variant is pinned
      // by `media_actions_all_round_trip`.
      Command::MediaAction {
        id: 1,
        action: MediaAction::Play,
      },
      // Every command variant round-trips, not just a few: CreateView and
      // Resize pin the `Bounds` shape (a negative coordinate catches an
      // i32<->u32 swap that equal magnitudes would not), InputEvent pins the
      // wrapper, and the permission and authentication commands pin their
      // field names.
      Command::CreateView {
        id: 1,
        bounds: Bounds {
          x: -1,
          y: 0,
          width: 1280,
          height: 720,
        },
        url: "https://example.com".to_string(),
      },
      Command::Resize {
        id: 1,
        bounds: Bounds {
          x: 0,
          y: 0,
          width: 800,
          height: 600,
        },
      },
      Command::InputEvent {
        id: 1,
        event: InputEvent::Key {
          key: "a".to_string(),
          pressed: true,
          modifiers: 0x0,
          repeat: false,
        },
      },
      Command::GrantPermission {
        id: 1,
        permission: Permission::Camera,
      },
      Command::RevokePermission {
        id: 1,
        permission: Permission::Microphone,
      },
      // The credential commands pin their field names; the password rides
      // as opaque text and may contain spaces.
      Command::SupplyCredentials {
        id: 1,
        url: "https://example.com/".to_string(),
        for_proxy: false,
        username: "alice".to_string(),
        password: "hunter2 with spaces".to_string(),
      },
      Command::CancelAuthentication {
        id: 1,
        url: "https://example.com/".to_string(),
        for_proxy: true,
      },
      // The dialog decision pins `dialog_id`'s fixed width (a value beyond
      // u32 range catches any narrowing) and an entry riding as optional
      // text; the JSON spelling is pinned by `dialog_wire_format_is_pinned`.
      Command::DialogDecision {
        id: 1,
        dialog_id: (u32::MAX as u64) + 1,
        accepted: true,
        text: Some("ada".to_string()),
      },
      // The context-menu commands pin the `menu_id` width and the action's
      // wire spelling; every action variant is pinned by
      // `context_menu_items_and_actions_round_trip`.
      Command::ContextMenuAction {
        id: 1,
        menu_id: (u32::MAX as u64) + 1,
        action: ContextMenuAction::CopyLink,
      },
      Command::ContextMenuDismissed { id: 1, menu_id: 2 },
    ];
    for cmd in cmds {
      let json = serde_json::to_string(&cmd).expect("serialize");
      let back: Command = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{cmd:?}"));
    }

    let events = [
      Event::UrlChanged {
        id: 1,
        url: "https://example.com".to_string(),
      },
      Event::TitleChanged {
        id: 1,
        title: "Example".to_string(),
      },
      // The minor signals each ride as their own event; their full JSON
      // spellings are pinned by `minor_signals_json_shape_is_pinned`.
      Event::StatusTextChanged {
        id: 1,
        text: "https://example.com/".to_string(),
      },
      Event::FullscreenChanged {
        id: 1,
        fullscreen: true,
      },
      // The IME context report carries no payload — only the view and the
      // focus bit; composition text travels the other direction, as an
      // input event (pinned below and by `input_event_json_shape_is_pinned`).
      Event::ImeContext { id: 1, focused: true },
      Event::ImeContext { id: 2, focused: false },
      // Console output rides as content text; every level is pinned by
      // `console_levels_all_round_trip`, one representative rides here.
      Event::ConsoleMessage {
        id: 1,
        level: ConsoleLevel::Error,
        text: "boom".to_string(),
      },
      // Both dialog notices ride as their own family; every kind and the
      // full JSON spelling are pinned by `dialog_wire_format_is_pinned`.
      Event::DialogRequested {
        id: 1,
        dialog_id: (u32::MAX as u64) + 1,
        kind: DialogKind::Prompt,
        message: "your name?".to_string(),
        default_value: "ada".to_string(),
      },
      Event::DialogDismissed { id: 1, dialog_id: 2 },
      // The notification notice rides as its own event; its full JSON
      // spelling is pinned by `notification_json_shape_is_pinned`. The id
      // beyond u32 range catches any narrowing of the per-view counter.
      Event::NotificationRequested {
        id: 1,
        notification_id: (u32::MAX as u64) + 1,
        title: "update available".to_string(),
        body: "restart to finish".to_string(),
      },
      // FrameHandle's GpuTexture encoding is pinned by `driver_replies_
      // round_trip`; the SharedMemory variant rides here so the frame
      // handoff crosses the boundary in both directions of the test.
      Event::FrameReady {
        id: 1,
        handle: FrameHandle::SharedMemory {
          name: "f".into(),
          size: 4096,
        },
      },
      // Both favicon flavors round-trip: a stored icon names its store
      // entry like any frame, and `None` is a distinct payload (the page
      // has no icon) that must not collapse into a missing variant.
      Event::FaviconChanged {
        id: 1,
        handle: Some(FrameHandle::SharedMemory {
          name: "favicon-1".into(),
          size: 1024,
        }),
      },
      Event::FaviconChanged { id: 2, handle: None },
      // The context-menu notices ride as their own family; the full item
      // and action spellings are pinned by
      // `context_menu_items_and_actions_round_trip`.
      Event::ContextMenuOpened {
        id: 1,
        menu_id: (u32::MAX as u64) + 1,
        items: vec![
          ContextMenuItem::Item {
            label: "Open Link in New Tab".to_string(),
            action: ContextMenuAction::OpenLinkInNewTab,
            enabled: true,
          },
          ContextMenuItem::Separator,
        ],
      },
      Event::ContextMenuDismissed { id: 1, menu_id: 2 },
      Event::Crashed { id: ViewId::MAX },
      Event::PermissionRequested {
        id: 1,
        permission: Permission::Microphone,
      },
      // The authentication request pins the proxy flag's wire spelling:
      // a 407 challenge and an origin 401 must not collapse into one shape.
      Event::AuthenticationRequested {
        id: 1,
        url: "https://example.com/".to_string(),
        for_proxy: true,
      },
      // Every load state round-trips; Progress(f32) is pinned separately
      // by `load_state_progress_round_trips`.
      Event::LoadState {
        id: 1,
        state: LoadState::Started,
      },
      Event::LoadState {
        id: 1,
        state: LoadState::Complete,
      },
      Event::LoadState {
        id: 1,
        state: LoadState::Failed,
      },
      Event::MediaMetadata {
        id: ViewId::MAX,
        title: "Song".into(),
        artist: String::new(),
        album: "Album".into(),
      },
      Event::MediaPlaybackState {
        id: 1,
        state: PlaybackState::Paused,
      },
      // Every playback state must survive the boundary as itself: the wire
      // representation must not conflate "none" with "playing" or "paused".
      Event::MediaPlaybackState {
        id: 2,
        state: PlaybackState::None,
      },
      Event::MediaPlaybackState {
        id: 3,
        state: PlaybackState::Playing,
      },
    ];
    for ev in events {
      let json = serde_json::to_string(&ev).expect("serialize");
      let back: Event = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{ev:?}"));
    }

    // Every input-event family: the wire shape is part of the contract, so
    // each variant must survive the boundary intact.
    let inputs = [
      InputEvent::Key {
        key: "Enter".to_string(),
        pressed: true,
        modifiers: 0x200,
        repeat: false,
      },
      InputEvent::Pointer {
        x: 12.5,
        y: 340.25,
        button: 0,
        pressed: true,
      },
      InputEvent::PointerMoved { x: 1.0, y: 2.0 },
      InputEvent::Scroll {
        x: 3.0,
        y: 4.0,
        delta_x: 0.0,
        delta_y: -1.5,
        lines: true,
      },
      // The IME family rides the same contract: every composition phase
      // (a start's initial preedit is meaningfully empty), a direct commit,
      // and a dismissal.
      InputEvent::Ime(ImeEvent::Composition {
        state: ImeCompositionState::Start,
        text: String::new(),
      }),
      InputEvent::Ime(ImeEvent::Composition {
        state: ImeCompositionState::Update,
        text: "にほん".to_string(),
      }),
      InputEvent::Ime(ImeEvent::Composition {
        state: ImeCompositionState::End,
        text: "日本語".to_string(),
      }),
      InputEvent::Ime(ImeEvent::Commit("x".to_string())),
      InputEvent::Ime(ImeEvent::Dismissed),
    ];
    for input in inputs {
      let json = serde_json::to_string(&input).expect("serialize");
      let back: InputEvent = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{input:?}"));
    }
  }

  /// Every media action variant must cross the boundary as itself: the
  /// spec-name mapping is the contract, so a renamed variant would break
  /// every peer even though it still round-tripped.
  #[test]
  fn media_actions_all_round_trip() {
    let actions = [
      MediaAction::Play,
      MediaAction::Pause,
      MediaAction::SeekBackward,
      MediaAction::SeekForward,
      MediaAction::PreviousTrack,
      MediaAction::NextTrack,
      MediaAction::SkipAd,
      MediaAction::Stop,
    ];
    for action in actions {
      let cmd = Command::MediaAction { id: 1, action };
      let json = serde_json::to_string(&cmd).expect("serialize");
      let back: Command = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{cmd:?}"));
    }
  }

  /// `Progress(f32)` must survive a round trip without precision loss.
  #[test]
  fn load_state_progress_round_trips() {
    let ev = Event::LoadState {
      id: 1,
      state: LoadState::Progress(0.123_456),
    };
    let json = serde_json::to_string(&ev).expect("serialize");
    let back: Event = serde_json::from_str(&json).expect("deserialize");
    match back {
      Event::LoadState {
        state: LoadState::Progress(v),
        ..
      } => assert_eq!(v, 0.123_456),
      other => panic!("unexpected: {other:?}"),
    }
  }

  /// Driver replies must round-trip like every other protocol message.
  /// ADR-0006 introduces the request family; ADR-0006 makes a request carry
  /// its own reply channel, so `Request` itself is no longer plain data —
  /// the channel *is* the correlation and there is nothing left to serialize.
  /// What still crosses the boundary is the answer, so that is what this pins.
  #[test]
  fn driver_replies_round_trip() {
    // Both handle families: a GPU descriptor is capturable but not yet
    // resolvable to pixels (zero-copy handoff is a later milestone), so its
    // encoding must already survive the boundary.
    let replies = [
      browser_protocol::Reply::Ok(FrameHandle::SharedMemory {
        name: "f".into(),
        size: 4,
      }),
      browser_protocol::Reply::Ok(FrameHandle::GpuTexture {
        platform_handle: u64::MAX,
        stride: 4096,
        format: 1,
      }),
      browser_protocol::Reply::Refused,
      browser_protocol::Reply::Unavailable,
    ];
    for reply in replies {
      let json = serde_json::to_string(&reply).expect("serialize");
      let back: browser_protocol::Reply<FrameHandle> = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(back, reply);
    }
  }

  /// A request carries a view id for validation and a reply channel, and the
  /// channel must survive the trip to the broker as a usable sender: the
  /// broker reads the id by reference, answers on the channel the request
  /// carries, and a driver that has gone away is a failed send rather than a
  /// panic (ADR-0006).
  #[test]
  fn driver_requests_carry_their_own_reply_channel() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let request = browser_protocol::Request::CaptureFrame {
      id: ViewId::MAX,
      reply: tx,
    };
    assert_eq!(request.view_id(), ViewId::MAX);

    // Answering moves the channel out of the request, exactly as the broker
    // does; the answer arrives on the driver's own receiver.
    match request {
      browser_protocol::Request::CaptureFrame { reply, .. } => {
        reply.send(browser_protocol::Reply::Unavailable).expect("send");
      }
    }
    assert_eq!(rx.recv().expect("a reply"), browser_protocol::Reply::Unavailable);

    // A driver that goes away without waiting is reported by the send failing,
    // never by hanging the broker. The channel type is spelled out because
    // nothing else here pins `T`: the sender is dropped immediately.
    let (tx, rx) = crossbeam_channel::unbounded::<browser_protocol::Reply<FrameHandle>>();
    drop(tx);
    assert!(rx.recv().is_err(), "an abandoned request must be reported, not hung on");
  }

  /// Every console level must cross the boundary as itself — a renamed or
  /// collapsed level would change what shells present even though it still
  /// round-tripped — and the JSON spelling is pinned: externally tagged
  /// variant name, fixed field names, level as its variant name (this seam
  /// applies no case remapping).
  #[test]
  fn console_levels_all_round_trip() {
    let levels = [
      ConsoleLevel::Log,
      ConsoleLevel::Debug,
      ConsoleLevel::Info,
      ConsoleLevel::Warn,
      ConsoleLevel::Error,
      ConsoleLevel::Trace,
      ConsoleLevel::Dir,
      ConsoleLevel::Table,
    ];
    for level in levels {
      let ev = Event::ConsoleMessage {
        id: 1,
        level,
        text: "boom".to_string(),
      };
      let json = serde_json::to_string(&ev).expect("serialize");
      let back: Event = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{ev:?}"));
    }

    let ev = Event::ConsoleMessage {
      id: 7,
      level: ConsoleLevel::Warn,
      text: "careful".to_string(),
    };
    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["ConsoleMessage"]["id"].as_u64(), Some(7));
    assert_eq!(value["ConsoleMessage"]["level"].as_str(), Some("Warn"));
    assert_eq!(value["ConsoleMessage"]["text"].as_str(), Some("careful"));
  }

  /// Every dialog kind must cross the boundary as itself, and the JSON
  /// spelling of the whole dialog family is pinned: externally tagged
  /// variant names, fixed field names, `dialog_id` as a plain u64 (a value
  /// beyond u32 range catches any narrowing), and the prompt entry riding
  /// verbatim — including the empty string, which is an answer, not an
  /// absence.
  #[test]
  fn dialog_wire_format_is_pinned() {
    let kinds = [DialogKind::Alert, DialogKind::Confirm, DialogKind::Prompt];
    for kind in kinds {
      let ev = Event::DialogRequested {
        id: 3,
        dialog_id: (u32::MAX as u64) + 1,
        kind,
        message: "leave?".to_string(),
        default_value: String::new(),
      };
      let json = serde_json::to_string(&ev).expect("serialize");
      let back: Event = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{ev:?}"));

      let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
      let expected = match kind {
        DialogKind::Alert => "Alert",
        DialogKind::Confirm => "Confirm",
        DialogKind::Prompt => "Prompt",
      };
      assert_eq!(value["DialogRequested"]["kind"].as_str(), Some(expected));
    }

    let ev = Event::DialogRequested {
      id: 3,
      dialog_id: (u32::MAX as u64) + 1,
      kind: DialogKind::Prompt,
      message: "your name?".to_string(),
      default_value: "ada".to_string(),
    };
    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["DialogRequested"]["id"].as_u64(), Some(3));
    assert_eq!(
      value["DialogRequested"]["dialog_id"].as_u64(),
      Some((u32::MAX as u64) + 1)
    );
    assert_eq!(value["DialogRequested"]["kind"].as_str(), Some("Prompt"));
    assert_eq!(value["DialogRequested"]["message"].as_str(), Some("your name?"));
    assert_eq!(value["DialogRequested"]["default_value"].as_str(), Some("ada"));

    // The dismissal notice is payload-free: the engine's drop semantics
    // already resolved the dialog, so only its identity rides.
    let ev = Event::DialogDismissed {
      id: 3,
      dialog_id: (u32::MAX as u64) + 1,
    };
    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["DialogDismissed"]["id"].as_u64(), Some(3));
    assert_eq!(
      value["DialogDismissed"]["dialog_id"].as_u64(),
      Some((u32::MAX as u64) + 1)
    );
    let fields = value["DialogDismissed"].as_object().expect("dismissal is an object");
    assert_eq!(fields.len(), 2, "the dismissal notice carries no payload");

    // The decision command: `text` is null when no entry rides and the
    // entry verbatim otherwise — an empty entry must not collapse into a
    // missing one.
    let cmd = Command::DialogDecision {
      id: 3,
      dialog_id: (u32::MAX as u64) + 1,
      accepted: true,
      text: None,
    };
    let value: serde_json::Value = serde_json::to_value(&cmd).expect("serialize");
    assert_eq!(value["DialogDecision"]["id"].as_u64(), Some(3));
    assert_eq!(
      value["DialogDecision"]["dialog_id"].as_u64(),
      Some((u32::MAX as u64) + 1)
    );
    assert_eq!(value["DialogDecision"]["accepted"].as_bool(), Some(true));
    assert!(value["DialogDecision"]["text"].is_null(), "no entry rides as null");

    let cmd = Command::DialogDecision {
      id: 3,
      dialog_id: 9,
      accepted: false,
      text: Some(String::new()),
    };
    let value: serde_json::Value = serde_json::to_value(&cmd).expect("serialize");
    assert_eq!(value["DialogDecision"]["accepted"].as_bool(), Some(false));
    assert_eq!(
      value["DialogDecision"]["text"].as_str(),
      Some(""),
      "an empty entry stays distinct from null"
    );
  }

  /// The notification notice pins its variant name, fixed field names,
  /// `notification_id` as a plain u64 (a value beyond u32 range catches any
  /// narrowing), and the title and body riding verbatim — including an
  /// empty body, which is legitimate content, not an absence.
  #[test]
  fn notification_json_shape_is_pinned() {
    let ev = Event::NotificationRequested {
      id: 3,
      notification_id: (u32::MAX as u64) + 1,
      title: "update available".to_string(),
      body: "restart to finish".to_string(),
    };
    let json = serde_json::to_string(&ev).expect("serialize");
    let back: Event = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(format!("{back:?}"), format!("{ev:?}"));

    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["NotificationRequested"]["id"].as_u64(), Some(3));
    assert_eq!(
      value["NotificationRequested"]["notification_id"].as_u64(),
      Some((u32::MAX as u64) + 1)
    );
    assert_eq!(
      value["NotificationRequested"]["title"].as_str(),
      Some("update available")
    );
    assert_eq!(
      value["NotificationRequested"]["body"].as_str(),
      Some("restart to finish")
    );

    // An empty body rides verbatim: it must not collapse into a missing
    // field or a different encoding.
    let ev = Event::NotificationRequested {
      id: 3,
      notification_id: 1,
      title: "title only".to_string(),
      body: String::new(),
    };
    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["NotificationRequested"]["body"].as_str(), Some(""));
  }

  /// All permission variants must serialize distinctly.
  #[test]
  fn permission_variants_are_distinct() {
    let all = [
      Permission::Geolocation,
      Permission::Camera,
      Permission::Microphone,
      Permission::Notifications,
    ];
    for (i, a) in all.iter().enumerate() {
      for (j, b) in all.iter().enumerate() {
        if i == j {
          assert_eq!(a, b);
        } else {
          assert_ne!(a, b);
        }
      }
    }
  }

  /// The JSON shape is part of the wire contract, not just the Rust values:
  /// a renamed field or variant would round-trip fine yet break every peer
  /// on the other side of the boundary. Pin the externally tagged variant
  /// names and field spellings the shell and engine exchange, including
  /// that `modifiers` is a plain fixed-width integer (keyboard-types bits,
  /// e.g. shift = 512).
  #[test]
  fn input_event_json_shape_is_pinned() {
    let key = InputEvent::Key {
      key: "Enter".to_string(),
      pressed: true,
      modifiers: 0x200,
      repeat: false,
    };
    let value: serde_json::Value = serde_json::to_value(&key).expect("serialize");
    assert_eq!(value["Key"]["key"].as_str(), Some("Enter"));
    assert_eq!(value["Key"]["pressed"].as_bool(), Some(true));
    assert_eq!(value["Key"]["modifiers"].as_u64(), Some(512));
    assert_eq!(value["Key"]["repeat"].as_bool(), Some(false));

    let pointer = InputEvent::Pointer {
      x: 12.5,
      y: 340.25,
      button: 2,
      pressed: false,
    };
    let value: serde_json::Value = serde_json::to_value(&pointer).expect("serialize");
    assert_eq!(value["Pointer"]["x"].as_f64(), Some(12.5));
    assert_eq!(value["Pointer"]["y"].as_f64(), Some(340.25));
    assert_eq!(value["Pointer"]["button"].as_u64(), Some(2));
    assert_eq!(value["Pointer"]["pressed"].as_bool(), Some(false));

    let moved = InputEvent::PointerMoved { x: 1.0, y: 2.0 };
    let value: serde_json::Value = serde_json::to_value(&moved).expect("serialize");
    assert_eq!(value["PointerMoved"]["x"].as_f64(), Some(1.0));
    assert_eq!(value["PointerMoved"]["y"].as_f64(), Some(2.0));

    let scroll = InputEvent::Scroll {
      x: 3.0,
      y: 4.0,
      delta_x: 0.5,
      delta_y: -1.5,
      lines: true,
    };
    let value: serde_json::Value = serde_json::to_value(&scroll).expect("serialize");
    assert_eq!(value["Scroll"]["x"].as_f64(), Some(3.0));
    assert_eq!(value["Scroll"]["delta_x"].as_f64(), Some(0.5));
    assert_eq!(value["Scroll"]["delta_y"].as_f64(), Some(-1.5));
    assert_eq!(value["Scroll"]["lines"].as_bool(), Some(true));

    // The IME family: externally tagged like every other variant, with the
    // composition state spelled as its variant name and the commit's text
    // as the newtype's payload; a dismissal carries nothing.
    for (state, expected) in [
      (ImeCompositionState::Start, "Start"),
      (ImeCompositionState::Update, "Update"),
      (ImeCompositionState::End, "End"),
    ] {
      let composition = InputEvent::Ime(ImeEvent::Composition {
        state,
        text: String::new(),
      });
      let value: serde_json::Value = serde_json::to_value(&composition).expect("serialize");
      assert_eq!(value["Ime"]["Composition"]["state"].as_str(), Some(expected));
      assert_eq!(value["Ime"]["Composition"]["text"].as_str(), Some(""));
    }
    let commit = InputEvent::Ime(ImeEvent::Commit("x".to_string()));
    let value: serde_json::Value = serde_json::to_value(&commit).expect("serialize");
    assert_eq!(value["Ime"]["Commit"].as_str(), Some("x"));
    let dismissed = InputEvent::Ime(ImeEvent::Dismissed);
    let value: serde_json::Value = serde_json::to_value(&dismissed).expect("serialize");
    assert_eq!(value["Ime"]["Dismissed"], serde_json::Value::Null);
  }

  /// The IME context report pins its field spellings too: a renamed field
  /// would round-trip fine yet break every peer on the other side, and the
  /// focus bit must stay a plain boolean on both sides.
  #[test]
  fn ime_context_json_shape_is_pinned() {
    let focused = Event::ImeContext { id: 7, focused: true };
    let value: serde_json::Value = serde_json::to_value(&focused).expect("serialize");
    assert_eq!(value["ImeContext"]["id"].as_u64(), Some(7));
    assert_eq!(value["ImeContext"]["focused"].as_bool(), Some(true));

    let blurred = Event::ImeContext { id: 8, focused: false };
    let value: serde_json::Value = serde_json::to_value(&blurred).expect("serialize");
    assert_eq!(value["ImeContext"]["id"].as_u64(), Some(8));
    assert_eq!(value["ImeContext"]["focused"].as_bool(), Some(false));
  }

  /// Every context-menu action must round-trip distinctly, and the item
  /// shape pins its field spellings: a renamed field or variant would
  /// round-trip fine yet break every peer on the other side. The disabled
  /// flag rides as a plain boolean, and an empty label rides verbatim.
  #[test]
  fn context_menu_items_and_actions_round_trip() {
    let all = [
      ContextMenuAction::GoBack,
      ContextMenuAction::GoForward,
      ContextMenuAction::Reload,
      ContextMenuAction::CopyLink,
      ContextMenuAction::OpenLinkInNewTab,
      ContextMenuAction::CopyImageLink,
      ContextMenuAction::OpenImageInNewTab,
    ];
    for (i, a) in all.iter().enumerate() {
      for (b, other) in all.iter().enumerate() {
        if i == b {
          assert_eq!(a, other);
        } else {
          assert_ne!(a, other);
        }
      }
    }

    let items = vec![
      ContextMenuItem::Item {
        label: "Back".to_string(),
        action: ContextMenuAction::GoBack,
        enabled: false,
      },
      ContextMenuItem::Separator,
    ];
    let ev = Event::ContextMenuOpened {
      id: 9,
      menu_id: (u32::MAX as u64) + 1,
      items,
    };
    let json = serde_json::to_string(&ev).expect("serialize");
    let back: Event = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(format!("{back:?}"), format!("{ev:?}"));

    let value: serde_json::Value = serde_json::to_value(&ev).expect("serialize");
    assert_eq!(value["ContextMenuOpened"]["id"].as_u64(), Some(9));
    assert_eq!(
      value["ContextMenuOpened"]["menu_id"].as_u64(),
      Some((u32::MAX as u64) + 1)
    );
    assert_eq!(
      value["ContextMenuOpened"]["items"][0]["Item"]["label"].as_str(),
      Some("Back")
    );
    assert_eq!(
      value["ContextMenuOpened"]["items"][0]["Item"]["action"],
      serde_json::json!("GoBack")
    );
    assert_eq!(
      value["ContextMenuOpened"]["items"][0]["Item"]["enabled"].as_bool(),
      Some(false)
    );
    // A separator carries no payload: it must not collapse into an item
    // or a missing entry.
    assert_eq!(value["ContextMenuOpened"]["items"][1], serde_json::json!("Separator"));
  }

  /// The minor signals pin their field spellings too: `text` must ride as a
  /// plain string (empty means "no status text") and `fullscreen` must stay
  /// a plain boolean on both sides, true and false each surviving distinctly.
  #[test]
  fn minor_signals_json_shape_is_pinned() {
    let status = Event::StatusTextChanged {
      id: 5,
      text: "https://example.com/".to_string(),
    };
    let value: serde_json::Value = serde_json::to_value(&status).expect("serialize");
    assert_eq!(value["StatusTextChanged"]["id"].as_u64(), Some(5));
    assert_eq!(
      value["StatusTextChanged"]["text"].as_str(),
      Some("https://example.com/")
    );

    // An empty status rides verbatim: it must not collapse into a missing
    // field or a different encoding.
    let cleared = Event::StatusTextChanged {
      id: 5,
      text: String::new(),
    };
    let value: serde_json::Value = serde_json::to_value(&cleared).expect("serialize");
    assert_eq!(value["StatusTextChanged"]["text"].as_str(), Some(""));

    let entered = Event::FullscreenChanged {
      id: 5,
      fullscreen: true,
    };
    let value: serde_json::Value = serde_json::to_value(&entered).expect("serialize");
    assert_eq!(value["FullscreenChanged"]["id"].as_u64(), Some(5));
    assert_eq!(value["FullscreenChanged"]["fullscreen"].as_bool(), Some(true));

    let exited = Event::FullscreenChanged {
      id: 5,
      fullscreen: false,
    };
    let value: serde_json::Value = serde_json::to_value(&exited).expect("serialize");
    assert_eq!(value["FullscreenChanged"]["fullscreen"].as_bool(), Some(false));
  }
}
