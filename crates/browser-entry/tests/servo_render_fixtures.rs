//! Fixture-driven render tests for the real engine: beyond the white-page
//! gate (`servo_url_smoke.rs`), these prove that Servo renders what it
//! loads — layout geometry, script execution, subresource rendering, inline
//! SVG paint — by
//! asserting known-colour regions of the screenshot against the static HTML
//! fixtures in `tests/fixtures/`, served from the loopback fixture server.
//!
//! Each fixture is its own test: the harness runs them concurrently, and
//! every case is isolated end to end — its own loopback server on an
//! ephemeral port (dropped with the test, panic included), its own engine
//! session with a per-session profile, proxy environment variables stripped,
//! and a watchdog bound behind the session's own deadline (see `support`).
//!
//! The tests are gated on the `servo` feature — the default build has no
//! engine to prove anything with — while this file and the helpers still
//! compile in every build. Run with:
//! `cargo test -p browser-entry --features servo --test servo_render_fixtures`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

/// A rectangle of the rendered frame that must be uniformly one colour.
/// Every region is inset from the fixture's edges so border blending or a
/// stray scrollbar cannot masquerade as a pass. Geometry mirrors the CSS in
/// `tests/fixtures/` — keep the two in sync when editing either.
#[cfg(feature = "servo")]
struct Region {
  what: &'static str,
  x: usize,
  y: usize,
  w: usize,
  h: usize,
  rgb: [u8; 3],
}

/// One fixture case end to end: serve the fixtures, load `path` headless,
/// judge the load, check every rendered region of the screenshot, and hand
/// the screenshot bytes back for callers with their own judgement (the SVG
/// gate counts colour presence rather than checking regions).
#[cfg(feature = "servo")]
fn run_fixture_case(path: &str, regions: &[Region]) -> Vec<u8> {
  let server = support::FixtureServer::spawn(support::fixtures());
  let url = server.url(path);
  let shot = std::env::temp_dir().join(format!(
    "rowser-fixture-{}-{}.ppm",
    std::process::id(),
    path.trim_start_matches('/').replace('.', "-")
  ));

  let output = support::run_headless_session(&url, &shot);
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success(),
    "the headless servo session for {path} failed:\n{stdout}\n{stderr}"
  );
  assert!(
    stdout.contains("load: Complete"),
    "the load of {path} did not complete:\n{stdout}\n{stderr}"
  );

  let ppm = std::fs::read(&shot).expect("read the screenshot");
  let _ = std::fs::remove_file(&shot);
  for region in regions {
    support::assert_uniform_region(region.what, &ppm, region.x, region.y, region.w, region.h, region.rgb);
  }
  ppm
}

/// How many pixels of the screenshot are exactly `rgb`. Edge anti-aliasing
/// only touches a shape's border, so interiors dominate the count.
#[cfg(feature = "servo")]
fn count_colour(ppm: &[u8], rgb: [u8; 3]) -> usize {
  let pixels = support::pixel_data(ppm).expect("the screenshot is a P6 file");
  let (triples, _) = pixels.as_chunks::<3>();
  triples.iter().filter(|pixel| **pixel == rgb).count()
}

/// Static layout: each box's interior is its stated colour at its offset —
/// rasterisation geometry, not merely "not flat".
#[cfg(feature = "servo")]
#[test]
fn layout_fixture_renders_its_boxes() {
  run_fixture_case(
    "/layout.html",
    &[
      Region {
        what: "red box interior",
        x: 8,
        y: 8,
        w: 104,
        h: 44,
        rgb: [255, 0, 0],
      },
      Region {
        what: "green box interior",
        x: 128,
        y: 8,
        w: 44,
        h: 44,
        rgb: [0, 255, 0],
      },
      Region {
        what: "blue box interior",
        x: 8,
        y: 68,
        w: 104,
        h: 24,
        rgb: [0, 0, 255],
      },
    ],
  );
}

/// Script execution: the inline script paints the panel during parse; the
/// painted colour is on screen only if the script ran.
#[cfg(feature = "servo")]
#[test]
fn script_fixture_runs_its_inline_script() {
  run_fixture_case(
    "/script.html",
    &[Region {
      what: "script-painted panel interior",
      x: 8,
      y: 8,
      w: 144,
      h: 64,
      rgb: [18, 52, 86],
    }],
  );
}

/// Subresources: the iframe forces a second HTTP request; the inner page's
/// colour inside the iframe area proves both the fetch and its rendering.
#[cfg(feature = "servo")]
#[test]
fn subresource_fixture_renders_its_inner_page() {
  run_fixture_case(
    "/subresource.html",
    &[Region {
      what: "iframe inner-page interior",
      x: 12,
      y: 12,
      w: 176,
      h: 76,
      rgb: [0, 128, 0],
    }],
  );
}

/// Inline SVG paint: a circle, a rect and a path declared in markup must
/// each reach the screen as a meaningful area of their stated colour — the
/// gate for engine-render regressions. Presence, not position: where the
/// shape lands is the layout fixture's business. The fixture omits xmlns on
/// purpose (an explicit one is not painted by the pinned engine — a
/// documented upstream gap), so this guards rowser-side and engine-render
/// regressions without pinning that gap.
#[cfg(feature = "servo")]
#[test]
fn svg_fixture_renders_its_shapes() {
  let ppm = run_fixture_case("/svg.html", &[]);
  // Circle ~7.8k px, rect ~7.2k, triangle ~1.5k of exact-fill interior;
  // the floors leave room for edge anti-aliasing and a shifted layout.
  assert!(
    count_colour(&ppm, [255, 0, 0]) > 3_000,
    "the svg circle did not paint: {} red pixels",
    count_colour(&ppm, [255, 0, 0])
  );
  assert!(
    count_colour(&ppm, [0, 0, 255]) > 3_000,
    "the svg rect did not paint: {} blue pixels",
    count_colour(&ppm, [0, 0, 255])
  );
  assert!(
    count_colour(&ppm, [0, 128, 0]) > 500,
    "the svg path did not paint: {} green pixels",
    count_colour(&ppm, [0, 128, 0])
  );
}
