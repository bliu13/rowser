use super::*;

// The store is process-wide, so tests use unique names to avoid
// interfering with each other (and with a real engine sharing the
// process).

fn put_valid(name: &str, w: u32, h: u32) -> bool {
  put(name, w, h, vec![0xAA; (w as usize) * (h as usize) * 4])
}

#[test]
fn put_then_get_roundtrips() {
  assert!(put_valid("roundtrip", 2, 3));
  let frame = get("roundtrip").expect("stored frame");
  assert_eq!(frame.width, 2);
  assert_eq!(frame.height, 3);
  assert_eq!(frame.pixels.len(), 24);
  assert!(frame.pixels.iter().all(|&b| b == 0xAA));
}

#[test]
fn get_of_missing_name_is_none() {
  assert!(get("never-stored-name").is_none());
}

#[test]
fn put_rejects_mismatched_pixel_length() {
  // 2x3 needs 24 bytes; give it 23.
  assert!(!put("bad", 2, 3, vec![0u8; 23]));
  assert!(get("bad").is_none(), "a rejected frame must not be stored");
}

#[test]
fn put_replaces_an_existing_frame() {
  assert!(put_valid("replace", 1, 1));
  let first = get("replace").expect("stored frame");
  assert!(put("replace", 1, 1, vec![0xBB; 4]));
  let second = get("replace").expect("stored frame");
  assert_ne!(first.pixels, second.pixels);
}

#[test]
fn remove_frees_the_frame() {
  assert!(put_valid("removable", 1, 1));
  assert!(remove("removable"));
  assert!(get("removable").is_none());
  // Removing a name that is gone is a no-op, not a panic.
  assert!(!remove("removable"));
}

#[test]
fn stored_names_reflects_the_store() {
  // Unique names: the store is process-wide and tests run in parallel.
  put_valid("diag-names-a", 1, 1);
  put_valid("diag-names-b", 1, 1);
  let names = stored_names();
  assert!(names.contains(&"diag-names-a".to_string()));
  assert!(names.contains(&"diag-names-b".to_string()));
  // Sorted globally, so the two entries appear in order relative to each
  // other regardless of what else runs alongside.
  let pos_a = names.iter().position(|n| n == "diag-names-a").expect("a");
  let pos_b = names.iter().position(|n| n == "diag-names-b").expect("b");
  assert!(pos_a < pos_b);
  assert!(remove("diag-names-b"));
  assert!(!stored_names().contains(&"diag-names-b".to_string()));
  // Leave the shared store clean for any test running alongside.
  assert!(remove("diag-names-a"));
}

/// A panic while the lock is held must not take the store down with it:
/// `lock_store` recovers the consistent state and the operation is retried,
/// so one thread panicking cannot brick the seam for the other.
#[test]
fn the_store_recovers_from_a_poisoned_lock() {
  // Poison the mutex the way a panicking holder would: insert an entry, then
  // panic inside the critical section. The probe thread's panic message on
  // stderr is expected; `join` reports it as Err without unwinding here.
  let holder = std::thread::spawn(|| {
    let mut guard = store().lock().expect("unpoisoned");
    guard.insert(
      "poison-probe".to_string(),
      Frame {
        width: 1,
        height: 1,
        pixels: Bytes::from(vec![0u8; 4]),
      },
    );
    panic!("deliberate panic while holding the store lock");
  });
  assert!(holder.join().is_err(), "the probe thread must panic");

  // Recovery: the pre-panic entry survived (map operations are total, so
  // poison cannot corrupt it), and writes land on the recovered map.
  assert!(get("poison-probe").is_some());
  assert!(put_valid("poison-recovery", 1, 1));
  assert!(get("poison-recovery").is_some());

  // Leave the shared store clean for tests running alongside.
  assert!(remove("poison-probe"));
  assert!(remove("poison-recovery"));
}

#[test]
fn expected_size_matches_pixels() {
  let frame = Frame {
    width: 4,
    height: 2,
    pixels: Bytes::from(vec![0u8; 32]),
  };
  assert_eq!(frame.expected_size(), 32);
}
