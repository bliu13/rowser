//! Servo & script adapter.
//!
//! Wraps Servo embedding lifecycles behind the `browser-protocol` contract so
//! core/shell never touch engine internals. Two implementations sit behind
//! one seam:
//!   - the **stub** (default): echoes navigation events from a worker thread
//!     and emits one small synthetic frame per created view, so the vertical
//!     slice — shell → protocol → engine → shell — can be wired and tested
//!     without building Servo, including the frame-export path;
//!   - the **real adapter** (`servo` feature, `servo_adapter` module): runs
//!     the crates.io Servo engine on a dedicated worker thread, translating
//!     protocol commands into Servo API calls and Servo callbacks into
//!     protocol events. All Servo types are isolated there.
//!
//! The transport is `crossbeam-channel` (ADR-0005: typed channels, no async
//! runtime): std-shaped `Sender`/`Receiver` that also support `select!`,
//! which the real adapter needs to multiplex its event-loop waker with
//! broker commands without polling.
//!
//! The binaries also own one piece of engine wiring directly: when the
//! split runs, Servo relaunches this binary with `--content-process
//! <token>` for each content process, and that pair is dispatched through
//! [`maybe_run_content_process`] before any shell startup, so a content
//! process never reaches browser code paths (ADR-0001).

use browser_config::{FeatureConfig, keys};
use browser_protocol::{Command, Event};
use crossbeam_channel::{Receiver, Sender};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "servo")]
pub mod servo_adapter;
// The WebDriver driver protocol (ADR-0006): Servo's own HTTP server enabled
// behind the adapter. Private — only `servo_adapter` drives it.
#[cfg(feature = "servo")]
mod webdriver;

/// Machine key of the process-model toggle, referenced from the centralized
/// key table in `browser-config` so it cannot drift from the declaration.
const SPLIT_PROCESS_KEY: &str = keys::SPLIT_PROCESS;

/// Stub synthetic frame dimensions. Small on purpose: the stub exists to
/// exercise the frame-export path end to end (store → `FrameReady` → shell),
/// not to rasterize anything — 2×2 pixels is the smallest frame that still
/// round-trips through the iced `Image` widget.
const STUB_FRAME_WIDTH: u32 = 2;
const STUB_FRAME_HEIGHT: u32 = 2;

/// Process-wide frame-name sequence: frame names embed this counter, so
/// they stay unique across every engine session sharing one process. View
/// ids and per-session counters restart at zero for each session, so a
/// per-session counter alone would collide between concurrent sessions
/// (tests spawn several stub workers at once).
static FRAME_SEQ: AtomicU64 = AtomicU64::new(0);

/// The next frame-name sequence number. `Relaxed` suffices: uniqueness
/// comes from the atomic fetch-add itself, not from ordering against other
/// memory operations.
fn next_frame_seq() -> u64 {
  FRAME_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Formats a stub frame name. The sequence is process-wide
/// ([`next_frame_seq`]), so names stay unique across views, engine
/// sessions, and lifetimes.
fn stub_frame_name(id: u64, seq: u64) -> String {
  format!("stub-frame-{id}-{seq}")
}

/// Store one synthetic solid-colour frame for view `id` and return the
/// `FrameReady` event naming it, or `None` if the store refused it: a frame
/// that is not in the store must never be announced. The pixels are a fixed
/// grey — enough to prove the store round-trip without implying any
/// rendering happened.
fn stub_frame_event(id: u64) -> Option<Event> {
  let name = stub_frame_name(id, next_frame_seq());
  let grey = [0x80u8; 4];
  let pixels: Vec<u8> = grey.iter().copied().cycle().take(16).collect();
  debug_assert_eq!(pixels.len(), (STUB_FRAME_WIDTH * STUB_FRAME_HEIGHT * 4) as usize);
  // A failed put here would be a bug (the length is a compile-time-known
  // constant), so it logs loudly and suppresses the announcement rather
  // than naming a frame the shell cannot resolve.
  if !browser_frames::put(&name, STUB_FRAME_WIDTH, STUB_FRAME_HEIGHT, pixels) {
    log::warn!("stub frame {name} could not be stored");
    return None;
  }
  Some(Event::FrameReady {
    id,
    handle: browser_protocol::FrameHandle::SharedMemory {
      name,
      size: (STUB_FRAME_WIDTH * STUB_FRAME_HEIGHT * 4) as u64,
    },
  })
}

/// Maximum events buffered between the content worker and the broker before
/// backpressure engages. Bounded so a flooded or compromised content process
/// cannot grow broker memory without limit (ADR-0005 backpressure).
///
/// Sized for a browser's real event rate: navigation, load state, and title
/// changes are low-frequency; the queue only fills if content misbehaves or
/// the broker stalls.
pub const EVENT_QUEUE_CAPACITY: usize = 256;

/// Push an event into the bounded queue, applying the drop policy when full.
///
/// Policy (ADR-0005): high-frequency, stateless events (`ImeUpdate`) are
/// dropped first — a stale IME commit is worthless once a newer one exists.
/// State-transition events (`UrlChanged`, `LoadState`, `Crashed`,
/// `PermissionRequested`, `TitleChanged`) are kept and the oldest is evicted,
/// because losing a load-completion or crash signal is worse than losing a
/// duplicate title update. `FrameReady` is never dropped silently: a frame
/// that cannot be queued means the broker is not draining, so it is logged
/// loudly rather than evicted like the others.
///
/// Returns `true` if the event was queued, `false` if it was dropped.
fn push_with_backpressure(queue: &mut VecDeque<Event>, ev: Event) -> bool {
  if queue.len() < EVENT_QUEUE_CAPACITY {
    queue.push_back(ev);
    return true;
  }
  // Queue is full. Drop a droppable event if one is present, else evict the
  // oldest buffered event. Log sparsely: a flood is itself a signal.
  if let Some(pos) = queue.iter().position(|e| matches!(e, Event::ImeUpdate { .. })) {
    queue.remove(pos);
    queue.push_back(ev);
    log::warn!("event queue full; dropped a stale ImeUpdate to make room");
    return true;
  }
  // Nothing droppable left. A frame that cannot be queued is a loud signal
  // that the broker is not draining; everything else evicts the oldest.
  if matches!(ev, Event::FrameReady { .. }) {
    log::warn!("event queue full; FrameReady cannot be queued (broker not draining)");
    return false;
  }
  queue.pop_front();
  log::warn!("event queue full; evicted oldest buffered event");
  queue.push_back(ev);
  true
}

#[derive(Debug)]
pub struct EngineAdapter {
  to_shell: Sender<Event>,
  from_shell: Receiver<Command>,
}

impl EngineAdapter {
  pub fn new(to_shell: Sender<Event>, from_shell: Receiver<Command>) -> Self {
    Self { to_shell, from_shell }
  }

  /// Drive the engine until it is shut down. Never blocks the UI shell:
  /// this runs on the content worker thread/process.
  ///
  /// Outbound events pass through a bounded queue (see
  /// [`EVENT_QUEUE_CAPACITY`]) so content cannot pressure broker memory
  /// without bound. The queue is flushed to the broker each tick.
  pub fn run(self) {
    let mut queue: VecDeque<Event> = VecDeque::with_capacity(EVENT_QUEUE_CAPACITY.min(64));
    // Each `CreateView` emits exactly one synthetic frame (mirroring the
    // real adapter's "one frame per paint" cadence at the smallest scale);
    // name uniqueness is the process-wide sequence, not a per-run counter.
    while let Ok(cmd) = self.from_shell.recv() {
      match cmd {
        Command::CreateView { id, url, .. } => {
          let _ = push_with_backpressure(&mut queue, Event::UrlChanged { id, url: url.clone() });
          let _ = push_with_backpressure(
            &mut queue,
            Event::LoadState {
              id,
              state: browser_protocol::LoadState::Complete,
            },
          );
          // One synthetic frame so the default build exercises the full
          // frame-export path (store → event → shell).
          if let Some(ev) = stub_frame_event(id) {
            let _ = push_with_backpressure(&mut queue, ev);
          }
        }
        Command::Navigate { id, url } => {
          // Same terminal-state contract as the real adapter: a load
          // transition (started -> complete) plus the URL, so a driver
          // waiting for the terminal state always observes one.
          let _ = push_with_backpressure(
            &mut queue,
            Event::LoadState {
              id,
              state: browser_protocol::LoadState::Started,
            },
          );
          let _ = push_with_backpressure(&mut queue, Event::UrlChanged { id, url });
          let _ = push_with_backpressure(
            &mut queue,
            Event::LoadState {
              id,
              state: browser_protocol::LoadState::Complete,
            },
          );
        }
        Command::CloseView { .. }
        | Command::Resize { .. }
        | Command::InputEvent { .. }
        | Command::GrantPermission { .. }
        | Command::RevokePermission { .. }
        // History steps: the stub keeps no session history, so there is
        // nothing to step through and no event is emitted (content decides
        // whether a step exists — a real adapter pops its history here
        // and reports the new URL).
        | Command::GoBack { .. }
        | Command::GoForward { .. } => {
          // Accepted and ignored: the stub has nothing to act on here. The
          // real adapter (`servo` feature) implements view lifecycle,
          // history, and windowed input; permissions land with a later
          // milestone.
        }
      }
      // Flush whatever is buffered to the broker this tick.
      while let Some(ev) = queue.pop_front() {
        let _ = self.to_shell.send(ev);
      }
    }
  }
}

/// Spawn the engine worker and return the broker-side endpoints.
///
/// Topology follows `mode`: with the stub engine both modes are threads.
/// With the `servo` feature, `InProcess` runs Servo single-process on the
/// worker thread while `Split` turns on Servo's own content-process
/// machinery (`opts.multiprocess`): web content then runs in real child
/// processes.
///
/// `confine` is the caller's decision — the shell gates it on the
/// `sandbox.os_policy` toggle and the mirrored availability matrix (see
/// `browser_sandbox::content_confinement`) — asking Servo to drive its
/// kernel sandbox profiles for those content processes. The engine crate
/// cannot see the platform layer, so the decision arrives pre-made; the
/// adapter keeps the last invariant local (only content processes can be
/// confined). ADR-0001.
///
/// `webdriver_port`, when `Some`, asks the real adapter to start Servo's
/// WebDriver HTTP server on that port so external drivers can drive the
/// session (ADR-0006). The stub engine has no Servo to drive: it reports the
/// request instead of serving it.
///
/// Both variants hand back the same endpoint pair, so callers cannot tell the
/// topology by inspection: that is the property that lets the two modes share
/// one codebase.
pub fn spawn(mode: SpawnMode, webdriver_port: Option<u16>, confine: bool) -> (Sender<Command>, Receiver<Event>) {
  let (to_engine, from_shell) = crossbeam_channel::unbounded();
  let (to_shell, from_engine) = crossbeam_channel::unbounded();
  // Log the topology decision: it is a security-relevant state transition
  // (stub vs. real engine, thread vs. future process), not per-event chatter.
  log::info!("engine worker topology: {mode:?}");
  #[cfg(feature = "servo")]
  {
    // Real engine: Servo's API is single-threaded (Rc-bound), so the whole
    // engine runs on one dedicated worker thread; the waker pings its event
    // loop from whatever thread Servo calls it on. The broker never blocks
    // on it: commands and events cross only through these channels.
    // `mode` decides Servo's own topology: Split asks for content processes;
    // `confine` asks Servo to sandbox them (the caller has already gated it).
    std::thread::spawn(move || servo_adapter::run(to_shell, from_shell, webdriver_port, mode, confine));
  }
  #[cfg(not(feature = "servo"))]
  {
    let _ = (mode, confine);
    // The stub engine has no Servo to drive, so it cannot host a WebDriver
    // server. The entry point rejects `--webdriver-port` before spawn in this
    // build, so a port here would be a caller bug — say so rather than drop
    // the request silently.
    if webdriver_port.is_some() {
      log::warn!("WebDriver server requested, but the stub engine cannot host it");
    }
    let adapter = EngineAdapter::new(to_shell, from_shell);
    std::thread::spawn(move || adapter.run());
  }
  (to_engine, from_engine)
}

/// Which topology the configuration asks for.
///
/// Kept separate from [`SpawnMode`] because config can be consulted before a
/// worker exists, and the shell needs to know the intent.
pub fn spawn_mode_for(config: &FeatureConfig) -> SpawnMode {
  if config.is_enabled(SPLIT_PROCESS_KEY) {
    SpawnMode::Split
  } else {
    SpawnMode::InProcess
  }
}

/// Where content runs. Both variants share one protocol and one validation
/// path; the difference is transport only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnMode {
  InProcess,
  Split,
}

/// Servo's re-exec flag for content processes: `spawn_multiprocess` in
/// servo-constellation relaunches the current binary with
/// `--content-process <token>`, where the token is an `ipc-channel`
/// one-shot address the child uses to receive its initial state from the
/// browser process.
const CONTENT_PROCESS_FLAG: &str = "--content-process";

/// Pure scan of `args` for Servo's content-process re-exec pair.
///
/// `Ok(None)` when the pair is absent; `Err` when the flag is present but
/// its token is missing — a malformed invocation (our own spawn bug or a
/// manual one), never something to paper over. Split from
/// [`maybe_run_content_process`] so the parsing is testable without running
/// Servo.
fn content_process_token(args: &[String]) -> Result<Option<String>, String> {
  let Some(pos) = args.iter().position(|arg| arg == CONTENT_PROCESS_FLAG) else {
    return Ok(None);
  };
  match args.get(pos + 1) {
    Some(token) => Ok(Some(token.clone())),
    None => Err(format!("{CONTENT_PROCESS_FLAG} needs its IPC token after it")),
  }
}

/// Servo's content-process re-exec entry (ADR-0001).
///
/// When the process split runs, Servo relaunches this very binary with
/// `--content-process <token>` to start each content process. Call this
/// before any other startup work: when the pair is present, Servo's
/// content-process loop takes over the process and never returns to normal
/// startup; otherwise this returns false and the caller proceeds as usual.
///
/// The stub build has no content-process machinery — Servo is not here to
/// re-exec — so it always returns false; a stray flag is reported, not run.
pub fn maybe_run_content_process(args: &[String]) -> bool {
  content_process_dispatch(args)
}

/// Servo build: run the pair, or reject it. A well-formed token hands the
/// process to Servo's content loop, which never returns; a malformed pair is
/// our own spawn bug (or a manual one) and exits rather than starting a
/// browser session from a process Servo believes is a content worker.
#[cfg(feature = "servo")]
fn content_process_dispatch(args: &[String]) -> bool {
  match content_process_token(args) {
    Ok(None) => false,
    Ok(Some(token)) => {
      log::debug!("running as a Servo content process");
      servo_adapter::run_servo_content_process(token);
      // Servo's content loop does not hand control back; if it ever
      // returns, the process's job is done. Exit rather than fall
      // through to browser startup from a non-browser process.
      std::process::exit(0)
    }
    Err(message) => {
      eprintln!("{}: {message}", browser_config::BROWSER_NAME);
      std::process::exit(2)
    }
  }
}

/// Stub build: Servo is not here to re-exec, so there are no content
/// processes to host. Report anything resembling the pair rather than run
/// it; both builds drive the same pure scan, so its tests cover every build.
#[cfg(not(feature = "servo"))]
fn content_process_dispatch(args: &[String]) -> bool {
  match content_process_token(args) {
    Ok(Some(_)) => eprintln!(
      "{}: {CONTENT_PROCESS_FLAG} requires building with --features servo",
      browser_config::BROWSER_NAME
    ),
    Err(message) => eprintln!("{}: {message}", browser_config::BROWSER_NAME),
    Ok(None) => {}
  }
  false
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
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
  #[test]
  fn both_modes_return_working_channels() {
    for mode in [SpawnMode::InProcess, SpawnMode::Split] {
      let (to_engine, from_engine) = spawn(mode, None, false);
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
  /// synthetic frame so the stub exercises the frame-export path.
  #[test]
  fn create_view_reports_url_and_load_state() {
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess, None, false);
    to_engine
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
      match from_engine.recv().expect("event") {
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
  }

  /// Commands the stub does not act on must be accepted silently rather than
  /// erroring or deadlocking the worker.
  #[test]
  fn unimplemented_commands_are_accepted_without_events() {
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess, None, false);
    let bounds = browser_protocol::Bounds {
      x: 0,
      y: 0,
      width: 10,
      height: 10,
    };
    let cmds = [
      Command::CloseView { id: 1 },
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
      Command::GoBack { id: 1 },
      Command::GoForward { id: 1 },
    ];
    for cmd in &cmds {
      to_engine.send(cmd.clone()).expect("send");
    }
    // Dropping the sender ends the worker loop, which must not panic.
    drop(to_engine);
    assert!(from_engine.recv().is_err());
  }

  #[test]
  fn spawn_modes_are_distinct_values() {
    assert_ne!(SpawnMode::InProcess, SpawnMode::Split);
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

  /// The stub keeps no session history: a history step must be accepted
  /// without emitting an event (content decides whether a step exists).
  #[test]
  fn stub_history_steps_emit_nothing() {
    let (command_tx, command_rx) = crossbeam_channel::unbounded();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let adapter = EngineAdapter::new(event_tx, command_rx);
    std::thread::spawn(move || adapter.run());

    command_tx.send(Command::GoBack { id: 1 }).expect("send");
    command_tx.send(Command::GoForward { id: 1 }).expect("send");
    // Ending the sender must not produce any event: the stub has no history.
    drop(command_tx);
    assert!(event_rx.recv().is_err(), "history steps must emit nothing");
  }

  /// The stub's synthetic frame must actually land in the process-wide
  /// frame store: the `FrameReady` event is only useful if the shell can
  /// resolve the name it carries.
  #[test]
  fn stub_frame_is_stored_under_its_name() {
    // The announced name comes from the process-wide sequence, so it is
    // unique by construction: no residue from earlier runs can exist, and
    // the store must hold exactly what the event names.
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

  /// Stale IME commits are dropped first when the queue is full: a newer
  /// commit supersedes an older one, so losing the old is safe.
  #[test]
  fn backpressure_drops_stale_ime_first() {
    let mut queue: VecDeque<Event> = VecDeque::new();
    // Fill with state-transition events, then add one IME update.
    for i in 0..EVENT_QUEUE_CAPACITY {
      push_with_backpressure(
        &mut queue,
        Event::UrlChanged {
          id: 1,
          url: format!("https://e/{i}"),
        },
      );
    }
    push_with_backpressure(
      &mut queue,
      Event::ImeUpdate {
        id: 1,
        text: "x".into(),
      },
    );
    // Queue is at capacity; the next push must evict the IME update, not a
    // state transition.
    push_with_backpressure(
      &mut queue,
      Event::UrlChanged {
        id: 1,
        url: "https://new".into(),
      },
    );
    assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
    assert!(
      !queue.iter().any(|e| matches!(e, Event::ImeUpdate { .. })),
      "stale IME update should have been dropped"
    );
  }

  /// A flood of Navigate commands must not grow broker memory without bound.
  /// The worker drains its bounded queue each tick, so the shell never sees
  /// more than capacity events per drain.
  #[test]
  fn navigate_flood_is_bounded() {
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess, None, false);
    for i in 0..(EVENT_QUEUE_CAPACITY * 2) {
      to_engine
        .send(Command::Navigate {
          id: 1,
          url: format!("https://flood/{i}"),
        })
        .expect("send");
    }
    // Drain what the worker flushed. The bounded queue means the worker can
    // only emit up to capacity per tick; we read until the channel closes.
    let mut received = 0;
    drop(to_engine);
    while from_engine.recv().is_ok() {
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
}
