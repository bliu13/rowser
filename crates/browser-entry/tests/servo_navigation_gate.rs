//! End-to-end gate for script-initiated navigations at the process seam,
//! in both directions: a loopback page whose inline script attempts a
//! top-level navigation to a scheme the engine refuses must stay on its
//! original URL and complete its load — and a page whose script navigates
//! within policy (plain http, same engine) must actually land on its
//! target. A gate that only ever denies would pass the first test while
//! breaking every real page; the two together pin the gate to the policy
//! rather than to either extreme.
//!
//! Why this needs a test of its own: Servo routes script-requested
//! navigations through `WebViewDelegate::request_navigation`, and the trait
//! default's answer — a dropped `NavigationRequest` — is *allow*. Before
//! rowser implemented the callback, any page could navigate itself past the
//! URL policy the shells enforce (http/https only). The embedder-initiated
//! loads (`Command::CreateView`/`Navigate`) bypass that seam by design, so
//! the other servo smokes cannot see this path at all.
//!
//! The discrimination is fourfold: the session must exit successfully, the
//! load must complete, the announced final URL must still be the loopback
//! page's — and the captured log must carry the adapter's refusal line.
//! That last assertion matters because a URL-only check can pass vacuously:
//! if Servo ever filtered the navigation before reaching the embedder, the
//! page would stay put without the gate ever firing. The refusal line proves
//! the seam was exercised and denied.
//!
//! Gated on the `servo` feature like its siblings — the default build has no
//! engine to prove anything with — while this file and the shared helpers in
//! `support/` still compile in every build, so the fast stub loop keeps them
//! type-checked. Run with:
//! `cargo test -p browser-entry --features servo --test servo_navigation_gate`

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

mod support;

#[cfg(feature = "servo")]
#[test]
fn script_navigation_to_a_refused_scheme_is_denied() {
  // The server ends — and its worker thread is joined — when this scope
  // exits, panic included; nothing outlives the test.
  let server = support::FixtureServer::spawn(vec![(
    "/",
    support::FixtureBody::Html(include_str!("fixtures/navigation_refused.html").to_string()),
  )]);
  let url = server.url("/");
  let shot = std::env::temp_dir().join(format!("rowser-nav-gate-{}.ppm", std::process::id()));

  // Same bounds and hermeticity as the sibling smokes: the session's own
  // deadline plus the harness watchdog behind it, proxy variables stripped,
  // RUST_LOG=info so the refusal line is in the captured output.
  let output = support::run_headless_session(&url, &shot);
  let _ = std::fs::remove_file(&shot);

  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(output.status.success(), "the gated session failed:\n{stdout}\n{stderr}");
  assert!(
    stdout.contains("load: Complete"),
    "the refused navigation derailed the load:\n{stdout}\n{stderr}"
  );
  assert!(
    stdout.contains(&format!("final url: {url}")),
    "the page left its URL after a refused navigation:\n{stdout}\n{stderr}"
  );
  assert!(
    stderr.contains("refusing script navigation"),
    "the engine never reached the navigation gate — the pass would be vacuous:\n{stdout}\n{stderr}"
  );
}

/// The other half of the gate: a policy-compliant script navigation must go
/// through. The source page navigates itself to `/next.html` once parsing is
/// done (deferred for the same engine-quirk reason as the refusal fixture —
/// see its comment); the session observes the outcome from its
/// post-completion paint grace, and the final URL must be the target's.
#[cfg(feature = "servo")]
#[test]
fn script_navigation_within_policy_is_allowed() {
  let server = support::FixtureServer::spawn(vec![
    (
      "/",
      support::FixtureBody::Html(include_str!("fixtures/navigation_allowed.html").to_string()),
    ),
    (
      "/next.html",
      support::FixtureBody::Html(include_str!("fixtures/navigation_target.html").to_string()),
    ),
  ]);
  let source = server.url("/");
  let target = server.url("/next.html");
  let shot = std::env::temp_dir().join(format!("rowser-nav-gate-allow-{}.ppm", std::process::id()));

  let output = support::run_headless_session(&source, &shot);
  let _ = std::fs::remove_file(&shot);

  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(output.status.success(), "the gated session failed:\n{stdout}\n{stderr}");
  assert!(
    stdout.contains("load: Complete"),
    "the allowed navigation derailed the load:\n{stdout}\n{stderr}"
  );
  assert!(
    stdout.contains(&format!("final url: {target}")),
    "a policy-compliant script navigation did not land on its target:\n{stdout}\n{stderr}"
  );
}
