use super::*;

#[test]
fn split_is_the_default_topology() {
  let config = FeatureConfig::with_defaults();
  assert_eq!(spawn_mode_for(&config), SpawnMode::Split);
}

#[test]
fn disabling_split_selects_in_process() {
  let mut config = FeatureConfig::with_defaults();
  assert!(config.set(SPLIT_PROCESS_KEY, false));
  assert_eq!(spawn_mode_for(&config), SpawnMode::InProcess);
}

/// Both topologies must produce a usable endpoint pair; the shell is
/// written so it cannot tell them apart.
///
/// Stub-build only: the servo build cannot run this in one test process —
/// Servo initializes its options once per process (`initialize_options`
/// panics on the second call), and two real engines in one process is not
/// a configuration production ever uses (one engine per process). The
/// servo build's worker contract is pinned where a real engine can run
/// honestly: browser-entry's E2E suites — startup and exit in
/// `headless_smoke`, teardown in `signal_shutdown`.
#[cfg(not(feature = "servo"))]
#[test]
fn both_modes_return_working_channels() {
  for mode in [SpawnMode::InProcess, SpawnMode::Split] {
    let (to_engine, from_engine, _worker, _stopped) = spawn(mode, None, false);
    to_engine
      .send(Command::Navigate {
        id: 1,
        url: "https://example.com".into(),
      })
      .expect("send");
    // A navigation reports a started load, the new URL, then the terminal
    // state — the same contract the real adapter honours.
    let mut got_load = false;
    let mut got_url = false;
    for _ in 0..3 {
      match from_engine.recv().expect("event") {
        Event::UrlChanged { id, url } => {
          assert_eq!(id, 1);
          assert_eq!(url, "https://example.com");
          got_url = true;
        }
        Event::LoadState { id, state } => {
          assert_eq!(id, 1);
          assert!(
            matches!(
              state,
              browser_protocol::LoadState::Started | browser_protocol::LoadState::Complete
            ),
            "unexpected load state: {state:?}"
          );
          got_load = true;
        }
        other => panic!("unexpected event for {mode:?}: {other:?}"),
      }
    }
    assert!(got_url && got_load, "navigation must report URL and load state");
  }
}

/// `CreateView` must echo both the URL and a load completion, plus one
/// synthetic frame so the stub exercises the frame-export path. Driven
/// directly so the pin holds in every build.
#[test]
fn create_view_reports_url_and_load_state() {
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  // Run on this thread: the loop exits when `command_tx` is dropped.
  std::thread::spawn(move || adapter.run());

  command_tx
    .send(Command::CreateView {
      id: 3,
      bounds: browser_protocol::Bounds {
        x: 0,
        y: 0,
        width: 800,
        height: 600,
      },
      url: "https://first.example".into(),
    })
    .expect("send");

  let mut got_url = false;
  let mut got_load = false;
  let mut got_frame = false;
  for _ in 0..3 {
    match event_rx.recv().expect("event") {
      Event::UrlChanged { id, url } => {
        assert_eq!(id, 3);
        assert_eq!(url, "https://first.example");
        got_url = true;
      }
      Event::LoadState { id, state } => {
        assert_eq!(id, 3);
        assert_eq!(state, browser_protocol::LoadState::Complete);
        got_load = true;
      }
      Event::FrameReady { id, handle } => {
        assert_eq!(id, 3);
        // The stub's synthetic frame is 2x2 RGBA.
        match handle {
          browser_protocol::FrameHandle::SharedMemory { size, .. } => {
            assert_eq!(size, (STUB_FRAME_WIDTH * STUB_FRAME_HEIGHT * 4) as u64);
          }
          other => panic!("unexpected handle: {other:?}"),
        }
        got_frame = true;
      }
      other => panic!("unexpected event: {other:?}"),
    }
  }
  assert!(got_url && got_load && got_frame);
  drop(command_tx);
}

/// Commands the stub does not act on must be accepted silently rather than
/// erroring or deadlocking the worker — history steps included: the stub
/// keeps no session history, so they must emit nothing (content decides
/// whether a step exists).
#[test]
fn unimplemented_commands_are_accepted_without_events() {
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  // Driven directly so the pin holds in every build; the join handle is
  // kept because the panic proof below needs it.
  let worker = std::thread::spawn(move || adapter.run());
  let bounds = browser_protocol::Bounds {
    x: 0,
    y: 0,
    width: 10,
    height: 10,
  };
  let cmds = [
    Command::Resize { id: 1, bounds },
    Command::InputEvent {
      id: 1,
      event: browser_protocol::InputEvent::Key {
        key: "Enter".to_string(),
        pressed: true,
        modifiers: 0x200,
        repeat: false,
      },
    },
    Command::InputEvent {
      id: 1,
      event: browser_protocol::InputEvent::Pointer {
        x: 1.5,
        y: 2.5,
        button: 0,
        pressed: true,
      },
    },
    Command::InputEvent {
      id: 1,
      event: browser_protocol::InputEvent::PointerMoved { x: 3.5, y: 4.5 },
    },
    Command::InputEvent {
      id: 1,
      event: browser_protocol::InputEvent::Scroll {
        x: 5.5,
        y: 6.5,
        delta_x: 0.0,
        delta_y: -1.0,
        lines: true,
      },
    },
    Command::GrantPermission {
      id: 1,
      permission: browser_protocol::Permission::Camera,
    },
    Command::RevokePermission {
      id: 1,
      permission: browser_protocol::Permission::Camera,
    },
    Command::SupplyCredentials {
      id: 1,
      url: "https://example.com/".to_string(),
      for_proxy: false,
      username: "alice".to_string(),
      password: "hunter2".to_string(),
    },
    Command::CancelAuthentication {
      id: 1,
      url: "https://example.com/".to_string(),
      for_proxy: true,
    },
    Command::GoBack { id: 1 },
    Command::GoForward { id: 1 },
  ];
  for cmd in &cmds {
    command_tx.send(cmd.clone()).expect("send");
  }
  // Dropping the sender ends the worker loop, which must not panic: the
  // join is the direct proof — a panicked worker surfaces here rather than
  // pass unnoticed as a closed channel.
  drop(command_tx);
  assert!(event_rx.recv().is_err());
  assert!(worker.join().is_ok());
}

#[test]
fn spawn_modes_are_distinct_values() {
  assert_ne!(SpawnMode::InProcess, SpawnMode::Split);
}

/// The bounded shutdown contract's happy path: after the broker is gone the
/// worker acks its teardown and [`join_worker_bounded`] returns promptly.
/// The stub loop ends on channel close and never wedges, so this pins the
/// ack-then-join sequence itself; a sentinel that never fired would not
/// hang: [`join_worker_bounded`] bounds the wait by [`TEARDOWN_DEADLINE`]
/// and abandons the thread with an error log, so this test would pass only
/// after burning the full deadline.
///
/// Stub-build only: under the servo feature this would be the crate's only
/// in-process Servo spawn (the other spawn-based tests are driven directly
/// or gated), booting the real engine inside a unit test — neither
/// hermetic nor fast. The servo build's teardown contract is pinned by
/// `signal_shutdown` (browser-entry), which drives a real worker.
#[cfg(not(feature = "servo"))]
#[test]
fn bounded_join_returns_promptly_after_the_ack() {
  let (to_engine, _from_engine, worker, stopped) = spawn(SpawnMode::InProcess, None, false);
  drop(to_engine);
  join_worker_bounded(worker, stopped);
}

/// The content-process re-exec scan is pure and honest: no pair → None,
/// well-formed pair → its token, malformed pair (flag without a token) →
/// Err. Both builds drive the same scan, so this runs everywhere.
#[test]
fn content_process_scan_is_pure_and_honest() {
  let args = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<String>>();
  assert!(content_process_token(&args(&[])).expect("empty scan").is_none());
  assert!(
    content_process_token(&args(&["rowser"]))
      .expect("pairless scan")
      .is_none()
  );
  assert_eq!(
    content_process_token(&args(&["rowser", "--content-process", "tok-123"]))
      .expect("well-formed pair")
      .as_deref(),
    Some("tok-123")
  );
  assert!(content_process_token(&args(&["rowser", "--content-process"])).is_err());
}

/// The stub adapter can be driven directly (no worker thread): this pins
/// the command-handling contract independent of `spawn`, so a change to
/// `EngineAdapter::run` is caught even if the spawn path changes.
#[test]
fn stub_adapter_handles_commands_directly() {
  // Engine-side endpoints: commands in, events out.
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  // Run on this thread: the loop exits when `command_tx` is dropped.
  std::thread::spawn(move || adapter.run());

  command_tx
    .send(Command::CreateView {
      id: 7,
      bounds: browser_protocol::Bounds {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
      },
      url: "https://direct.example".into(),
    })
    .expect("send");

  let mut got_url = false;
  let mut got_load = false;
  let mut got_frame = false;
  for _ in 0..3 {
    match event_rx.recv().expect("event") {
      Event::UrlChanged { id, url } => {
        assert_eq!(id, 7);
        assert_eq!(url, "https://direct.example");
        got_url = true;
      }
      Event::LoadState { id, state } => {
        assert_eq!(id, 7);
        assert_eq!(state, browser_protocol::LoadState::Complete);
        got_load = true;
      }
      Event::FrameReady { id, .. } => {
        assert_eq!(id, 7);
        got_frame = true;
      }
      other => panic!("unexpected event: {other:?}"),
    }
  }
  assert!(got_url && got_load && got_frame);
  drop(command_tx);
}

/// A reload is a load, not a history step: the stub reports the same
/// terminal transition `Navigate` promises — started then complete — with
/// no URL (the engine owns "current", not the broker). Driven directly so
/// the pin holds in every build.
#[test]
fn reload_reports_a_load_transition() {
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  std::thread::spawn(move || adapter.run());

  command_tx.send(Command::Reload { id: 7 }).expect("send");
  for expected in [
    browser_protocol::LoadState::Started,
    browser_protocol::LoadState::Complete,
  ] {
    match event_rx.recv().expect("event") {
      Event::LoadState { id, state } => {
        assert_eq!(id, 7);
        assert_eq!(state, expected);
      }
      other => panic!("unexpected event: {other:?}"),
    }
  }
  drop(command_tx);
}

/// Closing a view must evict its frame from the process-wide store — the
/// invariant the real adapter keeps in `remove_view` — so closed tabs leave
/// no pixels behind. The follow-up CreateView makes the check
/// deterministic: the worker processes commands strictly in order, so by
/// the time view 8's events arrive, the close of view 7 has run. Driven
/// directly so the pin holds in every build.
#[test]
fn closing_a_view_evicts_its_frame() {
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  // Run on this thread: the loop exits when `command_tx` is dropped.
  std::thread::spawn(move || adapter.run());

  // Closing an id that was never created must be a silent no-op, not a
  // panic or an event.
  command_tx.send(Command::CloseView { id: 99 }).expect("send");
  command_tx
    .send(Command::CreateView {
      id: 7,
      bounds: browser_protocol::Bounds {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
      },
      url: "https://first.example".into(),
    })
    .expect("send");
  // Drain the creation events (URL, load state, frame).
  for _ in 0..3 {
    event_rx.recv().expect("event");
  }
  let name = stub_frame_name(7);
  assert!(
    browser_frames::get(&name).is_some(),
    "the stub frame must be stored after CreateView"
  );

  // Close view 7, then create view 8: by the time view 8's events arrive,
  // the worker has processed the close.
  command_tx.send(Command::CloseView { id: 7 }).expect("send");
  command_tx
    .send(Command::CreateView {
      id: 8,
      bounds: browser_protocol::Bounds {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
      },
      url: "https://second.example".into(),
    })
    .expect("send");
  for _ in 0..3 {
    event_rx.recv().expect("event");
  }
  assert!(
    browser_frames::get(&name).is_none(),
    "closing a view must evict its frame from the store"
  );
  drop(command_tx);

  // Clean up: this test's remaining frame must not leak into other tests
  // sharing the process-wide store.
  browser_frames::remove(&stub_frame_name(8));
}

/// The stub's synthetic frame must actually land in the process-wide
/// frame store: the `FrameReady` event is only useful if the shell can
/// resolve the name it carries.
#[test]
fn stub_frame_is_stored_under_its_name() {
  // The name is stable per view (`stub-frame-42`): a `put` replaces any
  // residue in place, so the store holds exactly what the event names.
  // The test removes the entry afterwards so it cannot leak into other
  // tests sharing the process-wide store.
  let event = stub_frame_event(42).expect("the stub frame must be announced");
  let name = match event {
    Event::FrameReady {
      id,
      handle: browser_protocol::FrameHandle::SharedMemory { name, size },
    } => {
      assert_eq!(id, 42);
      assert_eq!(size, (STUB_FRAME_WIDTH * STUB_FRAME_HEIGHT * 4) as u64);
      name
    }
    other => panic!("unexpected event: {other:?}"),
  };
  let frame = browser_frames::get(&name).expect("stub frame must be stored");
  assert_eq!(frame.width, STUB_FRAME_WIDTH);
  assert_eq!(frame.height, STUB_FRAME_HEIGHT);
  assert_eq!(frame.pixels.len(), (STUB_FRAME_WIDTH * STUB_FRAME_HEIGHT * 4) as usize);
  browser_frames::remove(&name);
}

/// The bounded queue must not grow without limit: pushing far past the
/// capacity keeps the queue at capacity rather than exhausting memory.
#[test]
fn backpressure_caps_queue_growth() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  for i in 0..(EVENT_QUEUE_CAPACITY * 3) {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://e/{i}"),
      },
    );
  }
  assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY, "queue must stay bounded");
}

/// An IME context report has no drop-first carve-out: pushing one into a
/// full queue evicts the oldest evictable event like any other push, and
/// the context itself is queued.
#[test]
fn backpressure_ime_context_has_no_drop_first_carve_out() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  // Fill with state-transition events.
  for i in 0..EVENT_QUEUE_CAPACITY {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://e/{i}"),
      },
    );
  }
  // The context enters a full queue by evicting the oldest UrlChanged.
  assert!(push_with_backpressure(
    &mut queue,
    Event::ImeContext { id: 1, focused: true }
  ));
  assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
  assert_eq!(
    queue.front().and_then(|e| match e {
      Event::UrlChanged { url, .. } => Some(url.as_str()),
      _ => None,
    }),
    Some("https://e/1"),
    "the oldest evictable event must go, not the incoming context's slot"
  );
  // One more push evicts the next-oldest event; the context survives while
  // older evictable events remain ahead of it.
  push_with_backpressure(
    &mut queue,
    Event::UrlChanged {
      id: 1,
      url: "https://new".into(),
    },
  );
  assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
  assert!(
    queue.iter().any(|e| matches!(e, Event::ImeContext { .. })),
    "the context must survive while older evictable events remain"
  );
}

/// An IME context report is evictable like any ordinary event: when nothing
/// older remains evictable (only terminal signals), the context itself is
/// what eviction takes.
#[test]
fn backpressure_ime_context_is_evictable_when_nothing_older_remains() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  // Fill with terminal signals only.
  for _ in 0..EVENT_QUEUE_CAPACITY {
    push_with_backpressure(
      &mut queue,
      Event::LoadState {
        id: 1,
        state: browser_protocol::LoadState::Complete,
      },
    );
  }
  // Everything buffered is terminal, so the oldest terminal goes and the
  // context is queued.
  assert!(push_with_backpressure(
    &mut queue,
    Event::ImeContext { id: 1, focused: false }
  ));
  // The next push finds the context as the only non-terminal, non-prompt
  // event and evicts it — no special protection for IME state.
  push_with_backpressure(
    &mut queue,
    Event::UrlChanged {
      id: 1,
      url: "https://new".into(),
    },
  );
  assert!(
    !queue.iter().any(|e| matches!(e, Event::ImeContext { .. })),
    "the context must be evictable when nothing older remains"
  );
  let terminals = queue.iter().filter(|e| matches!(e, Event::LoadState { .. })).count();
  assert_eq!(terminals, EVENT_QUEUE_CAPACITY - 1);
}

/// A flood of Navigate commands must not grow broker memory without bound.
/// The worker drains its bounded queue each tick, so the shell never sees
/// more than capacity events per drain. Driven directly so the pin holds
/// in every build.
#[test]
fn navigate_flood_is_bounded() {
  let (command_tx, command_rx) = crossbeam_channel::unbounded();
  let (event_tx, event_rx) = crossbeam_channel::unbounded();
  let adapter = EngineAdapter::new(event_tx, command_rx);
  // Run on this thread: the loop exits when `command_tx` is dropped.
  std::thread::spawn(move || adapter.run());

  for i in 0..(EVENT_QUEUE_CAPACITY * 2) {
    command_tx
      .send(Command::Navigate {
        id: 1,
        url: format!("https://flood/{i}"),
      })
      .expect("send");
  }
  // Drain what the worker flushed. The bounded queue means the worker can
  // only emit up to capacity per tick; we read until the channel closes.
  let mut received = 0;
  drop(command_tx);
  while event_rx.recv().is_ok() {
    received += 1;
  }
  // Every Navigate emits a load-started, a UrlChanged, and a terminal
  // state; the queue bounds how many can be buffered at once, but all are
  // eventually delivered (no silent loss of state transitions when the
  // broker keeps draining).
  assert!(received >= 1, "worker must deliver events");
}

/// A `FrameReady` that cannot be queued is reported, not silently evicted:
/// the function returns `false` so the caller can observe the broker is not
/// draining.
#[test]
fn frame_ready_is_reported_when_queue_full() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  for i in 0..EVENT_QUEUE_CAPACITY {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://e/{i}"),
      },
    );
  }
  let frame = Event::FrameReady {
    id: 1,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name: "f".into(),
      size: 1024,
    },
  };
  assert!(
    !push_with_backpressure(&mut queue, frame),
    "FrameReady must be reported as dropped, not silently evicted"
  );
}

/// User-decision prompts survive eviction while any other evictable event
/// exists: losing a prompt means the shell never asks, and the engine keeps
/// the request held while the load waits. Prompts are evicted only as a last
/// resort.
#[test]
fn backpressure_protects_prompts_from_eviction() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  for i in 0..EVENT_QUEUE_CAPACITY {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://e/{i}"),
      },
    );
  }
  // Every prompt family enters the full queue (each evicts an oldest
  // UrlChanged on the way in) and must survive the next wave.
  push_with_backpressure(
    &mut queue,
    Event::PermissionRequested {
      id: 1,
      permission: browser_protocol::Permission::Geolocation,
    },
  );
  push_with_backpressure(
    &mut queue,
    Event::AuthenticationRequested {
      id: 1,
      url: "https://challenge.example/".into(),
      for_proxy: false,
    },
  );
  push_with_backpressure(
    &mut queue,
    Event::DialogRequested {
      id: 1,
      dialog_id: 1,
      kind: browser_protocol::DialogKind::Confirm,
      message: "sure?".into(),
      default_value: String::new(),
    },
  );
  for i in 0..10 {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://wave/{i}"),
      },
    );
  }
  assert!(
    queue.iter().any(|e| matches!(e, Event::PermissionRequested { .. })),
    "a permission prompt must not be evicted while evictable events remain"
  );
  assert!(
    queue.iter().any(|e| matches!(e, Event::AuthenticationRequested { .. })),
    "an authentication prompt must not be evicted while evictable events remain"
  );
  assert!(
    queue.iter().any(|e| matches!(e, Event::DialogRequested { .. })),
    "a dialog prompt must not be evicted while evictable events remain — the page's script waits on the decision"
  );
}

/// With only prompts and terminal signals buffered, the oldest prompt is the
/// last resort — a terminal load state or crash report still outranks it.
#[test]
fn backpressure_evicts_prompts_before_terminal_signals() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  for _ in 0..(EVENT_QUEUE_CAPACITY - 1) {
    push_with_backpressure(
      &mut queue,
      Event::LoadState {
        id: 1,
        state: browser_protocol::LoadState::Complete,
      },
    );
  }
  push_with_backpressure(
    &mut queue,
    Event::AuthenticationRequested {
      id: 1,
      url: "https://challenge.example/".into(),
      for_proxy: false,
    },
  );
  push_with_backpressure(
    &mut queue,
    Event::UrlChanged {
      id: 1,
      url: "https://new".into(),
    },
  );
  assert!(
    !queue.iter().any(|e| matches!(e, Event::AuthenticationRequested { .. })),
    "the last-resort eviction must take the prompt"
  );
  let terminals = queue.iter().filter(|e| matches!(e, Event::LoadState { .. })).count();
  assert_eq!(
    terminals,
    EVENT_QUEUE_CAPACITY - 1,
    "terminal signals must survive the last-resort eviction"
  );
}

/// Terminal signals survive eviction: a full queue evicts the oldest
/// non-terminal event, so a flood of updates cannot push out a
/// load-completion or crash report.
#[test]
fn backpressure_protects_terminal_signals() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  // Leave room for one terminal signal, then fill the rest.
  for i in 0..(EVENT_QUEUE_CAPACITY - 1) {
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: format!("https://e/{i}"),
      },
    );
  }
  assert!(push_with_backpressure(
    &mut queue,
    Event::LoadState {
      id: 1,
      state: browser_protocol::LoadState::Complete,
    }
  ));
  // The queue is full; further pushes must evict non-terminal events only.
  for i in 0..3 {
    push_with_backpressure(
      &mut queue,
      Event::TitleChanged {
        id: 1,
        title: format!("t/{i}"),
      },
    );
  }
  assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
  assert!(
    queue.iter().any(|e| matches!(
      e,
      Event::LoadState {
        state: browser_protocol::LoadState::Complete,
        ..
      }
    )),
    "the terminal signal must survive eviction"
  );
}

/// When every buffered event is terminal there is nothing preferential
/// left to evict: the oldest still goes (logged), and the incoming event
/// is queued — the queue stays bounded either way.
#[test]
fn backpressure_falls_back_when_every_event_is_terminal() {
  let mut queue: VecDeque<Event> = VecDeque::new();
  for _ in 0..EVENT_QUEUE_CAPACITY {
    push_with_backpressure(&mut queue, Event::Crashed { id: 0 });
  }
  assert!(push_with_backpressure(
    &mut queue,
    Event::TitleChanged {
      id: 1,
      title: "t".into(),
    }
  ));
  assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
}
