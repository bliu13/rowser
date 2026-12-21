use super::*;

/// The zoom rule's boundaries, pinned: the range ends are inclusive, and a
/// non-finite factor is refused rather than clamped (the renderer's own
/// clamp would let NaN through).
#[test]
fn page_zoom_range_is_inclusive_and_rejects_non_finite() {
  // Ordinary and boundary factors pass.
  assert!(is_valid_page_zoom(1.0));
  assert!(is_valid_page_zoom(2.5));
  assert!(is_valid_page_zoom(MIN_PAGE_ZOOM));
  assert!(is_valid_page_zoom(MAX_PAGE_ZOOM));
  // Just outside either end fails.
  assert!(!is_valid_page_zoom(0.0));
  assert!(!is_valid_page_zoom(-1.0));
  assert!(!is_valid_page_zoom(f32::from_bits(MIN_PAGE_ZOOM.to_bits() - 1)));
  assert!(!is_valid_page_zoom(MAX_PAGE_ZOOM * 1.001));
  // Non-finite factors fail even where the bits sit inside the range.
  assert!(!is_valid_page_zoom(f32::NAN));
  assert!(!is_valid_page_zoom(f32::INFINITY));
  assert!(!is_valid_page_zoom(f32::NEG_INFINITY));
}

/// The credential cap is inclusive in bytes and length-only: exactly the
/// cap passes (as does empty — a length-only check cannot distinguish
/// content), one byte beyond fails on either side. Pinned so flipping `<=`
/// to `<` (or back) fails here.
#[test]
fn credential_cap_is_inclusive_and_length_only() {
  // Ordinary short strings pass.
  // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
  assert!(is_valid_credentials("alice", "hunter2"));
  // Empty passes: the length check is all there is.
  // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
  assert!(is_valid_credentials("", ""));
  // Exactly the cap passes on either side.
  let at_cap = "x".repeat(MAX_CREDENTIAL_LEN);
  // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
  assert!(is_valid_credentials(&at_cap, "hunter2"));
  assert!(is_valid_credentials("alice", &at_cap));
  assert!(is_valid_credentials(&at_cap, &at_cap));
  // One byte beyond fails.
  let over = "x".repeat(MAX_CREDENTIAL_LEN + 1);
  // codeql[rust/hard-coded-cryptographic-value]: test fixture credential, not a real secret.
  assert!(!is_valid_credentials(&over, "hunter2"));
  assert!(!is_valid_credentials("alice", &over));
}

/// The prompt-answer cap mirrors the credential cap's posture: inclusive in
/// bytes, empty passes (clearing a prompt's field is a legitimate answer),
/// one byte beyond fails. Pinned so flipping `<=` to `<` (or back) fails
/// here.
#[test]
fn prompt_text_cap_is_inclusive_and_length_only() {
  // Ordinary short answers pass.
  assert!(is_valid_prompt_text("hello"));
  // Empty passes: an empty submission is a legitimate answer, not a missing one.
  assert!(is_valid_prompt_text(""));
  // Exactly the cap passes.
  let at_cap = "x".repeat(MAX_PROMPT_TEXT_LEN);
  assert!(is_valid_prompt_text(&at_cap));
  // One byte beyond fails.
  let over = "x".repeat(MAX_PROMPT_TEXT_LEN + 1);
  assert!(!is_valid_prompt_text(&over));
}

/// Whether a decision may express an answer for a dialog's kind — the full
/// branch table, pinned so every kind's expressible decisions stay exact:
/// an alert has no Cancel, a confirm takes either bool (text never matters),
/// and a prompt's accept must carry text while its cancel needs none. Lives
/// with the function it pins rather than in the engine's test tree: the rule
/// is checked at every hop, so its branches are pinned once, always compiled.
#[test]
fn dialog_decision_validity_branches() {
  // Alert: only "Ok" is expressible.
  assert!(is_valid_dialog_decision(DialogKind::Alert, true, None));
  assert!(is_valid_dialog_decision(DialogKind::Alert, true, Some("ignored")));
  assert!(!is_valid_dialog_decision(DialogKind::Alert, false, None));
  assert!(!is_valid_dialog_decision(DialogKind::Alert, false, Some("ignored")));

  // Confirm: either bool; text never matters.
  assert!(is_valid_dialog_decision(DialogKind::Confirm, true, None));
  assert!(is_valid_dialog_decision(DialogKind::Confirm, false, None));
  assert!(is_valid_dialog_decision(DialogKind::Confirm, true, Some("ignored")));
  assert!(is_valid_dialog_decision(DialogKind::Confirm, false, Some("ignored")));

  // Prompt: accept must carry text; cancel needs none.
  assert!(is_valid_dialog_decision(DialogKind::Prompt, true, Some("answer")));
  // An empty submission is a legitimate answer, not a missing one.
  assert!(is_valid_dialog_decision(DialogKind::Prompt, true, Some("")));
  // Accept without text: refused fail-closed, never fabricated.
  assert!(!is_valid_dialog_decision(DialogKind::Prompt, true, None));
  // Cancel is fine with or without text riding along.
  assert!(is_valid_dialog_decision(DialogKind::Prompt, false, None));
  assert!(is_valid_dialog_decision(DialogKind::Prompt, false, Some("stale")));
}

/// Only the dimension magnitude is checked: coordinates and zero sizes are
/// the caller's concern. Pinned here so a future tightening is a deliberate
/// change.
#[test]
fn is_valid_checks_dimension_magnitude_only() {
  // Ordinary sizes pass.
  assert!(
    Bounds {
      x: 0,
      y: 0,
      width: 1920,
      height: 1080
    }
    .is_valid()
  );
  // Coordinates are not the validator's concern.
  assert!(
    Bounds {
      x: -1,
      y: 0,
      width: 10,
      height: 10
    }
    .is_valid()
  );
  // Zero dimensions pass the magnitude check; rejecting them is the
  // caller's job (the engine adapter falls back to the default size).
  assert!(
    Bounds {
      x: 0,
      y: 0,
      width: 0,
      height: 0
    }
    .is_valid()
  );
}

/// The ceiling is inclusive on both axes: exactly `MAX_DIMENSION` is
/// accepted, one pixel beyond is rejected. Both ends of the comparison are
/// pinned so flipping `<=` to `<` (or back) fails here.
#[test]
fn dimension_ceiling_is_inclusive() {
  assert!(
    Bounds {
      x: 0,
      y: 0,
      width: MAX_DIMENSION,
      height: MAX_DIMENSION
    }
    .is_valid()
  );
  assert!(
    Bounds {
      x: 0,
      y: 0,
      width: MAX_DIMENSION,
      height: 1
    }
    .is_valid()
  );
  assert!(
    Bounds {
      x: 0,
      y: 0,
      width: 1,
      height: MAX_DIMENSION
    }
    .is_valid()
  );
  assert!(
    !Bounds {
      x: 0,
      y: 0,
      width: MAX_DIMENSION + 1,
      height: 1
    }
    .is_valid()
  );
  assert!(
    !Bounds {
      x: 0,
      y: 0,
      width: 1,
      height: MAX_DIMENSION + 1
    }
    .is_valid()
  );
  // Absurd sizes are rejected outright.
  assert!(
    !Bounds {
      x: 0,
      y: 0,
      width: u32::MAX,
      height: 10
    }
    .is_valid()
  );
}
