//! Address-bar input resolution.
//!
//! What a user types into the address bar is not necessarily a URL:
//! browsers accept a bare host like `example.com` and load it over
//! https first. [`resolve`] is that inference as a pure function — no
//! config, no logging, no policy — so every surface resolves input the
//! same way from one place:
//!
//! - Input that already parses as a URL passes through unchanged: the
//!   URL loads exactly as typed, with no normalization and no fallback.
//! - Otherwise the input is treated as a host with an optional path,
//!   query, and fragment, and resolved to `https://<input>`. An
//!   `http://` sibling of the same input comes back alongside it as a
//!   one-shot fallback: the shell consumes it when the https load
//!   fails, gated at fire time by `network.https_only`.
//! - Input that parses as neither is not navigable as typed; what the
//!   user is told (and where a future search integration plugs in) is
//!   the caller's decision.
//!
//! The heuristic boundary is deliberately thin: no TLD or dot-presence
//! guessing, no search. One consequence of pure URL parsing is worth
//! stating: an input like `localhost:8080` parses as a URL on its own
//! (the text before the colon qualifies as a scheme: ASCII letters,
//! digits, and `+`, `-`, `.` are all valid there), so it passes through
//! unchanged instead of being inferred, and downstream validation
//! rejects it as non-navigable like any other unrecognized input.

use url::Url;

/// What typed address-bar input resolves to: the URL to load, plus the
/// one-shot http fallback armed for it (see [`resolve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAddress {
  /// The URL to navigate to.
  pub url: String,
  /// The `http://` variant to retry once if loading [`Self::url`] fails.
  /// `None` when the input was already a URL: an explicit scheme is a
  /// decision the user made, and inference never second-guesses it with
  /// a silent downgrade.
  pub http_fallback: Option<String>,
}

/// Resolve typed address-bar input into the URL to load.
///
/// Returns `None` for input that is empty or parses as neither a URL nor
/// a bare host. Surrounding whitespace is ignored; the trimmed text is
/// what loads.
pub fn resolve(raw: &str) -> Option<ResolvedAddress> {
  let text = raw.trim();
  if text.is_empty() {
    return None;
  }
  // Already a URL: pass it through exactly as typed, so an explicit
  // scheme is never rewritten or normalized here.
  if Url::parse(text).is_ok() {
    return Some(ResolvedAddress {
      url: text.to_string(),
      http_fallback: None,
    });
  }
  // Bare host (plus optional path, query, and fragment): https first.
  let https = Url::parse(&format!("https://{text}")).ok()?;
  Some(ResolvedAddress {
    url: https.to_string(),
    // Re-derived from the same typed input rather than demoting the
    // parsed https URL, so both variants see exactly what was typed.
    http_fallback: Url::parse(&format!("http://{text}")).ok().map(|http| http.to_string()),
  })
}

#[cfg(test)]
#[allow(clippy::expect_used)]
#[path = "tests/address.rs"]
mod tests;
