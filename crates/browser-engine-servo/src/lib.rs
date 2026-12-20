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
//! [`maybe_run_content_process`] before any shell startup or logging setup
//! (its doc explains the ordering constraint), so a content process never
//! reaches browser code paths (ADR-0001).

use browser_config::{FeatureConfig, keys};
use browser_protocol::{Command, Event};
use crossbeam_channel::{Receiver, Sender};
use std::collections::VecDeque;
use std::thread::JoinHandle;
use std::time::Duration;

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

/// Sends the engine worker's teardown sentinel when dropped — including on
/// panic-unwind — so the worker acks its loop ending on every exit path
/// (see [`spawn`] and [`join_worker_bounded`]). std-only: unwinding runs
/// `Drop`, which is what makes the ack survive a panicking engine.
struct TeardownAck(Sender<()>);

impl Drop for TeardownAck {
  fn drop(&mut self) {
    let _ = self.0.send(());
  }
}

/// Formats a stub frame name. The name is stable per view: the store holds
/// one entry per live view and each repaint replaces it in place, so no
/// sequence number is needed to keep names meaningful — see the
/// `browser-frames` crate docs for the store's naming contract.
fn stub_frame_name(id: u64) -> String {
  format!("stub-frame-{id}")
}

/// Store one synthetic solid-colour frame for view `id` and return the
/// `FrameReady` event naming it, or `None` if the store refused it: a frame
/// that is not in the store must never be announced. The pixels are a fixed
/// grey — enough to prove the store round-trip without implying any
/// rendering happened.
fn stub_frame_event(id: u64) -> Option<Event> {
  let name = stub_frame_name(id);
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
/// Eviction then takes the oldest event that is neither a terminal signal
/// (see [`is_terminal_signal`]) nor a user-decision prompt (see
/// [`is_prompt_signal`]): losing a load-completion or crash report, or a
/// prompt the shell has not seen yet, is worse than losing a duplicate title
/// update. Prompts (`PermissionRequested`, `AuthenticationRequested`) are
/// sacrificed only when nothing else evictable remains — and still ahead of
/// any terminal signal. If every buffered event is terminal, the oldest goes
/// anyway: the incoming event still has to fit. `FrameReady` is never
/// dropped silently: a frame that cannot be queued means the broker is not
/// draining, so it is logged loudly rather than evicted like the others.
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
  // that the broker is not draining; everything else evicts the oldest
  // event that is not a terminal signal.
  if matches!(ev, Event::FrameReady { .. }) {
    log::warn!("event queue full; FrameReady cannot be queued (broker not draining)");
    return false;
  }
  // Tiered eviction: the oldest event that is neither terminal nor a prompt;
  // if only prompts and terminal signals remain, the oldest prompt goes
  // before any terminal signal; if every buffered event is terminal, the
  // oldest goes anyway — the incoming event still has to fit.
  match queue
    .iter()
    .position(|e| !is_terminal_signal(e) && !is_prompt_signal(e))
  {
    Some(pos) => {
      queue.remove(pos);
      log::warn!("event queue full; evicted the oldest non-terminal, non-prompt event");
    }
    None => match queue.iter().position(|e| !is_terminal_signal(e)) {
      Some(pos) => {
        queue.remove(pos);
        log::warn!("event queue full; only prompts and terminal signals remain; evicting the oldest prompt");
      }
      None => {
        queue.pop_front();
        log::warn!("event queue full; every buffered event is terminal; evicting the oldest");
      }
    },
  }
  queue.push_back(ev);
  true
}

/// Whether an event is a terminal signal: a load that finished or failed,
/// or a view that crashed. These are what the backpressure policy protects
/// absolutely (see [`push_with_backpressure`]); everything else is
/// fresh-enough-wins to evict — except user-decision prompts, which hold
/// until only they and terminal signals remain ([`is_prompt_signal`]).
fn is_terminal_signal(ev: &Event) -> bool {
  matches!(
    ev,
    Event::LoadState {
      state: browser_protocol::LoadState::Complete | browser_protocol::LoadState::Failed,
      ..
    } | Event::Crashed { .. }
  )
}

/// Whether an event is a user-decision prompt: a permission request or an
/// HTTP authentication challenge. Losing one means the shell never asks and
/// the engine keeps the request held while the load waits, so eviction takes
/// these only as a last resort — behind every other non-terminal event and
/// ahead of terminal signals (see [`push_with_backpressure`]).
fn is_prompt_signal(ev: &Event) -> bool {
  matches!(
    ev,
    Event::PermissionRequested { .. } | Event::AuthenticationRequested { .. }
  )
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
    // names are stable per view, so concurrent workers that reuse an id
    // share one store entry — harmless, since every stub frame is identical
    // grey.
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
        Command::Reload { id } => {
          // A reload is a load, not a history step: emit the same
          // terminal-state transition `Navigate` promises a waiting driver,
          // minus the URL (the stub never learned one — the engine owns
          // "current", not the broker).
          let _ = push_with_backpressure(
            &mut queue,
            Event::LoadState {
              id,
              state: browser_protocol::LoadState::Started,
            },
          );
          let _ = push_with_backpressure(
            &mut queue,
            Event::LoadState {
              id,
              state: browser_protocol::LoadState::Complete,
            },
          );
        }
        Command::SetPageZoom { .. } => {
          // Accepted and ignored: the stub has no surface to scale, and no
          // event family reports zoom (the real adapter hands the factor to
          // Servo). Like the history steps, this is an honest no-op rather
          // than a fabricated confirmation.
        }
        Command::MediaAction { .. } => {
          // Accepted and ignored: no content plays here, so there is no
          // media session to act on (the real adapter forwards the action
          // to Servo).
        }
        Command::CloseView { id } => {
          // Evict the view's frame from the store. The real adapter does the
          // same in `remove_view`; the store's contract is one entry per live
          // view, so a closed tab must not leave its pixels behind. Closing an
          // id that was never created is a no-op.
          browser_frames::remove(&stub_frame_name(id));
        }
        Command::Resize { .. }
        | Command::InputEvent { .. }
        | Command::GrantPermission { .. }
        | Command::RevokePermission { .. }
        | Command::SupplyCredentials { .. }
        | Command::CancelAuthentication { .. }
        // History steps: the stub keeps no session history, so there is
        // nothing to step through and no event is emitted (content decides
        // whether a step exists — a real adapter pops its history here
        // and reports the new URL).
        | Command::GoBack { .. }
        | Command::GoForward { .. } => {
          // Accepted and ignored: the stub has nothing to act on here. The
          // real adapter (`servo` feature) implements view lifecycle,
          // history, windowed input, and the permission seam (it answers
          // held content requests — see `servo_adapter.rs`); the stub has
          // no content process, so a decision there has nothing to answer.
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
/// `sandbox.os_policy` toggle, the mirrored availability matrix, and the
/// platform's chain-health answer (all ANDed by
/// `browser_sandbox::content_confinement`, with the `ROWSER_CONTENT_SANDBOX=1`
/// override) — asking Servo to drive its kernel sandbox profiles for those
/// content processes. The engine crate cannot see the platform layer, so
/// the decision arrives pre-made; the adapter keeps the last invariant
/// local (only content processes can be confined). ADR-0001.
///
/// `webdriver_port`, when `Some`, asks the real adapter to start Servo's
/// WebDriver HTTP server on that port so external drivers can drive the
/// session (ADR-0006). The stub engine has no Servo to drive: it reports the
/// request instead of serving it.
///
/// Both variants hand back the same endpoint pair — and a worker handle of
/// the same type — so callers cannot tell the topology by inspection: that
/// is the property that lets the two modes share one codebase.
///
/// The third element is the worker thread's join handle; the fourth is its
/// teardown sentinel, a receiver that fires once the worker's loop body has
/// ended — normally or by panic-unwind. The worker ends its loop when the
/// command sender drops (the broker is gone) or the driver asks for
/// shutdown; how that handle is torn down is [`join_worker_bounded`]'s
/// contract: a bounded wait, and loud abandonment of a wedged worker.
pub fn spawn(
  mode: SpawnMode,
  webdriver_port: Option<u16>,
  confine: bool,
) -> (Sender<Command>, Receiver<Event>, JoinHandle<()>, Receiver<()>) {
  let (to_engine, from_shell) = crossbeam_channel::unbounded();
  let (to_shell, from_engine) = crossbeam_channel::unbounded();
  // Teardown sentinel: the worker acks here once its loop body has ended,
  // so shutdown can bound its wait instead of joining a wedged engine
  // forever (see `join_worker_bounded`).
  let (stopped_tx, stopped) = crossbeam_channel::unbounded();
  // Log the topology decision: it is a security-relevant state transition
  // (stub vs. real engine, thread vs. future process), not per-event chatter.
  log::info!("engine worker topology: {mode:?}");
  #[cfg(feature = "servo")]
  let worker = {
    // Real engine: Servo's API is single-threaded (Rc-bound), so the whole
    // engine runs on one dedicated worker thread; the waker pings its event
    // loop from whatever thread Servo calls it on. The broker never blocks
    // on it: commands and events cross only through these channels.
    // `mode` decides Servo's own topology: Split asks for content processes;
    // `confine` asks Servo to sandbox them (the caller has already gated it).
    std::thread::spawn(move || {
      // The ack guard fires on every exit path, panic-unwind included:
      // unwinding runs its drop, so even a panicking engine acks teardown
      // instead of leaving shutdown to time out and abandon it.
      let _ack = TeardownAck(stopped_tx);
      servo_adapter::run(to_shell, from_shell, webdriver_port, mode, confine)
    })
  };
  #[cfg(not(feature = "servo"))]
  let worker = {
    let _ = (mode, confine);
    // The stub engine has no Servo to drive, so it cannot host a WebDriver
    // server. The entry point rejects `--webdriver-port` before spawn in this
    // build, so a port here would be a caller bug — say so rather than drop
    // the request silently.
    if webdriver_port.is_some() {
      log::warn!("WebDriver server requested, but the stub engine cannot host it");
    }
    let adapter = EngineAdapter::new(to_shell, from_shell);
    std::thread::spawn(move || {
      // Same sentinel contract as the servo build (see above).
      let _ack = TeardownAck(stopped_tx);
      adapter.run()
    })
  };
  (to_engine, from_engine, worker, stopped)
}

/// Bound on how long a session's teardown may wait for the engine worker to
/// acknowledge that its loop has ended before giving up on it.
///
/// Generous for healthy teardown — Servo shuts its views and rendering
/// contexts down in well under a second — yet finite: a wedged engine must
/// never be able to hang a session forever, which is exactly what an
/// unbounded join did while Servo's constellation waited on a dead content
/// process (ADR-0001 revision history).
pub const TEARDOWN_DEADLINE: Duration = Duration::from_secs(10);

/// Wait (bounded by [`TEARDOWN_DEADLINE`]) for the engine worker to ack
/// that its loop has ended, then join it.
///
/// This is the shutdown contract every mode shares: signal the worker by
/// dropping its command sender, wait for the teardown sentinel — which
/// fires on every exit path, panic-unwind included — then join so the
/// worker's result, including a panic, surfaces while the process is still
/// coherent.
///
/// The wait is bounded on purpose. If the ack never arrives, the thread is
/// *abandoned* with a loud diagnostic instead of joined: a wedged engine
/// cannot be cleaned up by waiting (its teardown is itself stuck), and
/// hanging the session on it trades a recoverable mess for a dead process.
/// Exiting while the worker is stuck terminates loudly, which is strictly
/// better than an unbounded silent hang.
pub fn join_worker_bounded(worker: JoinHandle<()>, stopped: Receiver<()>) {
  match stopped.recv_timeout(TEARDOWN_DEADLINE) {
    // Acked — or the sender vanished without one (the ack guard makes that
    // a panic-path curiosity): join either way. The ack means the loop body
    // has ended, so the join cannot wait on a live loop; it returns as soon
    // as the thread finishes and surfaces any panic it carried.
    Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => match worker.join() {
      Ok(()) => log::debug!("engine worker ended"),
      Err(error) => log::error!("the engine worker thread did not end cleanly: {error:?}"),
    },
    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
      // Loud, and deliberately NOT joined: joining is exactly what would
      // hang here. The process exits via its normal return path; the stuck
      // thread dies with it.
      log::error!(
        "the engine worker did not finish teardown within {TEARDOWN_DEADLINE:?}; \
        abandoning the thread instead of hanging the session — a wedged engine \
        cannot be cleaned up by waiting (see ADR-0001)"
      );
    }
  }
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
/// before any other startup work — including installing a logging backend:
/// Servo's content loop installs its own global logger and fails if one is
/// already set, so a backend installed first would panic every content
/// process just after its IPC handshake and no page would ever render.
/// When the pair is present, Servo's content-process loop takes over the
/// process and never returns to normal startup; otherwise this returns
/// false and the caller proceeds as usual.
///
/// The stub build has no content-process machinery — Servo is not here to
/// re-exec — so it always returns false; a stray flag is rejected (exit 2),
/// never run.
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
/// processes to host. Anything resembling the pair is rejected, not run:
/// a process asked to act as a content worker must not fall through to a
/// browser session — the servo build exits on the same malformed pair,
/// and the re-exec parent waits for content-process semantics that would
/// never arrive. Both builds drive the same pure scan, so its tests cover
/// every build.
#[cfg(not(feature = "servo"))]
fn content_process_dispatch(args: &[String]) -> bool {
  match content_process_token(args) {
    Ok(Some(_)) => {
      eprintln!(
        "{}: {CONTENT_PROCESS_FLAG} requires building with --features servo",
        browser_config::BROWSER_NAME
      );
      std::process::exit(2)
    }
    Err(message) => {
      eprintln!("{}: {message}", browser_config::BROWSER_NAME);
      std::process::exit(2)
    }
    Ok(None) => {}
  }
  false
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
