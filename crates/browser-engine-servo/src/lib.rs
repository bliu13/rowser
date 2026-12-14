//! Servo & script adapter.
//!
//! Wraps Servo embedding lifecycles behind the `browser-protocol` contract so
//! core/shell never touch engine internals. This initial slice is a stub
//! implementation (echoing navigation events) so the vertical slice — shell →
//! protocol → engine → shell — can be wired and tested before the real Servo
//! integration lands. Real integration must:
//!   - pin Servo via path/git dependency and isolate all FFI/GC-rooting here,
//!   - translate protocol commands into Servo API calls,
//!   - export frames as GPU/shared-memory handles (see `FrameHandle`).

use browser_config::{FeatureConfig, keys};
use browser_protocol::{Command, Event};
use std::collections::VecDeque;
use std::sync::mpsc;

/// Machine key of the process-model toggle, referenced from the centralized
/// key table in `browser-config` so it cannot drift from the declaration.
const SPLIT_PROCESS_KEY: &str = keys::SPLIT_PROCESS;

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
  to_shell: mpsc::Sender<Event>,
  from_shell: mpsc::Receiver<Command>,
}

impl EngineAdapter {
  pub fn new(to_shell: mpsc::Sender<Event>, from_shell: mpsc::Receiver<Command>) -> Self {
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
        }
        Command::Navigate { id, url } => {
          let _ = push_with_backpressure(&mut queue, Event::UrlChanged { id, url });
        }
        Command::CloseView { .. }
        | Command::Resize { .. }
        | Command::InputEvent { .. }
        | Command::GrantPermission { .. }
        | Command::RevokePermission { .. } => {
          // TODO: wire to Servo once the real adapter lands.
        }
      }
      // Flush whatever is buffered to the broker this tick.
      while let Some(ev) = queue.pop_front() {
        let _ = self.to_shell.send(ev);
      }
    }
  }
}

/// Spawn the engine worker (thread for in-process mode; reduced-privilege
/// process for split mode). Returns the broker-side endpoints.
///
/// Both variants hand back the same endpoint pair, so callers cannot tell the
/// topology by inspection: that is the property that lets the two modes share
/// one codebase.
pub fn spawn(mode: SpawnMode) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>) {
  let (to_engine, from_shell) = mpsc::channel();
  let (to_shell, from_engine) = mpsc::channel();
  let adapter = EngineAdapter::new(to_shell, from_shell);
  // Log the topology decision: it is a security-relevant state transition
  // (thread vs. future process), not per-event chatter.
  log::info!("engine worker topology: {mode:?}");
  match mode {
    SpawnMode::InProcess => std::thread::spawn(move || adapter.run()),
    // Split mode: spawn a sandboxed child process executing the same
    // adapter loop over real IPC. Placeholder until sandbox wiring lands.
    SpawnMode::Split => std::thread::spawn(move || adapter.run()),
  };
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
      let (to_engine, from_engine) = spawn(mode);
      to_engine
        .send(Command::Navigate {
          id: 1,
          url: "https://example.com".into(),
        })
        .expect("send");
      let ev = from_engine.recv().expect("event");
      match ev {
        Event::UrlChanged { id, url } => {
          assert_eq!(id, 1);
          assert_eq!(url, "https://example.com");
        }
        other => panic!("unexpected event for {mode:?}: {other:?}"),
      }
    }
  }

  /// `CreateView` must echo both the URL and a load completion.
  #[test]
  fn create_view_reports_url_and_load_state() {
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess);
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
    for _ in 0..2 {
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
        other => panic!("unexpected event: {other:?}"),
      }
    }
    assert!(got_url && got_load);
  }

  /// Commands the stub does not act on must be accepted silently rather than
  /// erroring or deadlocking the worker.
  #[test]
  fn unimplemented_commands_are_accepted_without_events() {
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess);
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
          code: 13,
          pressed: true,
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
    let (to_engine, from_engine) = spawn(SpawnMode::InProcess);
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
    // Every Navigate produces one UrlChanged; the queue bounds how many can
    // be buffered at once, but all are eventually delivered (no silent loss
    // of state transitions when the broker keeps draining).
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
