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

/// Wheel deltas keep their unit (line vs pixel) and axis; z is always
/// zero on this path (no depth axis), and the point is the page
/// coordinate. The modifiers passed to Servo are empty: the broker's
/// input path carries none (see the comment in [`servo_input_event`]).
#[test]
fn wheel_deltas_keep_their_units_and_point() {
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
          x: -1.0,
          y: 2.5,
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
    ServoInputEvent::Wheel(wheel) => assert_eq!(wheel.delta.mode, WheelMode::DeltaPixel),
    other => panic!("unexpected: {other:?}"),
  }
}

/// Events the translator cannot represent are dropped rather than
/// approximated: button codes without a page meaning, and key strings
/// that are neither a single character nor a known named key. (NB: ""
/// does *not* drop — keyboard-types parses it as an empty Character —
/// so it is not used here; multi-character and control-character
/// strings fail the parse.)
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
