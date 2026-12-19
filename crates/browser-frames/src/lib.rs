//! Process-wide frame store: the seam rendered pixels cross between the
//! engine (which produces frames) and the shell (which displays them).
//!
//! The engine paints a view into its rendering context, reads the pixels
//! out (`read_to_image`), and `put`s them here under the view's stable
//! name; it then sends the shell an `Event::FrameReady` carrying only that
//! name. The shell `get`s the pixels back out. This keeps raw pixel data
//! out of the protocol channel (which carries names and sizes only) and
//! out of the broker's state (which tracks tabs, not pixels) — the store
//! is the single place frame bytes live, shared in-process between the
//! two sides of the seam.
//!
//! Why not shared memory / GPU handles? That is the eventual zero-copy
//! design (a `FrameHandle` over DMA-BUF / IOSurface / DXGI); the name-keyed
//! store is the honest in-process fallback that both the stub and the real
//! Servo adapter can use today, and it matches the existing
//! `FrameHandle::SharedMemory` shape without inventing a second mechanism.
//!
//! Threading: every operation is `Send + Sync` (the mutex serializes access)
//! because the engine writes from its worker thread while the shell reads
//! from the UI thread. Names are owned by the engine and stable per view:
//! a repaint replaces the view's entry in place (latest wins), so a late
//! consumer always resolves to the newest pixels, and `remove` runs when a
//! view closes — which is what bounds memory to roughly one frame per live
//! view.
//!
//! Frames cross the seam by share, not copy: pixel buffers are refcounted
//! ([`bytes::Bytes`]), so the engine's store entry, the shell's read cache
//! and the UI's image handle can hold the same bytes at once — each holder
//! is a refcount bump — and the buffer is freed only when the last of them
//! drops.

use bytes::Bytes;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// One rendered frame: RGBA pixels (4 bytes per pixel, row-major) plus the
/// dimensions they describe. `pixels.len()` is always `width * height * 4`.
/// The buffer is refcounted ([`bytes::Bytes`]): cloning a frame shares its
/// pixels instead of copying them, and the allocation outlives every holder
/// until the last one drops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
  pub width: u32,
  pub height: u32,
  pub pixels: Bytes,
}

impl Frame {
  /// The exact byte length this frame's pixels must have.
  pub fn expected_size(&self) -> usize {
    // The dimension widening is local arithmetic (not a wire value), so it
    // is safe; the protocol bounds what the engine may ever ask for.
    (self.width as usize) * (self.height as usize) * 4
  }
}

/// The process-wide store. One static behind a mutex: the engine and the
/// shell are two threads of one process, and a frame is only ever produced
/// or consumed in that process.
static FRAMES: OnceLock<Mutex<HashMap<String, Frame>>> = OnceLock::new();

fn store() -> &'static Mutex<HashMap<String, Frame>> {
  FRAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lock the store, recovering from a poisoned guard. A panic while the lock
/// is held cannot corrupt the map (its operations are total), so the
/// previous lock holder's state is still consistent; the operation is
/// retried on the recovered map instead of failing.
fn lock_store() -> MutexGuard<'static, HashMap<String, Frame>> {
  match store().lock() {
    Ok(guard) => guard,
    Err(poisoned) => {
      log::warn!("frame store was poisoned; recovering consistent state");
      poisoned.into_inner()
    }
  }
}

/// Store a frame under `name`, replacing any frame already stored under it.
///
/// Returns `false` if the pixels do not match `width * height * 4` — a
/// malformed frame is rejected rather than stored, so a bad read from the
/// engine cannot poison the store with a frame the shell cannot render.
pub fn put(name: &str, width: u32, height: u32, pixels: Vec<u8>) -> bool {
  // `Bytes::from` reuses the vector's allocation, so the caller's readback
  // buffer becomes the stored pixels without a copy.
  let frame = Frame {
    width,
    height,
    pixels: Bytes::from(pixels),
  };
  let expected = frame.expected_size();
  if frame.pixels.len() != expected {
    log::warn!(
      "rejected malformed frame {name:?}: {width}x{height} needs {expected} bytes, got {}",
      frame.pixels.len()
    );
    return false;
  }
  lock_store().insert(name.to_string(), frame);
  true
}

/// Fetch a stored frame by name. The clone is cheap: pixel buffers are
/// refcounted and shared, not copied — the caller holds the same bytes the
/// store does until it drops them. `None` when the name was never stored or
/// has since been removed.
pub fn get(name: &str) -> Option<Frame> {
  lock_store().get(name).cloned()
}

/// Remove a stored frame by name, freeing its pixels. Returns whether a
/// frame was actually removed. The engine calls this when a view closes;
/// in-place replacement on repaint is what otherwise keeps the store at
/// one frame per live view.
pub fn remove(name: &str) -> bool {
  lock_store().remove(name).is_some()
}

#[cfg(test)]
// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code (repo pattern; the workspace lint stays on for lib code).
#[allow(clippy::expect_used)]
mod tests {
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
  fn expected_size_matches_pixels() {
    let frame = Frame {
      width: 4,
      height: 2,
      pixels: Bytes::from(vec![0u8; 32]),
    };
    assert_eq!(frame.expected_size(), 32);
  }
}
