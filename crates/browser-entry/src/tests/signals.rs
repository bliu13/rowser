use super::*;

/// A stand-in signal number: [`record_signal`] is pure arithmetic over the
/// number it is given, so any value exercises the semantics. 15 is SIGTERM's
/// number on the platforms this workspace targets, kept for readability.
const SIGNAL: i32 = 15;

/// The first signal is recorded for a graceful wind-down, not forced out:
/// recording yields `None`, `take` hands the number over once, and the flag
/// is clean afterwards.
#[test]
fn first_signal_is_recorded_for_graceful_teardown() {
  let signalled = AtomicBool::new(false);
  let flag = AtomicU8::new(0);

  assert_eq!(record_signal(&signalled, &flag, SIGNAL), None);

  assert_eq!(take(&flag), SIGNAL as u8);
  // Nothing left to hand over: a second take finds an empty flag.
  assert_eq!(take(&flag), 0);
}

/// A second signal forces an immediate exit: the session was already asked
/// once and is not finishing, so the watcher must not wait on it again.
#[test]
fn second_signal_forces_exit() {
  let signalled = AtomicBool::new(false);
  let flag = AtomicU8::new(0);

  assert_eq!(record_signal(&signalled, &flag, SIGNAL), None);
  assert_eq!(record_signal(&signalled, &flag, SIGNAL), Some(SIGNAL));
}

/// The force latch survives consumption: a signal that arrives after the
/// session consumed the first one still forces. What matters is that the
/// session was asked twice — not whether the first ask was read in time.
#[test]
fn signal_after_consumption_still_forces() {
  let signalled = AtomicBool::new(false);
  let flag = AtomicU8::new(0);

  assert_eq!(record_signal(&signalled, &flag, SIGNAL), None);
  assert_eq!(take(&flag), SIGNAL as u8);
  assert_eq!(record_signal(&signalled, &flag, SIGNAL), Some(SIGNAL));
}

/// The exit-status convention: 128 + signum for the two signals this module
/// records (SIGINT 2, SIGTERM 15).
#[test]
fn exit_code_follows_the_signal_convention() {
  assert_eq!(exit_code(2), 130);
  assert_eq!(exit_code(15), 143);
  // Total regardless of input: the sum saturates instead of overflowing.
  assert_eq!(exit_code(u8::MAX), u8::MAX);
}
