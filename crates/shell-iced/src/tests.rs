use super::*;
use browser_core::BrowserState;

/// The far end a driver waits on (ADR-0006); test-only, so it lives here
/// rather than beside [`ReplySender`], where a non-test build would flag
/// it as dead code.
type ReplyReceiver = crossbeam_channel::Receiver<browser_protocol::Reply<browser_protocol::FrameHandle>>;

#[test]
fn vertical_slice_opens_tab_and_receives_url() {
  let mut shell = Shell::new();
  let id = shell.open_tab("https://example.com").expect("navigable URL opens");
  // The stub engine replies asynchronously from a worker thread; pump
  // until the expected state arrives rather than relying on a single tick.
  for _ in 0..100 {
    shell.pump_events();
    if shell.state.tab(id).is_some_and(|t| t.url == "https://example.com") {
      break;
    }
    std::thread::yield_now();
  }
  assert_eq!(shell.state.tab(id).map(|t| t.url.as_str()), Some("https://example.com"));
}

/// Events referencing a tab the broker never created must not reach state.
#[test]
fn unknown_tab_events_are_dropped() {
  let mut shell = Shell::new();
  shell.open_tab("https://example.com").expect("navigable URL opens");
  // Nothing pushes a forged event into the channel in this stub, so
  // validate the gate directly: an id outside the broker's set is rejected.
  let forged = browser_protocol::Event::UrlChanged {
    id: 9_999,
    url: "https://evil.example".into(),
  };
  assert!(!browser_sandbox::validate_event_configured(
    &forged,
    shell.state.config(),
    |id| shell.state.has_tab(id)
  ));
  shell.pump_events();
  assert!(shell.state.tab(0).is_some());
}

/// The settings UI and the enforcement path must read the same table.
#[test]
fn feature_rows_reflect_user_toggles() {
  let mut shell = Shell::new();
  let before = shell
    .feature_rows()
    .into_iter()
    .find(|r| r.key == "network.http3")
    .expect("row");
  assert!(before.enabled && before.is_default);

  assert!(shell.set_feature("network.http3", false));
  let after = shell
    .feature_rows()
    .into_iter()
    .find(|r| r.key == "network.http3")
    .expect("row");
  assert!(!after.enabled);
  assert!(!after.is_default);
}

/// The settings screen reads the same table the enforcement path does:
/// every declared feature appears exactly once, carrying its enforcement
/// status. A row that lost its status would read as a live switch.
#[test]
fn every_declared_feature_reaches_the_ui_once() {
  let shell = Shell::new();
  let rows = shell.feature_rows();
  assert_eq!(rows.len(), browser_config::FEATURES.len());
  for feature in browser_config::FEATURES {
    let matching = rows.iter().filter(|r| r.key == feature.key).count();
    assert_eq!(matching, 1, "key {} appears {matching} times", feature.key);
  }
}

#[test]
fn undeclared_feature_cannot_be_toggled() {
  let mut shell = Shell::new();
  assert!(!shell.set_feature("not.a.real.feature", true));
}

#[test]
fn default_topology_is_split() {
  let shell = Shell::new();
  assert_eq!(shell.spawn_mode(), SpawnMode::Split);
}

/// A non-default config must be honoured at construction, not just stored.
#[test]
fn config_supplied_at_construction_selects_topology() {
  let mut config = FeatureConfig::with_defaults();
  config.set("process.model.split", false);
  let shell = Shell::with_config(config, None);
  assert_eq!(shell.spawn_mode(), SpawnMode::InProcess);
}

/// A webdriver port hosts the driver server, so `automation.enabled` must
/// be declared on for the session; without a port the declared default
/// (off) stands. Both branches: the report can never understate a running
/// session, nor invent one where there is none.
#[test]
fn webdriver_port_declares_automation_on() {
  let automation_enabled = |shell: &Shell| {
    shell
      .feature_rows()
      .into_iter()
      .find(|r| r.key == browser_config::AUTOMATION_ENABLED_KEY)
      .expect("automation row")
      .enabled
  };
  assert!(!automation_enabled(&Shell::with_config(
    FeatureConfig::with_defaults(),
    None
  )));
  assert!(automation_enabled(&Shell::with_config(
    FeatureConfig::with_defaults(),
    Some(4444)
  )));
}

fn shell_with_events(events: Vec<browser_protocol::Event>) -> (Shell, Receiver<Command>) {
  // `events_tx` feeds the shell; `shell_tx` is what the shell sends to
  // the engine.
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, command_rx) = crossbeam_channel::unbounded();
  for ev in events {
    events_tx.send(ev).expect("inject event");
  }
  let mut state = BrowserState::default();
  state.new_tab("https://known.example".into());
  let shell = Shell::with_channels(state, shell_tx, events_rx);
  (shell, command_rx)
}

/// The shell exposes the session's colour-scheme preference so the UI can
/// render it: a hardcoded palette would ignore whatever the config holds.
#[test]
fn theme_preference_follows_session_config() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (shell_tx, _command_rx) = crossbeam_channel::unbounded();
  let mut state = BrowserState::default();
  // A fresh config ships System; a restored session keeps its choice.
  assert_eq!(state.config().theme(), ThemePreference::System);
  state.config_mut().set_theme(ThemePreference::Light);
  let shell = Shell::with_channels(state, shell_tx, events_rx);
  assert_eq!(shell.theme_preference(), ThemePreference::Light);
  drop(events_tx);
}

/// The keep-alive seam (ledger EG-09): a dropped engine sender latches,
/// and stays latched.
#[test]
fn engine_running_tracks_the_engine_channel() {
  let (events_tx, events_rx) = crossbeam_channel::unbounded();
  let (command_tx, _command_rx) = crossbeam_channel::unbounded();
  let mut shell = Shell::with_channels(BrowserState::default(), command_tx, events_rx);
  // A live channel: pumping changes nothing, and the shell stays running.
  assert!(shell.engine_running());
  shell.pump_events();
  assert!(shell.engine_running());
  // The engine side goes away: one pump observes the disconnect...
  drop(events_tx);
  shell.pump_events();
  assert!(!shell.engine_running());
  // ...and the latch holds: later pumps do not revive it.
  shell.pump_events();
  assert!(!shell.engine_running());
}

/// Valid events for a known tab update state.
#[test]
fn valid_events_update_known_tabs() {
  let id = 0;
  let (mut shell, from_shell) = shell_with_events(vec![
    browser_protocol::Event::UrlChanged {
      id,
      url: "https://moved.example".into(),
    },
    browser_protocol::Event::TitleChanged {
      id,
      title: "Moved".into(),
    },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(id).expect("tab");
  assert_eq!(tab.url, "https://moved.example");
  assert_eq!(tab.title, "Moved");
  assert!(from_shell.try_recv().is_err());
}

/// The minor signals land on the tab like any other update: status text
/// feeds the status bar, and the fullscreen bit is recorded in broker state
/// (the window-mode transition itself awaits a later decision).
#[test]
fn minor_signals_update_known_tabs() {
  let id = 0;
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::StatusTextChanged {
      id,
      text: "https://hover.example/".into(),
    },
    browser_protocol::Event::FullscreenChanged { id, fullscreen: true },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(id).expect("tab");
  assert_eq!(tab.status_text, "https://hover.example/");
  assert!(tab.fullscreen);

  // Both signals also carry the rest state back.
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::StatusTextChanged {
      id,
      text: String::new(),
    },
    browser_protocol::Event::FullscreenChanged { id, fullscreen: false },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(id).expect("tab");
  assert!(tab.status_text.is_empty());
  assert!(!tab.fullscreen);
}

/// Media session events accumulate into the tab's snapshot: metadata and
/// playback state arrive as separate events and either can arrive first
/// (the UI renders the snapshot; the shell only applies validated
/// updates).
#[test]
fn media_events_accumulate_into_tab_state() {
  let id = 0;
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::MediaPlaybackState {
      id,
      state: browser_protocol::PlaybackState::Paused,
    },
    browser_protocol::Event::MediaMetadata {
      id,
      title: "Song".into(),
      artist: "Artist".into(),
      album: "Album".into(),
    },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(id).expect("tab");
  let media = tab.media.as_ref().expect("media snapshot");
  assert_eq!(media.title, "Song");
  assert_eq!(media.artist, "Artist");
  assert_eq!(media.album, "Album");
  assert_eq!(media.playback, browser_protocol::PlaybackState::Paused);
}

/// Console messages record into the tab's bounded ring in arrival order:
/// the windowed UI has no console surface yet, but broker state still
/// tracks what pages printed (the record outlives navigations — pinned in
/// browser-core).
#[test]
fn console_messages_accumulate_into_tab_state() {
  let id = 0;
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::ConsoleMessage {
      id,
      level: browser_protocol::ConsoleLevel::Warn,
      text: "careful".into(),
    },
    browser_protocol::Event::ConsoleMessage {
      id,
      level: browser_protocol::ConsoleLevel::Error,
      text: "boom".into(),
    },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(id).expect("tab");
  assert_eq!(
    tab.console.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
    vec!["careful", "boom"]
  );
  assert_eq!(tab.console[0].level, browser_protocol::ConsoleLevel::Warn);
  assert_eq!(tab.console[1].level, browser_protocol::ConsoleLevel::Error);
}

/// Notifications are display-only UI: they land in the shell's read cache,
/// newest wins per view (a page minting them in a loop replaces the toast
/// rather than stacking unbounded UI), and broker state holds no record.
#[test]
fn notifications_keep_the_latest_per_view() {
  let (mut shell, _from_shell) = shell_with_events(vec![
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
  ]);
  shell.pump_events();
  let held = shell.notification(0).expect("the latest notice is held");
  assert_eq!(held.0, 2, "newest wins per view");
  assert_eq!(held.1, "second");
  // An empty body is legitimate content and rides verbatim.
  assert_eq!(held.2, "");
}

/// A dismissal clears the notice only when its id is still the one held: a
/// close button drawn for an older notice cannot clear a newer one that
/// arrived in between, and dismissing nothing is a no-op.
#[test]
fn dismiss_notification_refuses_stale_ids() {
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::NotificationRequested {
    id: 0,
    notification_id: 5,
    title: "notice".into(),
    body: "body".into(),
  }]);
  shell.pump_events();
  // A stale id changes nothing.
  assert!(!shell.dismiss_notification(0, 4));
  assert!(shell.notification(0).is_some());
  // An unknown view changes nothing.
  assert!(!shell.dismiss_notification(9_999, 5));
  // The held id clears it.
  assert!(shell.dismiss_notification(0, 5));
  assert!(shell.notification(0).is_none());
  // A second dismissal of the same id finds nothing.
  assert!(!shell.dismiss_notification(0, 5));
}

/// Notification edge cases die in validation — unknown view and oversized
/// payload alike — so the cache never sees them.
#[test]
fn hostile_notifications_never_reach_the_cache() {
  let oversized = "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize);
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::NotificationRequested {
      id: 9_999,
      notification_id: 1,
      title: "orphan".into(),
      body: String::new(),
    },
    browser_protocol::Event::NotificationRequested {
      id: 0,
      notification_id: 2,
      title: oversized.clone(),
      body: String::new(),
    },
    browser_protocol::Event::NotificationRequested {
      id: 0,
      notification_id: 3,
      title: String::new(),
      body: oversized,
    },
  ]);
  shell.pump_events();
  assert!(shell.notification(0).is_none());
}

/// Closing a tab prunes its notification cache with the rest of the
/// per-tab read caches, and the engine hears about the close.
#[test]
fn close_tab_prunes_the_notification_cache() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::NotificationRequested {
    id: 0,
    notification_id: 1,
    title: "notice".into(),
    body: "body".into(),
  }]);
  shell.pump_events();
  assert!(shell.notification(0).is_some());
  shell.close_tab(0);
  assert!(shell.notification(0).is_none());
  match from_shell.try_recv().expect("the close command") {
    Command::CloseView { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Hostile events are dropped without touching state or crashing.
#[test]
fn hostile_events_are_dropped() {
  let (mut shell, _from_shell) = shell_with_events(vec![
    // Unknown tab.
    browser_protocol::Event::UrlChanged {
      id: 9_999,
      url: "https://evil.example".into(),
    },
    // Oversized payload for a known tab, under strict validation.
    browser_protocol::Event::UrlChanged {
      id: 0,
      url: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
    },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(0).expect("tab");
  assert_eq!(tab.url, "https://known.example", "hostile event applied");
}

/// Disabling strict validation lets oversized payloads through, which is
/// the documented (if inadvisable) behaviour of that toggle.
#[test]
fn relaxed_validation_allows_oversized_payloads() {
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::UrlChanged {
    id: 0,
    url: "x".repeat((browser_sandbox::LIMITS.max_string + 1) as usize),
  }]);
  shell.set_feature("sandbox.strict_validation", false);
  shell.pump_events();
  assert_eq!(
    shell.state.tab(0).expect("tab").url.len(),
    (browser_sandbox::LIMITS.max_string + 1) as usize
  );
}

/// Send a capture request and return the reply channel's receiver, so a
/// test asserts on what the driver would actually observe.
fn capture_request(id: browser_protocol::ViewId) -> (browser_protocol::Request, ReplyReceiver) {
  let (reply_tx, reply_rx) = crossbeam_channel::unbounded();
  (
    browser_protocol::Request::CaptureFrame { id, reply: reply_tx },
    reply_rx,
  )
}

/// With `automation.enabled` off (the default), driver requests are
/// refused even for a valid tab: the gate is feature-level, not request-level.
#[test]
fn driver_requests_are_refused_when_automation_is_off() {
  let (mut shell, _from_shell) = shell_with_events(vec![]);
  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request), "the answer must still be delivered");
  assert_eq!(
    reply_rx.recv().expect("a reply"),
    browser_protocol::Reply::Refused,
    "the gate off is a refusal, not an absence"
  );
}

/// With the toggle on, a valid request passes validation and is accepted.
/// A capture for a view the engine has not painted yet is answered with
/// `Unavailable` — distinct from a refusal: the driver was allowed to ask.
#[test]
fn an_unpainted_view_answers_unavailable_not_refused() {
  let (mut shell, _from_shell) = shell_with_events(vec![]);
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  assert_eq!(
    reply_rx.recv().expect("a reply"),
    browser_protocol::Reply::Unavailable,
    "nothing painted yet is not a refusal"
  );
}

/// Even with automation on, an unknown tab is rejected — the driver cannot
/// capture a view the broker never created.
#[test]
fn driver_requests_for_unknown_views_are_rejected_when_enabled() {
  let (mut shell, _from_shell) = shell_with_events(vec![]);
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));
  let (request, reply_rx) = capture_request(9_999);
  assert!(shell.handle_request(request));
  assert_eq!(reply_rx.recv().expect("a reply"), browser_protocol::Reply::Refused);
}

/// A capture is served from the frame the engine announced: the reply is a
/// store descriptor, never pixels in-band (ADR-0006 zero-copy rule).
#[test]
fn capture_returns_the_frame_store_descriptor() {
  let name = "capture-descriptor".to_string();
  assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.clone(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  match reply_rx.recv().expect("a reply") {
    browser_protocol::Reply::Ok(browser_protocol::FrameHandle::SharedMemory { size, .. }) => {
      assert_eq!(size, 4)
    }
    other => panic!("expected a shared-memory descriptor, got {other:?}"),
  }
  browser_frames::remove(&name);
}

/// A GPU-texture frame is capturable despite having no store entry to
/// resolve: the driver gets the descriptor back verbatim, and the view
/// stays undrawable (no pixels behind it). The shared-memory twin is
/// pinned by `capture_returns_the_frame_store_descriptor`.
#[test]
fn gpu_textures_are_capturable_but_not_drawable() {
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::GpuTexture {
      platform_handle: 42,
      stride: browser_sandbox::LIMITS.max_stride,
      format: 1,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  match reply_rx.recv().expect("a reply") {
    browser_protocol::Reply::Ok(browser_protocol::FrameHandle::GpuTexture {
      platform_handle,
      stride,
      ..
    }) => {
      assert_eq!(platform_handle, 42);
      assert_eq!(stride, browser_sandbox::LIMITS.max_stride);
    }
    other => panic!("expected the GPU descriptor back, got {other:?}"),
  }
  assert!(shell.frame(0).is_none(), "a GPU handle has no pixels to draw");
}

/// A capture is answered once: the descriptor is handed to the driver and
/// consumed, so a repeat capture cannot report a frame that is no longer
/// the current one.
#[test]
fn capture_is_answered_once_per_frame() {
  let name = "capture-once".to_string();
  assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.clone(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  assert!(matches!(
    reply_rx.recv().expect("first reply"),
    browser_protocol::Reply::Ok(_)
  ));

  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  assert_eq!(
    reply_rx.recv().expect("second reply"),
    browser_protocol::Reply::Unavailable,
    "a consumed capture must not be served twice"
  );
  browser_frames::remove(&name);
}

/// A driver that abandons its request must not break the broker: the send
/// fails, and the shell reports that no answer was delivered rather than
/// panicking or hanging.
#[test]
fn an_abandoned_request_is_reported_not_panicked() {
  let name = "capture-abandoned".to_string();
  assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.clone(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  let (reply_tx, reply_rx) = crossbeam_channel::unbounded();
  let request = browser_protocol::Request::CaptureFrame { id: 0, reply: reply_tx };
  // Drop the receiving end before the broker answers.
  drop(reply_rx);
  assert!(
    !shell.handle_request(request),
    "a failed send is not a delivered answer"
  );
  browser_frames::remove(&name);
}

/// A descriptor whose store entry the engine has already evicted must not
/// be served: the engine drops a view's previous frame on its next paint,
/// which can land between the announcement and the capture, and handing
/// back an unresolvable name would break the contract above.
#[test]
fn an_evicted_frame_is_not_served_as_a_capture() {
  let name = "capture-evicted".to_string();
  assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.clone(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  // The engine paints again and evicts the announced frame before the
  // shell's next pump — exactly what `paint_views` does each iteration.
  browser_frames::remove(&name);

  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  assert_eq!(
    reply_rx.recv().expect("a reply"),
    browser_protocol::Reply::Unavailable,
    "an evicted frame must not be served as an unresolvable descriptor"
  );
}

/// A `FrameReady` naming a frame the store does not have must not make the
/// view capturable: the descriptor would name a store entry the driver
/// cannot open, which is worse than reporting no frame at all. The frame is
/// left out of the store *and* the descriptor unrecorded.
#[test]
fn a_frame_absent_from_the_store_is_not_capturable() {
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: "never-stored-capture".to_string(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.set_feature(browser_config::AUTOMATION_ENABLED_KEY, true));

  // Nothing painted: the honest answer is "nothing to describe", not a
  // descriptor for a frame that does not exist.
  let (request, reply_rx) = capture_request(0);
  assert!(shell.handle_request(request));
  assert_eq!(
    reply_rx.recv().expect("a reply"),
    browser_protocol::Reply::Unavailable,
    "an unresolvable frame must not be served as a capture"
  );
  assert!(shell.frame(0).is_none(), "the frame must not be rendered either");
}

/// Closing a tab must drop its capture descriptor along with its pixels.
#[test]
fn closing_a_tab_drops_its_capture() {
  let name = "capture-closed".to_string();
  assert!(browser_frames::put(&name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.clone(),
      size: 4,
    },
  }]);
  shell.pump_events();
  shell.close_tab(0);
  assert!(shell.captured.is_empty(), "a closed tab must not keep a capture");
  browser_frames::remove(&name);
}

/// Payload-free events reach only the tab's load outcome (ADR-0012 phase
/// 1): progress chatter keeps the tab loading, then the crash is recorded
/// as `Crashed`; content-derived state — the URL, owned by `UrlChanged` —
/// is untouched, and the tab survives (the session keeps running).
#[test]
fn payload_free_events_update_only_the_load_outcome() {
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::LoadState {
      id: 0,
      state: browser_protocol::LoadState::Progress(0.5),
    },
    browser_protocol::Event::Crashed { id: 0 },
  ]);
  shell.pump_events();
  let tab = shell.state.tab(0).expect("tab");
  assert_eq!(tab.url, "https://known.example");
  assert_eq!(tab.load, browser_core::LoadOutcome::Crashed);
}

/// A `FrameReady` for a known tab pulls the named frame out of the store
/// into the shell's per-tab frame cache.
#[test]
fn frame_ready_stores_the_named_frame() {
  let name = "shell-test-frame";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 2, 1, vec![0x11u8; 8]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 8,
    },
  }]);
  shell.pump_events();
  let frame = shell.frame(0).expect("frame must be cached");
  assert_eq!(frame.width, 2);
  assert_eq!(frame.height, 1);
  assert_eq!(frame.pixels, vec![0x11u8; 8]);
  browser_frames::remove(name);
}

/// A `FrameReady` for an unknown tab is dropped by the validation gate
/// before the frame is ever resolved.
#[test]
fn frame_ready_for_unknown_tab_is_dropped() {
  let name = "shell-test-unknown";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 9_999,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 4,
    },
  }]);
  shell.pump_events();
  // The frame is still in the store (the shell never claimed it) and the
  // shell holds nothing for the forged id.
  assert!(browser_frames::get(name).is_some());
  assert!(shell.frame(9_999).is_none());
  browser_frames::remove(name);
}

/// Closing a tab drops its cached frame: the view is gone and the shell
/// must not keep rendering (or holding) pixels for it.
#[test]
fn closing_a_tab_drops_its_frame() {
  let name = "shell-test-close";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0x22u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FrameReady {
    id: 0,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 4,
    },
  }]);
  shell.pump_events();
  assert!(shell.frame(0).is_some());
  shell.close_tab(0);
  assert!(shell.frame(0).is_none(), "closed tab must not keep a frame");
  browser_frames::remove(name);
}

/// Each `FrameReady` that lands bumps the tab's frame generation (the UI
/// caches its image handle against it); a frame that fails to resolve
/// bumps nothing, and closing the tab resets the counter with everything
/// else.
#[test]
fn each_frame_ready_bumps_the_frame_generation() {
  let name_a = "shell-test-gen-a";
  let name_b = "shell-test-gen-b";
  browser_frames::remove(name_a);
  browser_frames::remove(name_b);
  assert!(browser_frames::put(name_a, 1, 1, vec![0x44u8; 4]));
  assert!(browser_frames::put(name_b, 1, 1, vec![0x55u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name_a.to_string(),
        size: 4,
      },
    },
    // An unresolvable frame must not bump the counter.
    browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: "shell-test-gen-absent".to_string(),
        size: 4,
      },
    },
    browser_protocol::Event::FrameReady {
      id: 0,
      handle: browser_protocol::FrameHandle::SharedMemory {
        name: name_b.to_string(),
        size: 4,
      },
    },
  ]);
  assert_eq!(shell.frame_version(0), 0, "no frame has landed yet");
  shell.pump_events();
  assert_eq!(shell.frame_version(0), 2, "only resolved frames bump");
  shell.close_tab(0);
  assert_eq!(shell.frame_version(0), 0, "closing must drop the generation");
  browser_frames::remove(name_a);
  browser_frames::remove(name_b);
}

/// A `FaviconChanged` carrying a stored handle pulls the icon out of the
/// frame store into the shell's per-tab favicon cache, exactly like a
/// frame — and bumps the favicon generation with it.
#[test]
fn favicon_changed_caches_the_named_icon() {
  let name = "shell-test-favicon";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0x77u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FaviconChanged {
    id: 0,
    handle: Some(browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 4,
    }),
  }]);
  assert_eq!(shell.favicon_version(0), 0, "no icon has landed yet");
  shell.pump_events();
  let icon = shell.favicon(0).expect("icon must be cached");
  assert_eq!((icon.width, icon.height), (1, 1));
  assert_eq!(icon.pixels, vec![0x77u8; 4]);
  assert_eq!(shell.favicon_version(0), 1);
  browser_frames::remove(name);
}

/// A `FaviconChanged` for an unknown tab is dropped by the validation gate
/// before the icon is ever resolved: the store keeps its entry and the
/// shell holds nothing for the forged id.
#[test]
fn favicon_changed_for_unknown_tab_is_dropped() {
  let name = "shell-test-favicon-unknown";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FaviconChanged {
    id: 9_999,
    handle: Some(browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 4,
    }),
  }]);
  shell.pump_events();
  // The icon is still in the store (the shell never claimed it).
  assert!(browser_frames::get(name).is_some());
  assert!(shell.favicon(9_999).is_none());
  browser_frames::remove(name);
}

/// Closing a tab drops its cached favicon and resets the generation: the
/// view is gone and none of it may outlive the tab.
#[test]
fn closing_a_tab_drops_its_favicon() {
  let name = "shell-test-favicon-close";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0x33u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::FaviconChanged {
    id: 0,
    handle: Some(browser_protocol::FrameHandle::SharedMemory {
      name: name.to_string(),
      size: 4,
    }),
  }]);
  shell.pump_events();
  assert!(shell.favicon(0).is_some());
  assert_eq!(shell.favicon_version(0), 1);
  shell.close_tab(0);
  assert!(shell.favicon(0).is_none(), "closed tab must not keep a favicon");
  assert_eq!(shell.favicon_version(0), 0, "closing must drop the generation");
  browser_frames::remove(name);
}

/// A `FaviconChanged` with no handle is a real clear: the cached icon is
/// dropped and the generation bumps, so consumers rebuild to "no icon"
/// instead of keeping a stale one.
#[test]
fn favicon_changed_without_a_handle_clears_the_cache() {
  let name = "shell-test-favicon-clear";
  browser_frames::remove(name);
  assert!(browser_frames::put(name, 1, 1, vec![0x66u8; 4]));
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::FaviconChanged {
      id: 0,
      handle: Some(browser_protocol::FrameHandle::SharedMemory {
        name: name.to_string(),
        size: 4,
      }),
    },
    browser_protocol::Event::FaviconChanged { id: 0, handle: None },
  ]);
  shell.pump_events();
  assert!(shell.favicon(0).is_none(), "a clear must drop the cached icon");
  assert_eq!(shell.favicon_version(0), 2, "the clear counts as a change");
  browser_frames::remove(name);
}

/// A dead engine (its command receiver dropped) must not hang or break the
/// broker: commands are dropped with a log, tab state still updates, and
/// the shell keeps answering.
#[test]
fn the_broker_keeps_working_when_the_engine_is_gone() {
  // `_events_tx` (underscore binding, not `let _ =`) keeps the events
  // channel alive for the whole test.
  let (_events_tx, events_rx) = crossbeam_channel::unbounded();
  let (to_engine_tx, engine_side_rx) = crossbeam_channel::unbounded();
  drop(engine_side_rx); // the engine is gone: no one receives commands
  let state = BrowserState::default();
  let mut shell = Shell::with_channels(state, to_engine_tx, events_rx);
  let id = shell.open_tab("https://example.com").expect("navigable URL opens");
  assert!(shell.tab(id).is_some(), "the tab exists regardless of the engine");
  assert!(shell.navigate(id, "https://other.example"));
  assert!(shell.go_back(id));
  shell.close_tab(id);
}

#[test]
fn open_tab_forwards_a_create_view_command() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  let id = shell.open_tab("https://target.example").expect("navigable URL opens");
  match from_shell.recv().expect("command") {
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
      assert_eq!(
        shell.state.tab(id).map(|t| t.url.as_str()),
        Some("https://target.example")
      );
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Navigating an open tab sends a `Navigate` for that tab and leaves the
/// tab count unchanged — navigation is in place, not a new tab.
#[test]
fn navigate_forwards_navigate_command_for_known_tab() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  assert!(shell.navigate(0, "https://target.example"));
  match from_shell.recv().expect("command") {
    Command::Navigate { id, url } => {
      assert_eq!(id, 0);
      assert_eq!(url, "https://target.example");
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert_eq!(shell.tab_urls().len(), 1);
}

/// Navigation to an unknown tab is refused, not forwarded.
#[test]
fn navigate_to_unknown_tab_is_refused() {
  let (mut shell, _from_shell) = shell_with_events(vec![]);
  assert!(!shell.navigate(9_999, "https://evil.example"));
}

/// A refused (non-navigable) URL opens nothing: no tab, no id, and no
/// `CreateView` on the wire — the engine never learns of the attempt.
/// The address bar and any automation request are both untrusted inputs
/// here, so both entry points must fail closed.
#[test]
fn non_navigable_urls_open_nothing_and_send_no_command() {
  for url in [
    "file:///etc/passwd",
    "data:text/html,<script>alert(1)</script>",
    "javascript:alert(1)",
    "about:config",
    "chrome://settings",
    "not a url",
    "",
  ] {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    assert!(
      shell.open_tab(url).is_none(),
      "refused to open: {url:?} must not open a tab"
    );
    // The seeded tab is the only one: the refused URL added nothing.
    assert_eq!(
      shell.tab_urls(),
      vec![(0, "https://known.example".to_string())],
      "no tab added for {url:?}"
    );
    // The refused URL must never reach the engine channel.
    assert!(from_shell.try_recv().is_err(), "no command for {url:?}");
  }
}

/// Navigation to a refused URL is likewise fail-closed: no `Navigate`
/// command on the wire, the tab untouched, and the broker's tab set
/// unchanged.
#[test]
fn non_navigable_urls_navigate_nothing_and_send_no_command() {
  for url in [
    "file:///etc/passwd",
    "data:text/html,<script>alert(1)</script>",
    "javascript:alert(1)",
    "about:config",
    "",
  ] {
    let (mut shell, from_shell) = shell_with_events(vec![]);
    assert!(
      !shell.navigate(0, url),
      "refused to navigate: {url:?} must not navigate"
    );
    // The tab still holds its original URL; nothing was sent.
    assert_eq!(
      shell.tab(0).map(|t| t.url.as_str()),
      Some("https://known.example"),
      "tab {url:?} must be untouched"
    );
    assert!(from_shell.try_recv().is_err(), "no command for {url:?}");
  }
}

/// Back/Forward are pure history steps: one command each, for the
/// selected tab, and unknown tabs are refused without sending.
#[test]
fn history_steps_forward_step_commands() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  assert!(shell.go_back(0));
  match from_shell.recv().expect("back command") {
    Command::GoBack { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(shell.go_forward(0));
  match from_shell.recv().expect("forward command") {
    Command::GoForward { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(!shell.go_back(9_999));
  assert!(!shell.go_forward(9_999));
}

/// Reload is a pure command like the history steps: one command, for the
/// named tab, and unknown tabs are refused without sending.
#[test]
fn reload_forwards_a_reload_command() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  assert!(shell.reload(0));
  match from_shell.recv().expect("reload command") {
    Command::Reload { id } => assert_eq!(id, 0),
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(!shell.reload(9_999));
}

/// Closing a tab forgets it in the broker and tells the engine to tear
/// the view down over the same channel.
#[test]
fn close_tab_forwards_close_view_command() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  let id = shell.open_tab("https://target.example").expect("navigable URL opens");
  shell.close_tab(id);
  assert!(shell.state.tab(id).is_none());
  // First the CreateView from open_tab, then the CloseView from close_tab.
  let _create = from_shell.recv().expect("create command");
  match from_shell.recv().expect("close command") {
    Command::CloseView { id: closed } => assert_eq!(closed, id),
    other => panic!("unexpected command: {other:?}"),
  }
}

/// The tab-id set is checked at pump time, so a tab closed before the
/// pump drops events that were already in flight for it.
#[test]
fn events_for_tabs_closed_before_pump_are_dropped() {
  let (mut shell, _from_shell) = shell_with_events(vec![browser_protocol::Event::UrlChanged {
    id: 0,
    url: "https://moved.example".into(),
  }]);
  shell.close_tab(0);
  shell.pump_events();
  assert!(shell.state.tab(0).is_none());
}

#[test]
fn default_matches_new() {
  let a = Shell::default();
  let b = Shell::new();
  assert_eq!(a.spawn_mode(), b.spawn_mode());
  assert_eq!(a.feature_rows().len(), b.feature_rows().len());
}

/// A permission request from content waits for the user; deciding
/// "allow" records the grant and notifies content over the same seam
/// (ADR-0006: the user decides, the driver/content never self-grants).
#[test]
fn permission_decision_is_recorded_and_notified() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
    id: 0,
    permission: browser_protocol::Permission::Camera,
  }]);
  shell.pump_events();
  assert_eq!(shell.pending_permissions(0), vec![browser_protocol::Permission::Camera]);
  assert!(!shell.has_permission(0, &browser_protocol::Permission::Camera));

  assert!(shell.decide_permission(0, browser_protocol::Permission::Camera, true));
  assert!(shell.pending_permissions(0).is_empty());
  assert!(shell.has_permission(0, &browser_protocol::Permission::Camera));
  match from_shell.recv().expect("grant command") {
    Command::GrantPermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Camera);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// A denial is notified as `RevokePermission` so content can observe the
/// outcome; nothing is recorded as granted.
#[test]
fn permission_denial_notifies_without_granting() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
    id: 0,
    permission: browser_protocol::Permission::Microphone,
  }]);
  shell.pump_events();
  assert!(shell.decide_permission(0, browser_protocol::Permission::Microphone, false));
  assert!(shell.pending_permissions(0).is_empty());
  assert!(!shell.has_permission(0, &browser_protocol::Permission::Microphone));
  match from_shell.recv().expect("revoke command") {
    Command::RevokePermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Microphone);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// A decision for something not pending is stale: it changes nothing and
/// sends nothing over the wire.
#[test]
fn stale_permission_decisions_are_refused() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  assert!(!shell.decide_permission(0, browser_protocol::Permission::Camera, true));
  assert!(!shell.decide_permission(0, browser_protocol::Permission::Camera, false));
  assert!(from_shell.try_recv().is_err());
}

/// With brokering off (the declared downgrade), a request is granted
/// directly at pump time and notified without a prompt.
#[test]
fn unbrokered_permission_requests_grant_and_notify_immediately() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::PermissionRequested {
    id: 0,
    permission: browser_protocol::Permission::Geolocation,
  }]);
  shell.set_feature(browser_config::keys::BROKERED_PERMISSIONS, false);
  shell.pump_events();
  assert!(shell.has_permission(0, &browser_protocol::Permission::Geolocation));
  assert!(shell.pending_permissions(0).is_empty());
  match from_shell.recv().expect("grant command") {
    Command::GrantPermission { id, permission } => {
      assert_eq!(id, 0);
      assert_eq!(permission, browser_protocol::Permission::Geolocation);
    }
    other => panic!("unexpected command: {other:?}"),
  }
}

/// Dialog requests are recorded on the tab in arrival order, with the
/// engine-assigned ids and the content text intact for the prompt to
/// render. A request naming an unknown view dies in validation — the
/// boundary that stops content impersonating a tab it was not given — so it
/// is held nowhere.
#[test]
fn dialog_requests_are_recorded_on_the_tab() {
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 7,
      kind: browser_protocol::DialogKind::Alert,
      message: "hello".into(),
      default_value: String::new(),
    },
    browser_protocol::Event::DialogRequested {
      id: 9_999,
      dialog_id: 1,
      kind: browser_protocol::DialogKind::Confirm,
      message: "orphan".into(),
      default_value: String::new(),
    },
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 8,
      kind: browser_protocol::DialogKind::Prompt,
      message: "your name?".into(),
      default_value: "ada".into(),
    },
  ]);
  shell.pump_events();
  let held = shell.pending_dialogs(0);
  assert_eq!(held.len(), 2, "arrival order is preserved; the orphan is dropped");
  assert_eq!(held[0].dialog_id, 7);
  assert_eq!(held[0].kind, browser_protocol::DialogKind::Alert);
  assert_eq!(held[0].message, "hello");
  assert_eq!(held[1].dialog_id, 8);
  assert_eq!(held[1].default_value, "ada");
}

/// A decision rides the wire only when it is valid for the dialog's kind and
/// its text is bounded; every refusal leaves the record held (the page stays
/// blocked, correctly, until a correctable answer arrives). Stale ids and
/// unknown tabs change nothing. The thin wiring is deliberately repeated per
/// shell, so this crate pins its own copy of the mechanics; the kind rule's
/// branch table lives with `browser_protocol`.
#[test]
fn dialog_decisions_ride_the_wire_only_when_valid() {
  let (mut shell, from_shell) = shell_with_events(vec![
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
  ]);
  shell.pump_events();

  // An alert acknowledges: accepted, no text.
  assert!(shell.resolve_dialog(0, 1, true, None));
  match from_shell.recv().expect("decision command") {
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
  assert!(from_shell.try_recv().is_err(), "a stale decision sends nothing");

  // A prompt accept without text is refused — fail-closed, never fabricated
  // — and the dialog stays held; over-long text is refused rather than
  // clamped. Both leave the wire untouched.
  assert!(!shell.resolve_dialog(0, 3, true, None));
  let long = "x".repeat(browser_protocol::MAX_PROMPT_TEXT_LEN + 1);
  assert!(!shell.resolve_dialog(0, 3, true, Some(long)));
  assert!(from_shell.try_recv().is_err(), "a refusal sends nothing");
  assert_eq!(
    shell.pending_dialogs(0).len(),
    2,
    "the confirm and prompt are still held"
  );

  // The bounded entry rides the wire verbatim.
  assert!(shell.resolve_dialog(0, 3, true, Some("ada".into())));
  match from_shell.recv().expect("decision command") {
    Command::DialogDecision {
      id,
      dialog_id,
      accepted,
      text,
    } => {
      assert_eq!((id, dialog_id), (0, 3));
      assert!(accepted);
      assert_eq!(text.as_deref(), Some("ada"));
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // An unknown tab holds nothing to decide.
  assert!(!shell.resolve_dialog(9_999, 1, true, None));
  assert!(from_shell.try_recv().is_err(), "an unknown tab sends nothing");
}

/// The dismissal notice forgets the record without touching the wire: the
/// engine's drop semantics already resolved the dialog (alert →
/// acknowledged, confirm/prompt → cancelled), so there is nothing left to
/// answer. A late decision for the forgotten id finds nothing held.
#[test]
fn dialog_dismissal_forgets_the_record_without_a_command() {
  let (mut shell, from_shell) = shell_with_events(vec![
    browser_protocol::Event::DialogRequested {
      id: 0,
      dialog_id: 5,
      kind: browser_protocol::DialogKind::Confirm,
      message: "sure?".into(),
      default_value: String::new(),
    },
    browser_protocol::Event::DialogDismissed { id: 0, dialog_id: 5 },
  ]);
  shell.pump_events();
  assert!(shell.pending_dialogs(0).is_empty());
  assert!(from_shell.try_recv().is_err(), "a dismissal carries no decision");
  // A late decision for the dismissed id is stale.
  assert!(!shell.resolve_dialog(0, 5, true, None));
  assert!(from_shell.try_recv().is_err());
}

/// Input reaches the engine for known tabs only: an event for a tab that
/// no longer exists is dropped silently, so a tab closed mid-gesture can
/// never resurrect a command for it.
#[test]
fn input_events_reach_the_engine_only_for_known_tabs() {
  let (mut shell, from_shell) = shell_with_events(vec![]);
  // The harness opens exactly one tab (id 0).
  let event = browser_protocol::InputEvent::PointerMoved { x: 1.0, y: 2.0 };
  shell.send_input(0, event.clone());
  match from_shell.try_recv() {
    Ok(Command::InputEvent { id, event: received }) => {
      assert_eq!(id, 0);
      match received {
        browser_protocol::InputEvent::PointerMoved { x, y } => assert_eq!((x, y), (1.0, 2.0)),
        other => panic!("unexpected event: {other:?}"),
      }
    }
    other => panic!("unexpected command: {other:?}"),
  }

  shell.send_input(9_999, event);
  assert!(from_shell.try_recv().is_err());
}

/// A failed https load from address-bar scheme inference retries once over
/// http: the fallback armed on the tab becomes an ordinary `Navigate`
/// command. The retry is one-shot by construction — taking the fallback is
/// destructive, so a second failure for the same tab sends nothing.
#[test]
fn failed_load_retries_over_http_exactly_once() {
  let (mut shell, from_shell) = shell_with_events(vec![
    browser_protocol::Event::LoadState {
      id: 0,
      state: browser_protocol::LoadState::Failed,
    },
    browser_protocol::Event::LoadState {
      id: 0,
      state: browser_protocol::LoadState::Failed,
    },
  ]);
  shell.set_scheme_fallback(0, Some("http://google.com/".into()));
  shell.pump_events();
  match from_shell.try_recv() {
    Ok(Command::Navigate { id, url }) => {
      assert_eq!(id, 0);
      assert_eq!(url, "http://google.com/");
    }
    other => panic!("unexpected command: {other:?}"),
  }
  assert!(from_shell.try_recv().is_err());
}

/// `network.https_only` governs the retry at fire time: enabling it after
/// the fallback was armed suppresses it, and the tab keeps the failed
/// https load as its recorded outcome.
#[test]
fn https_only_turned_on_mid_session_suppresses_the_retry() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::LoadState {
    id: 0,
    state: browser_protocol::LoadState::Failed,
  }]);
  shell.set_scheme_fallback(0, Some("http://google.com/".into()));
  shell.set_feature(browser_config::keys::HTTPS_ONLY, true);
  shell.pump_events();
  assert_eq!(
    shell.state.tab(0).map(|tab| tab.load),
    Some(browser_core::LoadOutcome::Failed)
  );
  assert!(from_shell.try_recv().is_err());
}

/// Shutdown signals the engine by closing the command channel — the
/// worker's "broker gone" exit — rather than inventing a lifecycle
/// protocol variant, and it is idempotent: a second call finds nothing
/// left to signal or join.
#[test]
fn shutdown_closes_the_command_channel_and_is_idempotent() {
  let (mut shell, command_rx) = shell_with_events(vec![]);
  shell.shutdown();
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
  shell.shutdown();
}

/// After shutdown no engine exists to reach: commands the UI would still
/// send (a late click, opening a tab) are dropped by design — there is
/// nothing to deliver them to, and nothing failed.
#[test]
fn commands_after_shutdown_reach_no_engine() {
  let (mut shell, command_rx) = shell_with_events(vec![]);
  shell.shutdown();
  shell.open_tab("https://example.com").expect("navigable URL opens");
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
}

/// Dropping the shell signals the engine exactly as `shutdown` does: the
/// windowed runtime drops the app state as its run loop unwinds, and that
/// drop must end the session — signalling without an explicit call is the
/// whole point.
#[test]
fn dropping_the_shell_signals_the_engine() {
  let (shell, command_rx) = shell_with_events(vec![]);
  drop(shell);
  assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Disconnected)));
}

/// The production constructor owns a live worker thread; shutdown must
/// wait for its teardown ack (bounded) and join it — the join is what keeps
/// the engine's teardown inside this process. Channel-injected shells never
/// carry a worker, so this is the only test that exercises the bounded-join
/// branch: a running stub worker must ack and join promptly rather than
/// deadlock or panic. The engine-side contract (the worker ends cleanly
/// when signalled, and the sentinel fires even on panic-unwind) is pinned in
/// `browser-engine-servo`'s tests.
#[test]
fn shutdown_joins_a_live_worker() {
  let mut shell = Shell::new();
  shell.open_tab("https://example.com").expect("navigable URL opens");
  shell.shutdown();
}

/// A menu content opened is recorded on the tab for the UI to draw; an
/// event for a view that no longer exists is dropped by validation, and a
/// menu arriving while another is held replaces it (the engine withdraws
/// the previous one before a new one arrives).
#[test]
fn context_menu_open_is_recorded_on_the_tab() {
  let (mut shell, _from_shell) = shell_with_events(vec![
    browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 7,
      items: vec![browser_protocol::ContextMenuItem::Item {
        label: "Back".into(),
        action: browser_protocol::ContextMenuAction::GoBack,
        enabled: true,
      }],
    },
    // Unknown view: validation refused it before it ever got here.
    browser_protocol::Event::ContextMenuOpened {
      id: 9_999,
      menu_id: 1,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    },
    // A newer menu replaces the held one.
    browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 8,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    },
  ]);
  shell.pump_events();
  let menu = shell.pending_menu(0).expect("menu held");
  assert_eq!(menu.menu_id, 8);
  assert!(shell.pending_menu(9_999).is_none());
}

/// The selection rides the wire as `ContextMenuAction`, the dismissal as
/// `ContextMenuDismissed`, and only for a menu this shell still holds: a
/// panel drawn for a withdrawn menu cannot answer a newer one, and an
/// unknown tab answers nothing.
#[test]
fn context_menu_answers_ride_the_wire_only_for_held_menus() {
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::ContextMenuOpened {
    id: 0,
    menu_id: 3,
    items: vec![browser_protocol::ContextMenuItem::Item {
      label: "Reload".into(),
      action: browser_protocol::ContextMenuAction::Reload,
      enabled: true,
    }],
  }]);
  shell.pump_events();

  assert!(shell.resolve_menu(0, 3, browser_protocol::ContextMenuAction::Reload));
  match from_shell.try_recv().expect("menu command") {
    Command::ContextMenuAction { id, menu_id, action } => {
      assert_eq!((id, menu_id), (0, 3));
      assert_eq!(action, browser_protocol::ContextMenuAction::Reload);
    }
    other => panic!("unexpected command: {other:?}"),
  }

  // The spent id is stale: nothing held under it, nothing sent.
  assert!(!shell.resolve_menu(0, 3, browser_protocol::ContextMenuAction::GoBack));
  assert!(from_shell.try_recv().is_err(), "a stale answer sends nothing");

  // A fresh menu takes the dismissal affordance.
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::ContextMenuOpened {
    id: 0,
    menu_id: 4,
    items: vec![browser_protocol::ContextMenuItem::Separator],
  }]);
  shell.pump_events();
  assert!(shell.dismiss_menu(0, 4));
  match from_shell.try_recv().expect("menu command") {
    Command::ContextMenuDismissed { id, menu_id } => assert_eq!((id, menu_id), (0, 4)),
    other => panic!("unexpected command: {other:?}"),
  }

  // A mismatched menu id is stale even while a menu is held.
  let (mut shell, from_shell) = shell_with_events(vec![browser_protocol::Event::ContextMenuOpened {
    id: 0,
    menu_id: 5,
    items: vec![browser_protocol::ContextMenuItem::Separator],
  }]);
  shell.pump_events();
  assert!(!shell.dismiss_menu(0, 99));
  assert!(from_shell.try_recv().is_err(), "a mismatched id sends nothing");

  // An unknown tab holds nothing to answer.
  assert!(!shell.resolve_menu(9_999, 1, browser_protocol::ContextMenuAction::GoBack));
  assert!(!shell.dismiss_menu(9_999, 1));
  assert!(from_shell.try_recv().is_err(), "an unknown tab sends nothing");
}

/// The engine's withdrawal forgets the record without touching the wire: its
/// drop semantics already resolved the menu ("no selection"). A late answer
/// for the dismissed id is stale.
#[test]
fn context_menu_withdrawal_forgets_the_record_without_a_command() {
  let (mut shell, from_shell) = shell_with_events(vec![
    browser_protocol::Event::ContextMenuOpened {
      id: 0,
      menu_id: 6,
      items: vec![browser_protocol::ContextMenuItem::Separator],
    },
    browser_protocol::Event::ContextMenuDismissed { id: 0, menu_id: 6 },
  ]);
  shell.pump_events();
  assert!(shell.pending_menu(0).is_none());
  assert!(from_shell.try_recv().is_err(), "a withdrawal carries no answer");
  // A late answer for the withdrawn id is stale.
  assert!(!shell.resolve_menu(0, 6, browser_protocol::ContextMenuAction::GoBack));
  assert!(from_shell.try_recv().is_err());
}
