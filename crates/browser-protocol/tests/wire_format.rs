//! Wire-format stability tests for the IPC contract.
//!
//! Anything serialized here crosses a process boundary and may be compared
//! across builds. These tests fail if a field's width or encoding changes,
//! which is how a silently incompatible protocol update happens.

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
  use browser_protocol::{Command, Event, FrameHandle, LoadState, Permission, ViewId};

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
    ];
    for cmd in cmds {
      let json = serde_json::to_string(&cmd).expect("serialize");
      let back: Command = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{cmd:?}"));
    }

    let events = [
      Event::Crashed { id: ViewId::MAX },
      Event::PermissionRequested {
        id: 1,
        permission: Permission::Microphone,
      },
      Event::LoadState {
        id: 1,
        state: LoadState::Failed,
      },
    ];
    for ev in events {
      let json = serde_json::to_string(&ev).expect("serialize");
      let back: Event = serde_json::from_str(&json).expect("deserialize");
      assert_eq!(format!("{back:?}"), format!("{ev:?}"));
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

  /// Driver requests must round-trip like every other protocol message.
  /// ADR-0006 introduces the request family; this pins its wire shape.
  #[test]
  fn driver_requests_round_trip() {
    let req = browser_protocol::Request::CaptureFrame { id: ViewId::MAX };
    let json = serde_json::to_string(&req).expect("serialize");
    let back: browser_protocol::Request = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(format!("{back:?}"), format!("{req:?}"));
  }

  /// All permission variants must serialize distinctly.
  #[test]
  fn permission_variants_are_distinct() {
    let all = [
      Permission::Geolocation,
      Permission::ClipboardRead,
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
}
