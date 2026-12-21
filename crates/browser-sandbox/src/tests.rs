use super::*;
use browser_config::FeatureConfig;
use browser_protocol::{ConsoleLevel, DialogKind, FrameHandle, LoadState, Permission, PlaybackState, Request};

#[test]
fn rejects_events_for_unknown_views() {
  let ev = Event::UrlChanged {
    id: 99,
    url: "https://x.example".into(),
  };
  assert!(!validate_event(&ev, |_| false));
  assert!(validate_event(&ev, |_| true));
}

/// Frame names ride the same content-supplied string ceiling as URLs and IME
/// text, even though the shell only uses them as map keys.
#[test]
fn frame_name_is_bounded() {
  let ev = |name: String| Event::FrameReady {
    id: 1,
    handle: FrameHandle::SharedMemory { name, size: 4 },
  };
  assert!(validate_event(&ev("frame-1".into()), |_| true));
  assert!(!validate_event(
    &ev("n".repeat((LIMITS.max_string + 1) as usize)),
    |_| true
  ));
  // Unknown view is rejected regardless of an otherwise valid handle.
  assert!(!validate_event(&ev("frame-1".into()), |_| false));
}

/// Favicons ride the frame seam, so they get the frame's bounds: a stored
/// name and size within the ceilings pass, anything past them is dropped,
/// and an unknown view never passes — even for the payload-free "no icon"
/// form.
#[test]
fn favicon_changed_is_view_scoped_and_bounded() {
  let stored = Event::FaviconChanged {
    id: 1,
    handle: Some(FrameHandle::SharedMemory {
      name: "favicon-1".into(),
      size: 16 * 16 * 4,
    }),
  };
  assert!(validate_event(&stored, |_| true));
  // Unknown view is rejected even for an otherwise valid handle...
  assert!(!validate_event(&stored, |_| false));
  // ...and even for the payload-free clear, which still names a view.
  let cleared = Event::FaviconChanged { id: 1, handle: None };
  assert!(validate_event(&cleared, |_| true));
  assert!(!validate_event(&cleared, |_| false));
  // An oversized store name or size sinks the event, as with frames.
  let oversized_name = Event::FaviconChanged {
    id: 1,
    handle: Some(FrameHandle::SharedMemory {
      name: "n".repeat((LIMITS.max_string + 1) as usize),
      size: 4,
    }),
  };
  assert!(!validate_event(&oversized_name, |_| true));
  let oversized_size = Event::FaviconChanged {
    id: 1,
    handle: Some(FrameHandle::SharedMemory {
      name: "favicon-1".into(),
      size: LIMITS.max_shared_memory + 1,
    }),
  };
  assert!(!validate_event(&oversized_size, |_| true));
}

#[test]
fn load_state_roundtrip() {
  let ev = Event::LoadState {
    id: 1,
    state: LoadState::Complete,
  };
  assert!(validate_event(&ev, |_| true));
}

/// Availability flags ride a payload-free event: known views pass in every
/// combination, unknown views die like any other forged event.
#[test]
fn history_state_roundtrip() {
  for (can_go_back, can_go_forward) in [(false, false), (true, false), (false, true), (true, true)] {
    let ev = Event::HistoryState {
      id: 1,
      can_go_back,
      can_go_forward,
    };
    assert!(validate_event(&ev, |_| true));
    assert!(!validate_event(&ev, |id| id != 1));
  }
}

fn oversized_url(id: browser_protocol::ViewId) -> Event {
  Event::UrlChanged {
    id,
    url: "x".repeat((LIMITS.max_string + 1) as usize),
  }
}

/// With strict validation on (the default), an oversized string is dropped.
#[test]
fn strict_validation_rejects_oversized_strings() {
  let config = FeatureConfig::with_defaults();
  assert!(config.is_enabled(STRICT_VALIDATION_KEY));
  assert!(!validate_event_configured(&oversized_url(1), &config, |_| true));
}

/// Turning strict validation off relaxes the size ceilings...
#[test]
fn disabling_strict_validation_relaxes_size_limits() {
  let mut config = FeatureConfig::with_defaults();
  assert!(config.set(STRICT_VALIDATION_KEY, false));
  assert!(validate_event_configured(&oversized_url(1), &config, |_| true));
}

/// ...but never the unknown-view check. That is the boundary that stops
/// content impersonating a tab it was not given.
#[test]
fn disabling_strict_validation_does_not_relax_unknown_views() {
  let mut config = FeatureConfig::with_defaults();
  assert!(config.set(STRICT_VALIDATION_KEY, false));
  assert!(!validate_event_configured(&oversized_url(9_999), &config, |id| id == 1));
}

/// Driver requests are validated like events: unknown views always die,
/// regardless of any other setting (ADR-0006).
#[test]
fn requests_for_unknown_views_are_rejected() {
  let (reply_tx, _reply_rx) = crossbeam_channel::unbounded();
  let req = Request::CaptureFrame {
    id: 9_999,
    reply: reply_tx,
  };
  assert!(!validate_request(&req, |id| id == 1));
  assert!(validate_request(&req, |id| id == 9_999));
}

/// Automation is a declared Security-tier toggle, off by default.
#[test]
fn automation_toggle_is_declared_and_off_by_default() {
  let config = FeatureConfig::with_defaults();
  assert!(!automation_enabled(&config));
  let feature = browser_config::Feature::by_key(browser_config::AUTOMATION_ENABLED_KEY)
    .expect("automation feature must be declared");
  assert_eq!(feature.tier, browser_config::RiskTier::Security);
  assert!(!feature.default);
}

/// The ON branch of the same toggle: the helper flips with the declared
/// key (the OFF state is the default pinned above).
#[test]
fn automation_enabled_flips_with_the_toggle() {
  let mut config = FeatureConfig::with_defaults();
  assert!(config.set(browser_config::AUTOMATION_ENABLED_KEY, true));
  assert!(automation_enabled(&config));
}

#[test]
fn gpu_texture_stride_is_bounded() {
  let ev = |stride: u32| Event::FrameReady {
    id: 1,
    handle: FrameHandle::GpuTexture {
      platform_handle: 7,
      stride,
      format: 0,
    },
  };
  assert!(validate_event(&ev(LIMITS.max_stride), |_| true));
  assert!(!validate_event(&ev(LIMITS.max_stride + 1), |_| true));
  // Unknown view is rejected regardless of an otherwise valid handle.
  assert!(!validate_event(&ev(64), |_| false));
}

#[test]
fn ime_context_is_view_scoped() {
  // The context report carries only a bool — the view check is the whole
  // gate. Composition text travels the other direction (shell → engine,
  // as an input event), so this event path has no string to bound.
  let ev = |focused: bool| Event::ImeContext { id: 1, focused };
  assert!(validate_event(&ev(true), |_| true));
  assert!(validate_event(&ev(false), |_| true));
  assert!(!validate_event(&ev(true), |_| false));
}

/// Console text is content-supplied: bounded by the same
/// ceiling and scoped to known views. A page printing in a loop can produce
/// console output at any size, so this check is what keeps the broker's
/// memory bounded; the level rides as a fixed-shape enum and needs no bound.
#[test]
fn console_message_is_bounded_and_view_scoped() {
  let ev = |text: String| Event::ConsoleMessage {
    id: 1,
    level: ConsoleLevel::Error,
    text,
  };
  assert!(validate_event(&ev("boom".into()), |_| true));
  assert!(!validate_event(
    &ev("x".repeat((LIMITS.max_string + 1) as usize)),
    |_| true
  ));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(&ev("boom".into()), |_| false));
}

/// Status text is content-supplied like a title: bounded by the same
/// ceiling (hover/status churn can arrive at any size) and scoped to known
/// views. The text must never be echoed into logs on rejection.
#[test]
fn status_text_is_bounded_and_view_scoped() {
  let ev = |text: String| Event::StatusTextChanged { id: 1, text };
  assert!(validate_event(&ev("https://example.com/".into()), |_| true));
  // An empty status is a legitimate payload (the page cleared it).
  assert!(validate_event(&ev(String::new()), |_| true));
  assert!(!validate_event(
    &ev("x".repeat((LIMITS.max_string + 1) as usize)),
    |_| true
  ));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(&ev("x".into()), |_| false));
}

/// A context menu is bounded twice over: its item count (so a hostile
/// process cannot grow broker memory with an unbounded menu) and each item
/// label's string ceiling (engine-authored text, page titles among them).
/// Rejections never echo labels; an unknown view is refused regardless.
#[test]
fn context_menu_is_bounded_and_view_scoped() {
  use browser_protocol::{ContextMenuAction, ContextMenuItem};
  let item = |label: &str| ContextMenuItem::Item {
    label: label.to_string(),
    action: ContextMenuAction::CopyLink,
    enabled: true,
  };
  let menu = |items: Vec<ContextMenuItem>| Event::ContextMenuOpened {
    id: 1,
    menu_id: 1,
    items,
  };

  // A normal menu (items plus a separator) rides.
  assert!(validate_event(
    &menu(vec![item("Back"), ContextMenuItem::Separator]),
    |_| true
  ));

  // Unknown view is refused regardless of an otherwise valid menu.
  let ev = Event::ContextMenuOpened {
    id: 9_999,
    menu_id: 1,
    items: vec![item("Back")],
  };
  assert!(!validate_event(&ev, |_| false));

  // One oversized label sinks the whole menu.
  let huge = "x".repeat((LIMITS.max_string + 1) as usize);
  assert!(!validate_event(&menu(vec![item("Back"), item(&huge)]), |_| true));
  // A separator next to an oversized label still sinks it (no escape).
  assert!(!validate_event(
    &menu(vec![ContextMenuItem::Separator, item(&huge)]),
    |_| true
  ));

  // Past the item cap: refused even when every label is small.
  let many: Vec<ContextMenuItem> = (0..=MAX_CONTEXT_MENU_ITEMS).map(|_| item("x")).collect();
  assert!(!validate_event(&menu(many), |_| true));
  // Exactly at the cap rides.
  let at_cap: Vec<ContextMenuItem> = (0..MAX_CONTEXT_MENU_ITEMS).map(|_| item("x")).collect();
  assert!(validate_event(&menu(at_cap), |_| true));

  // The dismissal carries no payload, so it is validated like every other
  // payload-free event: the view must be one this broker issued.
  let dismissed = |id: u64| Event::ContextMenuDismissed { id, menu_id: 1 };
  assert!(validate_event(&dismissed(1), |_| true));
  assert!(!validate_event(&dismissed(9_999), |_| false));
}

/// The console text ceiling follows strict validation like every other
/// string ceiling: relaxed mode lets the oversized form through — but the
/// unknown-view check survives relaxation in both modes.
#[test]
fn console_text_ceiling_follows_strict_validation() {
  let ev = Event::ConsoleMessage {
    id: 1,
    level: ConsoleLevel::Warn,
    text: "x".repeat((LIMITS.max_string + 1) as usize),
  };
  let config = FeatureConfig::with_defaults();
  assert!(!validate_event_configured(&ev, &config, |_| true));

  let mut relaxed = FeatureConfig::with_defaults();
  assert!(relaxed.set(STRICT_VALIDATION_KEY, false));
  assert!(validate_event_configured(&ev, &relaxed, |_| true));
  assert!(!validate_event_configured(&ev, &relaxed, |_| false));
}

/// A held dialog's message and default value are both content-supplied and
/// ride the same string ceiling; one oversized field sinks the whole event.
/// Dialogs are rare per page but a hostile page can raise them in a loop,
/// so this is what keeps the broker's memory bounded.
#[test]
fn dialog_requested_is_bounded_and_view_scoped() {
  let ev = |message: String, default_value: String| Event::DialogRequested {
    id: 1,
    dialog_id: 1,
    kind: DialogKind::Prompt,
    message,
    default_value,
  };
  assert!(validate_event(&ev("hi".into(), "".into()), |_| true));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(&ev("hi".into(), "".into()), |_| false));

  let oversized = "x".repeat((LIMITS.max_string + 1) as usize);
  // Each field on its own sinks the event...
  assert!(!validate_event(&ev(oversized.clone(), "".into()), |_| true));
  assert!(!validate_event(&ev("".into(), oversized), |_| true));
  // ...including when both are oversized at once.
  assert!(!validate_event(
    &ev(
      "x".repeat((LIMITS.max_string + 1) as usize),
      "x".repeat((LIMITS.max_string + 1) as usize)
    ),
    |_| true
  ));
}

/// The dialog string ceiling follows strict validation like every other
/// string ceiling: relaxed mode lets the oversized form through — but the
/// unknown-view check survives relaxation in both modes.
#[test]
fn dialog_text_ceiling_follows_strict_validation() {
  let ev = Event::DialogRequested {
    id: 1,
    dialog_id: 7,
    kind: DialogKind::Alert,
    message: "x".repeat((LIMITS.max_string + 1) as usize),
    default_value: String::new(),
  };
  let config = FeatureConfig::with_defaults();
  assert!(!validate_event_configured(&ev, &config, |_| true));

  let mut relaxed = FeatureConfig::with_defaults();
  assert!(relaxed.set(STRICT_VALIDATION_KEY, false));
  assert!(validate_event_configured(&ev, &relaxed, |_| true));
  assert!(!validate_event_configured(&ev, &relaxed, |_| false));
}

/// A withdrawal carries no payload beyond the fixed-width dialog id, so only
/// the known-view check applies — and it still does.
#[test]
fn dialog_dismissed_is_view_scoped() {
  let ev = Event::DialogDismissed { id: 1, dialog_id: 7 };
  assert!(validate_event(&ev, |_| true));
  assert!(!validate_event(&ev, |_| false));
}

/// A notification's title and body are both content-supplied and ride the
/// same string ceiling; one oversized field sinks the whole event. Pages can
/// mint notifications in a loop, so this is what keeps the broker's memory
/// bounded. The ceiling is inclusive: exactly `max_string` passes on either
/// side, and an empty body is legitimate content.
#[test]
fn notification_requested_is_bounded_and_view_scoped() {
  let ev = |title: String, body: String| Event::NotificationRequested {
    id: 1,
    notification_id: 7,
    title,
    body,
  };
  assert!(validate_event(&ev("hi".into(), "there".into()), |_| true));
  // Empty strings are legitimate content, not refusals.
  assert!(validate_event(&ev(String::new(), String::new()), |_| true));
  // Exactly the ceiling passes on either side (inclusive).
  let at_cap = "x".repeat(LIMITS.max_string as usize);
  assert!(validate_event(&ev(at_cap.clone(), String::new()), |_| true));
  assert!(validate_event(&ev(String::new(), at_cap), |_| true));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(&ev("hi".into(), "there".into()), |_| false));

  let oversized = "x".repeat((LIMITS.max_string + 1) as usize);
  // Each field on its own sinks the event...
  assert!(!validate_event(&ev(oversized.clone(), "".into()), |_| true));
  assert!(!validate_event(&ev("".into(), oversized), |_| true));
  // ...including when both are oversized at once.
  assert!(!validate_event(
    &ev(
      "x".repeat((LIMITS.max_string + 1) as usize),
      "x".repeat((LIMITS.max_string + 1) as usize)
    ),
    |_| true
  ));
}

/// The notification string ceiling follows strict validation like every
/// other string ceiling: relaxed mode lets the oversized form through — but
/// the unknown-view check survives relaxation in both modes.
#[test]
fn notification_text_ceiling_follows_strict_validation() {
  let ev = Event::NotificationRequested {
    id: 1,
    notification_id: 7,
    title: "x".repeat((LIMITS.max_string + 1) as usize),
    body: String::new(),
  };
  let config = FeatureConfig::with_defaults();
  assert!(!validate_event_configured(&ev, &config, |_| true));

  let mut relaxed = FeatureConfig::with_defaults();
  assert!(relaxed.set(STRICT_VALIDATION_KEY, false));
  assert!(validate_event_configured(&ev, &relaxed, |_| true));
  assert!(!validate_event_configured(&ev, &relaxed, |_| false));
}

#[test]
fn authentication_requested_is_bounded_and_view_scoped() {
  let ev = |url: String| Event::AuthenticationRequested {
    id: 1,
    url,
    for_proxy: false,
  };
  assert!(validate_event(&ev("https://x.example/".into()), |_| true));
  assert!(!validate_event(
    &ev("x".repeat((LIMITS.max_string + 1) as usize)),
    |_| true
  ));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(&ev("https://x.example/".into()), |_| false));
}

/// The auth url's ceiling follows strict validation like every other string
/// ceiling: relaxed mode lets the oversized form through — but the
/// unknown-view check survives relaxation in both modes.
#[test]
fn auth_url_ceiling_follows_strict_validation() {
  let ev = Event::AuthenticationRequested {
    id: 1,
    url: "x".repeat((LIMITS.max_string + 1) as usize),
    for_proxy: true,
  };
  let config = FeatureConfig::with_defaults();
  assert!(!validate_event_configured(&ev, &config, |_| true));

  let mut relaxed = FeatureConfig::with_defaults();
  assert!(relaxed.set(STRICT_VALIDATION_KEY, false));
  assert!(validate_event_configured(&ev, &relaxed, |_| true));
  assert!(!validate_event_configured(&ev, &relaxed, |_| false));
}

#[test]
fn media_metadata_is_bounded_and_view_scoped() {
  let ev = |title: String, artist: String, album: String| Event::MediaMetadata {
    id: 1,
    title,
    artist,
    album,
  };
  assert!(validate_event(
    &ev("Song".into(), "Artist".into(), "Album".into()),
    |_| true
  ));
  // An oversized field in any position sinks the event.
  let oversized = "x".repeat((LIMITS.max_string + 1) as usize);
  assert!(!validate_event(
    &ev(oversized.clone(), String::new(), String::new()),
    |_| true
  ));
  assert!(!validate_event(
    &ev(String::new(), oversized.clone(), String::new()),
    |_| true
  ));
  assert!(!validate_event(&ev(String::new(), String::new(), oversized), |_| true));
  // Unknown view is rejected regardless of an otherwise valid payload.
  assert!(!validate_event(
    &ev("Song".into(), String::new(), String::new()),
    |_| false
  ));
}

#[test]
fn oversized_shared_memory_is_rejected_but_in_range_accepted() {
  let ev = |size: u64| Event::FrameReady {
    id: 1,
    handle: FrameHandle::SharedMemory { name: "f".into(), size },
  };
  assert!(validate_event(&ev(LIMITS.max_shared_memory), |_| true));
  assert!(!validate_event(&ev(LIMITS.max_shared_memory + 1), |_| true));
  // The extreme input sinks on the same branch.
  assert!(!validate_event(&ev(u64::MAX), |_| true));
}

/// Payload-free events are accepted for known views, rejected for unknown
/// ones: every inbound event must name a view the broker issued.
#[test]
fn payload_free_events_require_known_view() {
  let evs = [
    Event::LoadState {
      id: 5,
      state: LoadState::Complete,
    },
    Event::Crashed { id: 5 },
    Event::PermissionRequested {
      id: 5,
      permission: Permission::Camera,
    },
    Event::TitleChanged {
      id: 5,
      title: "t".into(),
    },
    Event::FullscreenChanged {
      id: 5,
      fullscreen: true,
    },
    Event::FullscreenChanged {
      id: 5,
      fullscreen: false,
    },
    Event::MediaPlaybackState {
      id: 5,
      state: PlaybackState::Playing,
    },
  ];
  for ev in &evs {
    assert!(validate_event(ev, |_| true), "{ev:?}");
    assert!(!validate_event(ev, |_| false), "{ev:?}");
  }
}

#[test]
fn oversized_title_is_rejected() {
  assert!(!validate_event(
    &Event::TitleChanged {
      id: 1,
      title: "t".repeat((LIMITS.max_string + 1) as usize),
    },
    |_| true
  ));
}

/// Web URLs are navigable; everything else is refused at the broker even
/// though the engine could load it. Fail-closed: a URL arriving from a
/// driver or a UI text field is untrusted input.
#[test]
fn navigable_urls_accept_only_http_and_https() {
  assert!(validate_navigable_url("https://example.com"));
  assert!(validate_navigable_url("http://example.com/path?q=1#f"));
  // Opaque/local schemes: refused, not merely unparseable.
  assert!(!validate_navigable_url("file:///etc/passwd"));
  assert!(!validate_navigable_url("data:text/html,<script>alert(1)</script>"));
  assert!(!validate_navigable_url("javascript:alert(1)"));
  assert!(!validate_navigable_url("about:config"));
  assert!(!validate_navigable_url("chrome://settings"));
  // Not a URL at all.
  assert!(!validate_navigable_url("not a url"));
  assert!(!validate_navigable_url(""));
}

/// The URL cap is the same ceiling the event path uses, applied before
/// parsing: a hostile-sized string is dropped, never parsed.
#[test]
fn navigable_url_cap_matches_event_limits() {
  let huge = format!("https://example.com/{}", "a".repeat((LIMITS.max_string + 1) as usize));
  assert!(!validate_navigable_url(&huge));
  // At the cap (but valid shape) it is still judged on scheme, not size.
  let at_cap = format!("https://example.com/{}", "a".repeat((LIMITS.max_string - 20) as usize));
  assert!(validate_navigable_url(&at_cap));
}

/// Userinfo and odd-but-legal forms still count as http(s); pin the
/// boundary so a future tightening is deliberate.
#[test]
fn navigable_url_accepts_standard_form_variants() {
  assert!(validate_navigable_url("HTTPS://EXAMPLE.COM"));
  assert!(validate_navigable_url("https://user:pass@example.com/"));
  assert!(validate_navigable_url("https://example.com:8443/x"));
  // A relative reference has no scheme: refused.
  assert!(!validate_navigable_url("/relative/path"));
}

/// Every string ceiling is a strict `>`: a string of exactly
/// `max_string` bytes is accepted by each check that has one, so flipping
/// the comparison would fail here instead of silently tightening or
/// loosening the contract.
#[test]
fn strings_at_the_exact_ceiling_are_accepted() {
  let at_cap = "x".repeat(LIMITS.max_string as usize);
  // The event-path checks size-only, so arbitrary text sits at the cap.
  assert!(validate_event(
    &Event::UrlChanged {
      id: 1,
      url: at_cap.clone(),
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::TitleChanged {
      id: 1,
      title: at_cap.clone(),
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::StatusTextChanged {
      id: 1,
      text: at_cap.clone(),
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::ConsoleMessage {
      id: 1,
      level: ConsoleLevel::Log,
      text: at_cap.clone(),
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::FrameReady {
      id: 1,
      handle: FrameHandle::SharedMemory {
        name: at_cap.clone(),
        size: 4,
      },
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::MediaMetadata {
      id: 1,
      title: at_cap.clone(),
      artist: at_cap.clone(),
      album: at_cap.clone(),
    },
    |_| true
  ));
  assert!(validate_event(
    &Event::AuthenticationRequested {
      id: 1,
      url: at_cap.clone(),
      for_proxy: false,
    },
    |_| true
  ));
  // The URL gate parses, so its at-cap string must also be a valid shape:
  // the prefix pins the total at exactly the ceiling.
  let url_at_cap = format!("https://e.{}", "a".repeat((LIMITS.max_string - 10) as usize));
  assert_eq!(url_at_cap.len() as u64, LIMITS.max_string);
  assert!(validate_navigable_url(&url_at_cap));
}

/// The configured validator must agree with the strict default.
#[test]
fn configured_validation_matches_strict_default() {
  let config = FeatureConfig::with_defaults();
  let ev = oversized_url(1);
  assert_eq!(
    validate_event(&ev, |_| true),
    validate_event_configured(&ev, &config, |_| true)
  );
}

/// Containment reporting must stay coherent on whatever host runs the
/// tests: `sandbox_status()` and `can_confine_at_spawn()` are two
/// queries into the same platform module, so a reported primitive and
/// spawn-time confinement must agree — one without the other would be
/// a wiring bug claiming containment the platform does not provide.
/// The per-OS facts themselves are pinned in `browser-platform`'s own
/// tests, so this needs no `target_os` gating of its own.
#[test]
fn containment_reporting_is_coherent_everywhere() {
  let has_primitive = sandbox_status().is_some();
  assert_eq!(has_primitive, can_confine_at_spawn());
}

/// The deployment probe must not panic on any OS and must report
/// something coherent (unknown, or at least one marker set).
#[test]
fn deployment_environment_probe_is_safe_everywhere() {
  let env = deployment_environment();
  assert!(!env.containerized || env.packaging.is_some());
}

/// The mirrored engine matrix must be safe to query everywhere and never
/// name anything outside the primitive enum. The matrix itself — which
/// OS/ISA pairs answer what — is pinned in `browser-platform`.
#[test]
fn engine_sandbox_report_is_safe_everywhere() {
  if let Some(primitive) = engine_sandbox_support() {
    // Formatting pins that the answer is always a known variant.
    let _ = format!("{primitive:?}");
  }
}

/// Confinement is the AND of user intent (the toggle), availability (the
/// mirrored matrix), and chain health (the platform's activatable fact, or
/// the `ROWSER_CONTENT_SANDBOX=1` override). Intent without a primitive must
/// never enable it — Servo's content process panics activating sandbox
/// outside its profile set — and a primitive without intent must never claim
/// it. The chain-health gate makes the assembled answer host-dependent
/// (x86-64 Linux declines), so this test derives the expectation from the
/// same facts the decision reads rather than hardcoding one platform's
/// answer.
#[test]
fn confinement_requires_intent_availability_and_a_usable_chain() {
  let mut config = FeatureConfig::with_defaults();
  // Defaults: the toggle is on. A supported pair confines exactly when the
  // chain is usable here (activatable, or forced via the env — both sides of
  // that equation read the same process env, so the expectation stays
  // coherent even if an operator exported the override).
  let expected = browser_platform::engine_sandbox_activatable() || content_sandbox_forced();
  assert_eq!(
    content_confinement(&config, Some(browser_platform::SandboxPrimitive::SeccompNamespaces)),
    expected
  );
  // No primitive: never confines, whatever else says.
  assert!(!content_confinement(&config, None));
  // Toggle off: no primitive ever confines, even where the chain is usable.
  assert!(config.set(keys::OS_POLICY, false));
  assert!(!content_confinement(
    &config,
    Some(browser_platform::SandboxPrimitive::Seatbelt)
  ));
}

/// The force override parses exactly `1` and nothing else, purely — the
/// process env itself is never mutated in tests (it is shared across
/// parallel tests and mutating it would be racy).
#[test]
fn content_sandbox_force_parses_only_one() {
  assert!(content_sandbox_forced_from(Some("1".to_string())));
  assert!(!content_sandbox_forced_from(Some("0".to_string())));
  assert!(!content_sandbox_forced_from(Some("true".to_string())));
  assert!(!content_sandbox_forced_from(Some(String::new())));
  assert!(!content_sandbox_forced_from(None));
}
