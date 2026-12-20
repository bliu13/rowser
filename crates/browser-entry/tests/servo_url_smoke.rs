//! End-to-end smoke test for the real engine at the process seam: the
//! shipped binary loads a page served by a loopback HTTP server through the
//! default topology and must finish with a completed load, an announced
//! favicon, and a rendered, non-uniform frame.
//!
//! This is the regression test for the blank-page fault class. The default
//! topology runs web content in Servo child processes (re-exec of this
//! binary); if those children cannot start or survive their IPC handshake —
//! a logging backend installed before the `--content-process` dispatch is
//! the classic cause — the load never settles and a window would just show
//! white, silently. Here that failure mode fails the test instead.
//!
//! Hermetic by construction: the page comes from a loopback listener, so no
//! external network is involved, and proxy environment variables are
//! stripped from the session's environment (see `support`). The session
//! bounds itself with its own deadline, and the harness watchdog behind it
//! turns even a broken deadline into a failure instead of a hang. Known-
//! colour render checks over HTML fixtures live in `servo_render_fixtures.rs`.
//!
//! The test is gated on the `servo` feature — the default build has no
//! engine to prove anything with — while this file and the shared helpers in
//! `support/` still compile in every build, so the fast stub loop keeps them
//! type-checked. Run with:
//! `cargo test -p browser-entry --features servo --test servo_url_smoke`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

/// The page `/` is answered with: minimal, valid HTML carrying a text node,
/// so any rendered frame cannot be one flat colour — and an icon link, so
/// the session also has a favicon to announce.
#[cfg(feature = "servo")]
const PAGE: &str = concat!(
  "<!DOCTYPE html>",
  "<html><head><title>rowser servo smoke</title>",
  "<link rel=\"icon\" href=\"/favicon.png\"></head>",
  "<body><p>hello rowser</p></body></html>"
);

/// The smoke server's routing table: the page at `/` and its icon. Anything
/// else gets the server's 404.
#[cfg(feature = "servo")]
fn pages() -> Vec<(&'static str, support::FixtureBody)> {
  vec![
    ("/", support::FixtureBody::Html(PAGE.to_string())),
    ("/favicon.png", support::FixtureBody::Image(favicon_png())),
  ]
}

/// CRC-32 (the IEEE polynomial, reflected — what zlib and PNG use), computed
/// bit-by-bit so the test needs no checksum dependency.
#[cfg(feature = "servo")]
fn crc32(bytes: &[u8]) -> u32 {
  let mut crc = 0xFFFF_FFFFu32;
  for &byte in bytes {
    crc ^= u32::from(byte);
    for _ in 0..8 {
      let mask = (crc & 1).wrapping_neg();
      crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
    }
  }
  !crc
}

/// Adler-32 over the raw (uncompressed) scanline data, for the zlib trailer.
#[cfg(feature = "servo")]
fn adler32(bytes: &[u8]) -> u32 {
  let mut a = 1u32;
  let mut b = 0u32;
  for &byte in bytes {
    a = (a + u32::from(byte)) % 65521;
    b = (b + a) % 65521;
  }
  (b << 16) | a
}

/// One PNG chunk: length, type, data, CRC over type+data — big-endian, the
/// only encoding PNG defines.
#[cfg(feature = "servo")]
fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
  let mut out = Vec::with_capacity(12 + data.len());
  out.extend_from_slice(&(data.len() as u32).to_be_bytes());
  out.extend_from_slice(kind);
  out.extend_from_slice(data);
  let mut crc_input = Vec::with_capacity(4 + data.len());
  crc_input.extend_from_slice(kind);
  crc_input.extend_from_slice(data);
  out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
  out
}

/// A valid 16×16 RGBA PNG, built byte by byte at runtime so the test needs
/// no image dependency: signature, IHDR (16×16, 8-bit, colour type 6), one
/// IDAT (a zlib stream holding a single *stored* deflate block — no
/// compression logic needed, decoders accept it), IEND. The pixels are a
/// deterministic checkerboard; every byte is reproducible, so the fixture
/// never depends on anything outside this file.
#[cfg(feature = "servo")]
fn favicon_png() -> Vec<u8> {
  const SIZE: u32 = 16;
  let mut ihdr = Vec::with_capacity(13);
  ihdr.extend_from_slice(&SIZE.to_be_bytes());
  ihdr.extend_from_slice(&SIZE.to_be_bytes());
  ihdr.push(8); // bit depth
  ihdr.push(6); // colour type: RGBA
  ihdr.push(0); // compression: deflate
  ihdr.push(0); // filter method
  ihdr.push(0); // no interlace

  // Raw scanlines: per row, filter byte 0 (none) followed by 16 RGBA pixels.
  let mut raw = Vec::with_capacity((SIZE as usize) * (1 + SIZE as usize * 4));
  for y in 0..SIZE {
    raw.push(0u8);
    for x in 0..SIZE {
      let level = if (x / 4 + y / 4) % 2 == 0 { 255 } else { 0 };
      raw.extend_from_slice(&[level, level, level, 255]);
    }
  }

  // zlib: header (deflate, 32K window, level 0) + one stored block. The
  // stored-block header byte carries BFINAL=1 and BTYPE=00 in its low three
  // bits; the rest pads to the byte boundary. LEN/NLEN are little-endian.
  let mut idat = vec![0x78, 0x01];
  idat.push(0x01);
  let len = u16::try_from(raw.len()).expect("the fixture is far below 64 KiB");
  idat.extend_from_slice(&len.to_le_bytes());
  idat.extend_from_slice(&(!len).to_le_bytes());
  idat.extend_from_slice(&raw);
  idat.extend_from_slice(&adler32(&raw).to_be_bytes());

  let mut png = Vec::new();
  png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
  png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
  png.extend_from_slice(&png_chunk(b"IDAT", &idat));
  png.extend_from_slice(&png_chunk(b"IEND", &[]));
  png
}

#[cfg(feature = "servo")]
#[test]
fn servo_url_loads_a_loopback_page_and_renders_it() {
  // The server ends — and its worker thread is joined — when this scope
  // exits, panic included; nothing outlives the test.
  let server = support::FixtureServer::spawn(pages());
  let url = server.url("/");
  let shot = std::env::temp_dir().join(format!("rowser-servo-smoke-{}.ppm", std::process::id()));

  // The session's own deadline bounds the run, and RUST_LOG=info keeps the
  // engine's state transitions in the captured output so a failure is
  // diagnosable from it alone (see `support`).
  let output = support::run_headless_session(&url, &shot);

  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success(),
    "the headless servo session failed:\n{stdout}\n{stderr}"
  );
  assert!(
    stdout.contains("load: Complete"),
    "the load did not complete:\n{stdout}\n{stderr}"
  );
  // The icon link rides the same event seam as frames: the session must
  // announce it, at the PNG's declared size. Timing is safe because the run
  // asks for a screenshot, which keeps the session's 2 s paint grace alive
  // after `Complete`; the loopback fetch resolves well inside that window.
  assert!(
    stdout.contains("favicon: 16x16"),
    "the favicon was not announced:\n{stdout}\n{stderr}"
  );

  // The screenshot is the white-page discriminator: the frame must carry
  // rendered content, not one flat colour. Text over a background cannot
  // be uniform, so a blank viewport fails here even when the load itself
  // reports success.
  let ppm = std::fs::read(&shot).expect("read the screenshot");
  let _ = std::fs::remove_file(&shot);
  let pixels = support::pixel_data(&ppm).expect("the screenshot is a P6 file");
  let first_pixel = pixels.get(..3).expect("a rendered frame has at least one pixel");
  assert!(
    pixels.windows(3).any(|pixel| pixel != first_pixel),
    "the frame is one flat colour — the page never rendered:\n{stdout}\n{stderr}"
  );
}
