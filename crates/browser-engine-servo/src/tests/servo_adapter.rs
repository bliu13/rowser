use super::*;

/// A protocol key becomes a Servo keyboard event: the state comes from
/// `pressed`, modifiers are rebuilt from keyboard-types bits, repeat is
/// verbatim, composing is always false, and the physical code is
/// Unidentified (the protocol carries no physical-key information).
#[test]
fn keys_become_servo_keyboard_events() {
  let press = servo_input_event(&browser_protocol::InputEvent::Key {
    key: "Enter".to_string(),
    pressed: true,
    modifiers: 0x249, // shift | control | alt | meta (keyboard-types bits)
    repeat: true,
  })
  .expect("named keys parse");
  match press {
    ServoInputEvent::Keyboard(keyboard) => {
      assert_eq!(keyboard.event.state, KeyState::Down);
      assert_eq!(keyboard.event.key, servo::Key::Named(servo::NamedKey::Enter));
      assert_eq!(keyboard.event.code, Code::Unidentified);
      assert_eq!(keyboard.event.location, Location::Standard);
      assert_eq!(keyboard.event.modifiers, Modifiers::from_bits_truncate(0x249));
      assert!(keyboard.event.repeat);
      assert!(!keyboard.event.is_composing);
    }
    other => panic!("unexpected: {other:?}"),
  }

  // A released character key travels as Up, repeat cleared.
  let release = servo_input_event(&browser_protocol::InputEvent::Key {
    key: "a".to_string(),
    pressed: false,
    modifiers: 0,
    repeat: false,
  })
  .expect("character keys parse");
  match release {
    ServoInputEvent::Keyboard(keyboard) => {
      assert_eq!(keyboard.event.state, KeyState::Up);
      assert_eq!(keyboard.event.key, servo::Key::Character("a".into()));
      assert!(!keyboard.event.repeat);
    }
    other => panic!("unexpected: {other:?}"),
  }
}

/// Named keys the engine routes editing through (Enter, Backspace, Tab)
/// parse on both press and release, so a focused field hears its full key
/// cycle instead of an orphaned release.
#[test]
fn named_editing_keys_parse_on_both_sides() {
  for name in ["Enter", "Backspace", "Tab"] {
    let key = servo_input_event(&browser_protocol::InputEvent::Key {
      key: name.to_string(),
      pressed: true,
      modifiers: 0,
      repeat: false,
    })
    .unwrap_or_else(|| panic!("{name} press must parse"));
    match key {
      ServoInputEvent::Keyboard(keyboard) => {
        assert_eq!(keyboard.event.state, KeyState::Down);
        assert_eq!(keyboard.event.key.to_string(), name);
      }
      other => panic!("unexpected: {other:?}"),
    }
    let key = servo_input_event(&browser_protocol::InputEvent::Key {
      key: name.to_string(),
      pressed: false,
      modifiers: 0,
      repeat: false,
    })
    .unwrap_or_else(|| panic!("{name} release must parse"));
    match key {
      ServoInputEvent::Keyboard(keyboard) => assert_eq!(keyboard.event.state, KeyState::Up),
      other => panic!("unexpected: {other:?}"),
    }
  }
}

/// Control characters are not key strings: keyboard-types rejects them, so
/// the adapter drops them rather than inventing an approximation. The shell
/// is expected to send named spellings for these keys (see shell-iced's
/// `key_to_protocol`); this pins the drop side of the contract.
#[test]
fn control_character_key_strings_are_dropped() {
  for bad in ["\r", "\n", "\t", "\u{8}", "\u{7}"] {
    let event = servo_input_event(&browser_protocol::InputEvent::Key {
      key: bad.to_string(),
      pressed: true,
      modifiers: 0,
      repeat: false,
    });
    assert!(event.is_none(), "{bad:?} must not map to a Servo event");
  }
}

/// The protocol's button codes map to Servo's buttons (0 primary, 1
/// auxiliary, 2 secondary) and `pressed` to the action; the point is the
/// protocol page coordinate cast into page pixels.
#[test]
fn pointer_buttons_become_servo_mouse_button_events() {
  let mapping = [
    (0_u8, MouseButton::Primary),
    (1, MouseButton::Auxiliary),
    (2, MouseButton::Secondary),
  ];
  for (button, expected) in mapping {
    for pressed in [true, false] {
      let event = servo_input_event(&browser_protocol::InputEvent::Pointer {
        x: 12.5,
        y: 340.25,
        button,
        pressed,
      })
      .expect("known button codes map");
      match event {
        ServoInputEvent::MouseButton(mouse) => {
          assert_eq!(mouse.button, expected);
          assert_eq!(
            mouse.action,
            if pressed {
              MouseButtonAction::Down
            } else {
              MouseButtonAction::Up
            }
          );
          assert_eq!(mouse.point, WebViewPoint::Page(Point2D::new(12.5_f32, 340.25_f32)));
        }
        other => panic!("unexpected: {other:?}"),
      }
    }
  }
}

/// Hover movement is a Servo mouse move at the page coordinate; there is
/// no button state to carry.
#[test]
fn pointer_movement_becomes_a_servo_mouse_move() {
  let event = servo_input_event(&browser_protocol::InputEvent::PointerMoved { x: 7.5, y: 9.25 }).expect("moves");
  match event {
    ServoInputEvent::MouseMove(moved) => {
      assert_eq!(moved.point, WebViewPoint::Page(Point2D::new(7.5_f32, 9.25_f32)));
    }
    other => panic!("unexpected: {other:?}"),
  }
}

/// Wheel deltas keep their axis and point; line deltas are scaled to
/// pixels (matching Servo's own winit embedder, which multiplies by 76)
/// while the mode tag mirrors the wire flag one-for-one. z is always zero
/// on this path (no depth axis). The modifiers passed to Servo are empty:
/// the broker's input path carries none (see the comment in
/// [`servo_input_event`]).
#[test]
fn wheel_deltas_scale_lines_and_keep_their_point() {
  let lines = servo_input_event(&browser_protocol::InputEvent::Scroll {
    x: 3.0,
    y: 4.0,
    delta_x: -1.0,
    delta_y: 2.5,
    lines: true,
  })
  .expect("wheel");
  match lines {
    ServoInputEvent::Wheel(wheel) => {
      assert_eq!(
        wheel.delta,
        WheelDelta {
          x: -76.0,
          y: 190.0,
          z: 0.0,
          mode: WheelMode::DeltaLine
        }
      );
      assert_eq!(wheel.point, WebViewPoint::Page(Point2D::new(3.0_f32, 4.0_f32)));
    }
    other => panic!("unexpected: {other:?}"),
  }

  let pixels = servo_input_event(&browser_protocol::InputEvent::Scroll {
    x: 0.0,
    y: 0.0,
    delta_x: 0.0,
    delta_y: -1.5,
    lines: false,
  })
  .expect("wheel");
  match pixels {
    ServoInputEvent::Wheel(wheel) => {
      // Pixel deltas pass through unscaled.
      assert_eq!(
        wheel.delta,
        WheelDelta {
          x: 0.0,
          y: -1.5,
          z: 0.0,
          mode: WheelMode::DeltaPixel
        }
      );
    }
    other => panic!("unexpected: {other:?}"),
  }
}

/// Events the translator cannot represent are dropped rather than
/// approximated: button codes without a page meaning, key strings that
/// are neither a single character nor a known named key, and over-long
/// IME text. (NB: "" does *not* drop — keyboard-types parses it as an
/// empty Character — so it is not used here; multi-character and
/// control-character strings fail the parse.)
#[test]
fn unrepresentable_events_are_dropped() {
  for key in ["ab", "\u{0}"] {
    assert!(
      servo_input_event(&browser_protocol::InputEvent::Key {
        key: key.to_string(),
        pressed: true,
        modifiers: 0,
        repeat: false,
      })
      .is_none()
    );
  }
  for button in [3_u8, 7, 255] {
    assert!(
      servo_input_event(&browser_protocol::InputEvent::Pointer {
        x: 0.0,
        y: 0.0,
        button,
        pressed: true,
      })
      .is_none()
    );
  }
  // Over-long IME text is refused rather than truncated: a preedit or
  // commit cut at the bound would hand the page wrong text.
  let over_long = "x".repeat(browser_protocol::MAX_IME_TEXT_LEN + 1);
  for ime in [
    browser_protocol::ImeEvent::Composition {
      state: browser_protocol::ImeCompositionState::Update,
      text: over_long.clone(),
    },
    browser_protocol::ImeEvent::Commit(over_long),
  ] {
    assert!(servo_input_event(&browser_protocol::InputEvent::Ime(ime)).is_none());
  }
  // At the bound is fine, and a dismissal carries no text to bound.
  let at_bound = "x".repeat(browser_protocol::MAX_IME_TEXT_LEN);
  assert!(
    servo_input_event(&browser_protocol::InputEvent::Ime(browser_protocol::ImeEvent::Commit(
      at_bound
    )))
    .is_some()
  );
  assert!(
    servo_input_event(&browser_protocol::InputEvent::Ime(
      browser_protocol::ImeEvent::Dismissed
    ))
    .is_some()
  );
}

/// IME events map onto Servo's seam one-to-one: each composition lifecycle
/// phase becomes a `CompositionEvent` carrying the matching `CompositionState`
/// and the full preedit text (an update replaces, it does not append), a
/// commit passes through verbatim — including outside an active composition
/// and the empty string — and a dismissal carries nothing.
#[test]
fn ime_events_map_onto_servos_seam() {
  // The canonical lifecycle: Start with the empty initial preedit, Updates
  // replacing it with the full current text, End committing it. Multi-byte
  // scripts count in bytes, never characters.
  let lifecycle = [
    (
      browser_protocol::ImeCompositionState::Start,
      "",
      CompositionState::Start,
    ),
    (
      browser_protocol::ImeCompositionState::Update,
      "に",
      CompositionState::Update,
    ),
    (
      browser_protocol::ImeCompositionState::Update,
      "にほん",
      CompositionState::Update,
    ),
    (
      browser_protocol::ImeCompositionState::End,
      "にほんご",
      CompositionState::End,
    ),
  ];
  for (state, text, expected_state) in lifecycle {
    let event = servo_input_event(&browser_protocol::InputEvent::Ime(
      browser_protocol::ImeEvent::Composition {
        state,
        text: text.to_string(),
      },
    ))
    .expect("composition events map");
    match event {
      ServoInputEvent::Ime(ServoImeEvent::Composition(composition)) => {
        assert_eq!(composition.state, expected_state);
        assert_eq!(composition.data, text);
      }
      other => panic!("unexpected: {other:?}"),
    }
  }
  // A commit travels verbatim, including when it arrives without a
  // composition (Servo accepts it in that shape).
  let commit = servo_input_event(&browser_protocol::InputEvent::Ime(browser_protocol::ImeEvent::Commit(
    "候选".to_string(),
  )))
  .expect("commits map");
  match commit {
    ServoInputEvent::Ime(ServoImeEvent::Commit(text)) => assert_eq!(text, "候选"),
    other => panic!("unexpected: {other:?}"),
  }
  // A dismissal carries no payload.
  let dismissed = servo_input_event(&browser_protocol::InputEvent::Ime(
    browser_protocol::ImeEvent::Dismissed,
  ))
  .expect("dismissals map");
  match dismissed {
    ServoInputEvent::Ime(ServoImeEvent::Dismissed) => {}
    other => panic!("unexpected: {other:?}"),
  }
}

// --- Console reporting (see `show_console_message` in `super`) ---

/// Every Servo console level maps to its protocol counterpart, variant for
/// variant: a renamed or collapsed mapping would silently change what the
/// shells present, so each pair is pinned explicitly.
#[test]
fn console_levels_map_to_the_protocol_variant_for_variant() {
  let pairs = [
    (ConsoleLogLevel::Log, ConsoleLevel::Log),
    (ConsoleLogLevel::Debug, ConsoleLevel::Debug),
    (ConsoleLogLevel::Info, ConsoleLevel::Info),
    (ConsoleLogLevel::Warn, ConsoleLevel::Warn),
    (ConsoleLogLevel::Error, ConsoleLevel::Error),
    (ConsoleLogLevel::Trace, ConsoleLevel::Trace),
    (ConsoleLogLevel::Dir, ConsoleLevel::Dir),
    (ConsoleLogLevel::Table, ConsoleLevel::Table),
  ];
  for (servo_level, expected) in pairs {
    assert_eq!(map_console_level(servo_level), expected);
  }
}

// --- Permission seam policy (see `PermissionStore` in `super`) ---

/// Every Servo feature the protocol models maps to its counterpart; the
/// unmodelled ones map to `None` so the caller refuses them fail-closed.
/// (ScreenWakeLock carries a payload type not constructible here — the
/// catch-all arm covers it identically.)
#[test]
fn permission_features_map_to_the_protocol_or_refuse() {
  assert_eq!(
    map_permission_feature(PermissionFeature::Geolocation),
    Some(Permission::Geolocation)
  );
  assert_eq!(
    map_permission_feature(PermissionFeature::Notifications),
    Some(Permission::Notifications)
  );
  assert_eq!(
    map_permission_feature(PermissionFeature::Camera),
    Some(Permission::Camera)
  );
  assert_eq!(
    map_permission_feature(PermissionFeature::Microphone),
    Some(Permission::Microphone)
  );

  for feature in [
    PermissionFeature::Push,
    PermissionFeature::Midi,
    PermissionFeature::Speaker,
    PermissionFeature::DeviceInfo,
    PermissionFeature::BackgroundSync,
    PermissionFeature::Bluetooth,
    PermissionFeature::PersistentStorage,
    PermissionFeature::Gamepad,
  ] {
    assert_eq!(
      map_permission_feature(feature),
      None,
      "{feature:?} must refuse fail-closed"
    );
  }
}

/// The first hold for a key prompts; repeats are held behind the pending
/// decision and answered by the same one, in arrival order. Once resolved,
/// a fresh request for the key prompts again (a denial may be re-requested).
#[test]
fn permission_store_holds_repeats_and_resolves_together() {
  let mut store: PermissionStore<u32> = PermissionStore::default();

  assert!(matches!(store.hold(1, Permission::Camera, 10), Hold::Prompted));
  assert!(matches!(store.hold(1, Permission::Camera, 11), Hold::Queued));
  // Independent keys do not interfere.
  assert!(matches!(store.hold(1, Permission::Microphone, 20), Hold::Prompted));
  assert!(matches!(store.hold(2, Permission::Camera, 30), Hold::Prompted));

  // One decision answers every held request for the key, in arrival order.
  assert_eq!(store.resolve(1, Permission::Camera), vec![10, 11]);
  // Resolving again is stale: nothing pending, nothing answered.
  assert!(store.resolve(1, Permission::Camera).is_empty());
  assert_eq!(store.resolve(1, Permission::Microphone), vec![20]);

  // After the decision, a fresh request for the key prompts anew.
  assert!(matches!(store.hold(1, Permission::Camera, 40), Hold::Prompted));
}

/// The per-key cap bounds holds: overflow is refused with the request handed
/// back (so the caller can deny it), and other keys keep accepting.
#[test]
fn permission_store_refuses_past_the_cap() {
  let mut store: PermissionStore<u32> = PermissionStore::default();
  for i in 0..MAX_PENDING_PERMISSIONS_PER_KEY as u32 {
    assert!(matches!(
      store.hold(1, Permission::Camera, i),
      Hold::Prompted | Hold::Queued
    ));
  }
  // One past the cap: refused, request returned for the caller to deny.
  assert!(matches!(store.hold(1, Permission::Camera, 99), Hold::Refused(99)));
  // A different permission for the same view is unaffected.
  assert!(matches!(store.hold(1, Permission::Microphone, 100), Hold::Prompted));
}

/// A closing view's held requests are returned for dropping across every
/// permission key — and never leak into another view's decisions.
#[test]
fn permission_store_forgets_whole_views() {
  let mut store: PermissionStore<u32> = PermissionStore::default();
  store.hold(1, Permission::Camera, 10);
  store.hold(1, Permission::Geolocation, 11);
  store.hold(2, Permission::Camera, 20);

  let mut forgotten = store.forget_view(1);
  // HashMap iteration order is unspecified: compare as a set.
  forgotten.sort_unstable();
  assert_eq!(forgotten, vec![10, 11]);
  // The closed view's keys are gone; its decisions are stale.
  assert!(store.resolve(1, Permission::Camera).is_empty());
  assert!(store.resolve(1, Permission::Geolocation).is_empty());
  // The other view is untouched.
  assert_eq!(store.resolve(2, Permission::Camera), vec![20]);
}

/// The first hold for a key prompts; repeats under the same `(url, proxy)`
/// key are held behind the pending decision and answered by the same one,
/// in arrival order. A different url or proxy flag is a distinct key; once
/// resolved, a fresh request for the key prompts again.
#[test]
fn authentication_store_holds_repeats_and_resolves_together() {
  let mut store: AuthenticationStore<u32> = AuthenticationStore::default();

  assert!(matches!(store.hold(1, "https://a/".into(), false, 10), Hold::Prompted));
  assert!(matches!(store.hold(1, "https://a/".into(), false, 11), Hold::Queued));
  // A different url, and the same url behind the proxy: distinct keys.
  assert!(matches!(store.hold(1, "https://b/".into(), false, 20), Hold::Prompted));
  assert!(matches!(store.hold(1, "https://a/".into(), true, 30), Hold::Prompted));
  assert!(matches!(store.hold(2, "https://a/".into(), false, 40), Hold::Prompted));

  // One decision answers every held request for the key, in arrival order.
  assert_eq!(store.resolve(1, "https://a/", false), vec![10, 11]);
  // Resolving again is stale: nothing pending, nothing answered.
  assert!(store.resolve(1, "https://a/", false).is_empty());
  assert_eq!(store.resolve(1, "https://b/", false), vec![20]);
  assert_eq!(store.resolve(1, "https://a/", true), vec![30]);

  // After the decision, a fresh request for the key prompts anew.
  assert!(matches!(store.hold(1, "https://a/".into(), false, 50), Hold::Prompted));
}

/// The per-view cap bounds the view's TOTAL across every `(url, proxy)` key:
/// overflow is refused with the request handed back (so the caller can drop
/// it) no matter which key it arrives under — the point of a per-view bound
/// where the keys are open urls. Other views keep accepting.
#[test]
fn authentication_store_refuses_past_the_per_view_total_cap() {
  let mut store: AuthenticationStore<u32> = AuthenticationStore::default();
  // Fill one view's total under a single key...
  for i in 0..MAX_PENDING_AUTHENTICATIONS_PER_VIEW as u32 {
    assert!(matches!(
      store.hold(1, "https://a/".into(), false, i),
      Hold::Prompted | Hold::Queued
    ));
  }
  // ...then overflow through a different key: still refused, because the
  // bound is per-view.
  assert!(matches!(
    store.hold(1, "https://b/".into(), false, 99),
    Hold::Refused(99)
  ));
  // A different view is unaffected.
  assert!(matches!(store.hold(2, "https://a/".into(), false, 100), Hold::Prompted));
}

/// A closing view's held requests are returned for dropping across every
/// `(url, proxy)` key — and never leak into another view's decisions.
#[test]
fn authentication_store_forgets_whole_views() {
  let mut store: AuthenticationStore<u32> = AuthenticationStore::default();
  store.hold(1, "https://a/".into(), false, 10);
  store.hold(1, "https://b/".into(), true, 11);
  store.hold(2, "https://a/".into(), false, 20);

  let mut forgotten = store.forget_view(1);
  // HashMap iteration order is unspecified: compare as a set.
  forgotten.sort_unstable();
  assert_eq!(forgotten, vec![10, 11]);
  // The closed view's keys are gone; its decisions are stale.
  assert!(store.resolve(1, "https://a/", false).is_empty());
  assert!(store.resolve(1, "https://b/", true).is_empty());
  // The other view is untouched.
  assert_eq!(store.resolve(2, "https://a/", false), vec![20]);
}

// --- Dialog seam policy (see `DialogStore` in `super`) ---
//
// The store is generic over the Servo control payload and control-id type,
// so the hold/cap/id-allocation/withdrawal policy is pinned here with fake
// payloads — the real dialog types cannot be constructed outside the `servo`
// crate. The glue that feeds the store from `show_embedder_control` and
// answers from `resolve_dialog` rides on top of these primitives.

/// Ids start at 1 per view and are monotonic for the life of the view:
/// allocating never reuses an id, even after the dialog it named is gone,
/// and views allocate independently.
#[test]
fn dialog_store_allocates_monotonic_ids_per_view() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();

  let HoldDialog::Held { dialog_id } = store.hold(1, 100, DialogKind::Alert, 10) else {
    panic!("first hold must be accepted")
  };
  assert_eq!(dialog_id, 1, "ids start at 1 per view");

  let HoldDialog::Held { dialog_id: second } = store.hold(1, 101, DialogKind::Confirm, 11) else {
    panic!("second hold must be accepted")
  };
  assert_eq!(second, 2);

  // A different view allocates from its own counter.
  let HoldDialog::Held { dialog_id: other_view } = store.hold(2, 200, DialogKind::Prompt, 20) else {
    panic!("other view's hold must be accepted")
  };
  assert_eq!(other_view, 1);

  // Removing the first dialog does not recycle its id: the next hold for
  // the same view gets 3.
  assert_eq!(store.remove(1, 1), Some(10));
  let HoldDialog::Held { dialog_id: third } = store.hold(1, 102, DialogKind::Alert, 12) else {
    panic!("hold after removal must be accepted")
  };
  assert_eq!(third, 3);
}

/// The per-view cap bounds a view's TOTAL held dialogs: overflow is refused
/// with the control handed back (so the caller drops it — Servo's Drop
/// semantics resolve the dialog, never a hang). Other views keep accepting,
/// and the refused arrival does not consume an id.
#[test]
fn dialog_store_refuses_past_the_cap() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();
  for i in 0..MAX_HELD_DIALOGS_PER_VIEW as u32 {
    assert!(matches!(
      store.hold(1, i, DialogKind::Alert, i),
      HoldDialog::Held { .. }
    ));
  }
  // One past the cap: refused, control returned for the caller to drop.
  assert!(matches!(
    store.hold(1, 99, DialogKind::Prompt, 99),
    HoldDialog::Refused(99)
  ));
  // A different view is unaffected.
  assert!(matches!(
    store.hold(2, 100, DialogKind::Confirm, 100),
    HoldDialog::Held { .. }
  ));
}

/// Peek reports the held kind without popping — the judgment a decision
/// needs before the dialog leaves the store — and `None` for an id nothing
/// is held under.
#[test]
fn dialog_store_peek_reports_kind_without_popping() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();
  store.hold(1, 100, DialogKind::Alert, 10);
  store.hold(1, 101, DialogKind::Prompt, 11);

  assert_eq!(store.peek_kind(1, 1), Some(DialogKind::Alert));
  assert_eq!(store.peek_kind(1, 2), Some(DialogKind::Prompt));
  // Peek does not remove: the dialog is still there afterwards.
  assert_eq!(store.remove(1, 1), Some(10));
  assert_eq!(store.peek_kind(1, 1), None);
  // Stale ids and unknown views report nothing.
  assert_eq!(store.peek_kind(1, 99), None);
  assert_eq!(store.peek_kind(404, 1), None);
}

/// `remove` takes exactly the dialog under its id and leaves the rest;
/// a stale id or unknown view reports `None` without touching anything.
#[test]
fn dialog_store_removes_by_id_and_leaves_the_rest() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();
  store.hold(1, 100, DialogKind::Alert, 10);
  store.hold(1, 101, DialogKind::Confirm, 11);
  store.hold(2, 200, DialogKind::Alert, 20);

  assert_eq!(store.remove(1, 2), Some(11));
  // The sibling survives; its id is untouched.
  assert_eq!(store.peek_kind(1, 1), Some(DialogKind::Alert));
  assert_eq!(store.remove(1, 1), Some(10));
  // Nothing left under view 1: a further removal is stale.
  assert_eq!(store.remove(1, 1), None);
  // View 2 is untouched by view 1's decisions.
  assert_eq!(store.remove(2, 1), Some(20));
  assert_eq!(store.remove(404, 1), None);
}

/// `hide` matches by Servo's internal control id — the withdrawal path for
/// `hide_embedder_control` — and returns the wire id with the control for
/// the caller to drop and announce. An unheld control (a picker, an input
/// method) or a stale withdrawal reports `None`.
#[test]
fn dialog_store_hide_matches_by_control_id() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();
  store.hold(1, 100, DialogKind::Alert, 10);
  store.hold(1, 101, DialogKind::Prompt, 11);

  assert_eq!(store.hide(1, 101), Some((2, 11)));
  // The hidden dialog's id is gone; its sibling survives.
  assert_eq!(store.peek_kind(1, 2), None);
  assert_eq!(store.peek_kind(1, 1), Some(DialogKind::Alert));
  // A control id nothing is held under: an unheld control or stale.
  assert_eq!(store.hide(1, 999), None);
  assert_eq!(store.hide(404, 100), None);
}

/// A closing view's held dialogs are returned for dropping across the whole
/// view — and never leak into another view's decisions.
#[test]
fn dialog_store_forgets_whole_views() {
  let mut store: DialogStore<u32, u32> = DialogStore::default();
  store.hold(1, 100, DialogKind::Alert, 10);
  store.hold(1, 101, DialogKind::Confirm, 11);
  store.hold(2, 200, DialogKind::Prompt, 20);

  let mut forgotten = store.forget_view(1);
  forgotten.sort_unstable();
  assert_eq!(forgotten, vec![10, 11]);
  // The closed view's dialogs are gone; decisions and withdrawals are stale.
  assert_eq!(store.remove(1, 1), None);
  assert_eq!(store.hide(1, 100), None);
  // The other view is untouched.
  assert_eq!(store.remove(2, 1), Some(20));
}

// The kind rules a decision must satisfy (the branch table `resolve_dialog`
// enforces) are pinned with the function itself — see
// `browser_protocol`'s `dialog_decision_validity_branches`.

/// Notification ids are per-view and monotonic: each view counts from its
/// own first id, interleaved allocations never cross views, and a view that
/// has not allocated anything yet starts at 1. Pinned because a recycled or
/// crossed id would let a shell's freshness comparison act on the wrong
/// notice.
#[test]
fn notification_ids_are_per_view_and_monotonic() {
  let mut ids = NotificationIds::default();
  assert_eq!(ids.allocate(1), Some(1));
  assert_eq!(ids.allocate(2), Some(1), "views count independently");
  assert_eq!(ids.allocate(1), Some(2));
  assert_eq!(ids.allocate(2), Some(2));
  assert_eq!(ids.allocate(3), Some(1), "a fresh view starts at 1");
}

/// Forgetting a view drops its counter; a later view that reuses the same
/// broker id counts from 1 again — the same lifecycle dialog ids have (a
/// reopened tab's dialog ids start fresh), so no shell comparison ever spans
/// two lives of one view. Forgetting an unknown view is a no-op.
#[test]
fn notification_ids_restart_after_forget() {
  let mut ids = NotificationIds::default();
  assert_eq!(ids.allocate(1), Some(1));
  assert_eq!(ids.allocate(1), Some(2));
  ids.forget(1);
  assert_eq!(ids.allocate(1), Some(1), "the counter restarts for a new life");
  ids.forget(404);
}

/// Id-space exhaustion is an explicit refusal (`None`), never a wrap that
/// could recycle an id this view still uses. The counter is set directly:
/// walking it to `u64::MAX` by allocation would take u64 iterations.
#[test]
fn notification_id_exhaustion_is_refused_not_wrapped() {
  let mut ids = NotificationIds::default();
  ids.next.insert(1, u64::MAX);
  assert_eq!(ids.allocate(1), None, "exhaustion refuses rather than wraps");
  // Other views are unaffected.
  assert_eq!(ids.allocate(2), Some(1));
}

// --- Context-menu mapping policy (see `map_context_menu_item`,
// `map_context_menu_action`, and `servo_context_menu_action` in `super`) ---

/// Every Servo action the protocol models maps to its counterpart — the
/// two names that differ ("view" vs "tab") included — while the editing
/// actions map to `None`: a menu item that cannot do its job (no clipboard
/// seam) must not be drawn, and its item is filtered where the menu is
/// announced.
#[test]
fn context_menu_actions_map_both_directions() {
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::GoBack),
    Some(browser_protocol::ContextMenuAction::GoBack)
  );
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::GoForward),
    Some(browser_protocol::ContextMenuAction::GoForward)
  );
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::Reload),
    Some(browser_protocol::ContextMenuAction::Reload)
  );
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::CopyLink),
    Some(browser_protocol::ContextMenuAction::CopyLink)
  );
  // The two name-mismatched pairs: Servo says "view", the protocol "tab".
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::OpenLinkInNewWebView),
    Some(browser_protocol::ContextMenuAction::OpenLinkInNewTab)
  );
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::CopyImageLink),
    Some(browser_protocol::ContextMenuAction::CopyImageLink)
  );
  assert_eq!(
    map_context_menu_action(servo::ContextMenuAction::OpenImageInNewView),
    Some(browser_protocol::ContextMenuAction::OpenImageInNewTab)
  );

  for action in [
    servo::ContextMenuAction::Cut,
    servo::ContextMenuAction::Copy,
    servo::ContextMenuAction::Paste,
    servo::ContextMenuAction::SelectAll,
  ] {
    assert_eq!(
      map_context_menu_action(action),
      None,
      "{action:?} must be filtered: no clipboard seam in this build"
    );
  }

  // The reverse mapping is total over the wire actions and lands on the
  // same engine action each came from — a round-trip through both maps.
  let wire = [
    browser_protocol::ContextMenuAction::GoBack,
    browser_protocol::ContextMenuAction::GoForward,
    browser_protocol::ContextMenuAction::Reload,
    browser_protocol::ContextMenuAction::CopyLink,
    browser_protocol::ContextMenuAction::OpenLinkInNewTab,
    browser_protocol::ContextMenuAction::CopyImageLink,
    browser_protocol::ContextMenuAction::OpenImageInNewTab,
  ];
  for action in wire {
    let back = servo_context_menu_action(action);
    assert_eq!(map_context_menu_action(back), Some(action));
  }
}

/// A menu item maps to its wire shape — label, mapped action, and the
/// enabled bit verbatim — a separator passes through as-is, and an item
/// carrying an editing action is dropped rather than drawn.
#[test]
fn context_menu_items_map_with_editing_actions_dropped() {
  let back = servo::ContextMenuItem::Item {
    label: "Back".to_string(),
    action: servo::ContextMenuAction::GoBack,
    enabled: false,
  };
  assert_eq!(
    map_context_menu_item(&back),
    Some(browser_protocol::ContextMenuItem::Item {
      label: "Back".to_string(),
      action: browser_protocol::ContextMenuAction::GoBack,
      enabled: false,
    })
  );

  let copy = servo::ContextMenuItem::Item {
    label: "Copy".to_string(),
    action: servo::ContextMenuAction::Copy,
    enabled: true,
  };
  assert_eq!(map_context_menu_item(&copy), None, "an editing item is dropped");

  assert_eq!(
    map_context_menu_item(&servo::ContextMenuItem::Separator),
    Some(browser_protocol::ContextMenuItem::Separator)
  );
}
