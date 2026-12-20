use super::*;

/// Empty or whitespace-only input is not navigable: there is no address
/// to infer a scheme for.
#[test]
fn blank_input_resolves_to_nothing() {
  assert_eq!(resolve(""), None);
  assert_eq!(resolve("   "), None);
  assert_eq!(resolve("\t\n "), None);
}

/// A bare host resolves to https, with the http sibling armed as the
/// one-shot fallback.
#[test]
fn bare_host_infers_https_with_an_http_fallback() {
  let resolved = resolve("google.com").expect("a bare host resolves");
  assert_eq!(resolved.url, "https://google.com/");
  assert_eq!(resolved.http_fallback.as_deref(), Some("http://google.com/"));
}

/// Path, query, and fragment survive the inference untouched.
#[test]
fn path_query_and_fragment_survive_inference() {
  let resolved = resolve("example.com/search?q=rowser#top").expect("a bare host resolves");
  assert_eq!(resolved.url, "https://example.com/search?q=rowser#top");
  assert_eq!(
    resolved.http_fallback.as_deref(),
    Some("http://example.com/search?q=rowser#top")
  );
}

/// Surrounding whitespace is ignored, and the inferred URL is normalized
/// like any other parsed URL (the host lowercases).
#[test]
fn whitespace_is_trimmed_and_the_host_normalizes() {
  let resolved = resolve("  GoogLe.COM  ").expect("a bare host resolves");
  assert_eq!(resolved.url, "https://google.com/");
  assert_eq!(resolved.http_fallback.as_deref(), Some("http://google.com/"));
}

/// Input that already parses as a URL passes through exactly as typed:
/// no normalization, no fallback. An explicit scheme is the user's
/// decision; inference does not rewrite it.
#[test]
fn explicit_urls_pass_through_unchanged() {
  for raw in [
    "https://example.com",
    "http://example.com/Path",
    "HTTPS://Example.COM",
    "file:///etc/passwd",
    "ftp://files.example.com/pub",
  ] {
    let resolved = resolve(raw).expect("URL input resolves");
    assert_eq!(resolved.url, raw, "{raw} must pass through as typed");
    assert_eq!(resolved.http_fallback, None, "{raw} must not arm a fallback");
  }
}

/// A host:port-looking input parses as a URL on its own — the prefix
/// before the colon qualifies as a scheme — so it passes through instead
/// of being inferred. This pins the documented boundary of the
/// heuristic; downstream validation is what rejects it as non-navigable.
#[test]
fn host_port_input_passes_through_as_an_opaque_url() {
  let resolved = resolve("localhost:8080/x").expect("it parses as a URL");
  assert_eq!(resolved.url, "localhost:8080/x");
  assert_eq!(resolved.http_fallback, None);
}

/// Prose is neither a URL nor a bare host.
#[test]
fn prose_is_not_navigable() {
  assert_eq!(resolve("hello world"), None);
}
