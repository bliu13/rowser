//! Termination-signal handling for session processes.
//!
//! SIGINT and SIGTERM must not end the browser mid-session: Servo content
//! children (re-exec'd from this binary) and the session's temp state would
//! be orphaned. [`spawn`] installs a watcher that records the first signal so
//! every mode can wind down through its own bounded teardown; a second one
//! forces an immediate exit, because the session has already been asked once
//! and is not finishing.
//!
//! The watcher is a plain thread blocked in `sigwait` behind `signal-hook`'s
//! safe iterator — the workspace forbids `unsafe`, so raw libc sigaction
//! plumbing is not an option. On platforms without a watcher, signals keep
//! whatever disposition the platform gives them and [`spawn`] hands back a
//! flag that never fires; callers need no `cfg` of their own.

use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, Ordering};

/// Spawn the signal watcher for this session process and return the shared
/// flag it writes: `0` while no termination signal has arrived, otherwise the
/// recorded signal number.
///
/// Call once per session process, before any mode dispatch. Content
/// processes (Servo's re-exec'd children) never reach this — they keep the
/// default disposition, so a terminal Ctrl-C reaps them at once while the
/// parent winds down on its own terms.
///
/// Failure to start the watcher degrades honestly: no handler was installed,
/// signals keep their default disposition, and the flag stays zero forever.
#[cfg(unix)]
pub fn spawn() -> Arc<AtomicU8> {
  let flag = Arc::new(AtomicU8::new(0));
  let signalled = Arc::new(AtomicBool::new(false));
  let thread_flag = Arc::clone(&flag);
  let thread_signalled = Arc::clone(&signalled);
  match std::thread::Builder::new()
    .name("signal-watcher".to_string())
    .spawn(move || watch(thread_signalled, thread_flag))
  {
    // The watcher is fire-and-forget: when the session's main function
    // returns, the process exits with it.
    Ok(_) => flag,
    Err(err) => {
      log::warn!("could not start the signal watcher ({err}); SIGINT/SIGTERM keep their default disposition");
      flag
    }
  }
}

/// Non-unix fallback: nothing here can observe termination requests, so the
/// flag stays zero forever and callers behave as if no signal ever arrived.
#[cfg(not(unix))]
pub fn spawn() -> Arc<AtomicU8> {
  Arc::new(AtomicU8::new(0))
}

/// The watcher loop: record each signal as it arrives (see [`record_signal`]).
#[cfg(unix)]
fn watch(signalled: Arc<AtomicBool>, flag: Arc<AtomicU8>) {
  use signal_hook::consts::{SIGINT, SIGTERM};
  use signal_hook::iterator::Signals;

  let mut signals = match Signals::new([SIGINT, SIGTERM]) {
    Ok(signals) => signals,
    Err(err) => {
      log::warn!("could not install signal handlers ({err}); SIGINT/SIGTERM keep their default disposition");
      return;
    }
  };
  for signal in signals.forever() {
    if record_signal(&signalled, &flag, signal).is_some() {
      // A second signal while the session is already winding down: leave
      // now through the door the convention names (128 + signum) instead
      // of waiting on a teardown that is not finishing fast enough.
      std::process::exit(i32::from(exit_code(signal as u8)));
    }
  }
}

/// The watcher's recording step, split out so the semantics are testable
/// without installing signal handlers:
///
/// - first signal: recorded in `flag` for a graceful wind-down, returns
///   `None`;
/// - any later signal: returns `Some(signum)` — the caller forces an
///   immediate exit.
///
/// `signalled` latches independently of `flag`, so a signal arriving after
/// the flag was consumed ([`take`]) still forces: what matters is that the
/// session was asked twice, not whether the first ask was read.
#[cfg(unix)]
fn record_signal(signalled: &AtomicBool, flag: &AtomicU8, signal: i32) -> Option<i32> {
  if signalled.swap(true, Ordering::AcqRel) {
    Some(signal)
  } else {
    flag.store(signal as u8, Ordering::Release);
    None
  }
}

/// Consume the recorded signal, returning it (`0` when none was recorded).
/// Session loops take the flag on their own tick and wind down on it; the
/// exit status is decided after teardown and reporting, so a signal that
/// lands late still reaches the code that decides it.
pub fn take(flag: &AtomicU8) -> u8 {
  flag.swap(0, Ordering::AcqRel)
}

/// The exit status a process terminated by a signal conventionally reports:
/// `128 + signum`. Only SIGINT (2) and SIGTERM (15) are recorded, so the sum
/// always fits; saturating addition keeps the helper total regardless.
pub fn exit_code(signal: u8) -> u8 {
  128u8.saturating_add(signal)
}

#[cfg(all(test, unix))]
#[path = "tests/signals.rs"]
mod tests;
