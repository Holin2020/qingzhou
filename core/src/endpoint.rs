//! Endpoint derivation shared by chat, config test and model listing.
//!
//! Users paste very different shapes into "Base URL":
//!   https://host                     -> OpenAI-style root
//!   https://host/v1                  -> already versioned
//!   https://host/zen/go              -> vendor prefix (OpenCode Zen)
//!   https://host/v1/chat/completions -> a full endpoint
//! Each helper returns the candidates to try, best guess first.

const CHAT_SUFFIX: &str = "/chat/completions";
const MODELS_SUFFIX: &str = "/models";

fn strip_trailing_slashes(s: &str) -> &str {
    s.trim().trim_end_matches('/')
}

/// True when the base already names a chat endpoint; such a base is used as-is.
pub fn is_full_chat_endpoint(base: &str) -> bool {
    let b = strip_trailing_slashes(base);
    b.to_lowercase().ends_with(CHAT_SUFFIX)
}

/// True when the last path segment looks like an API version (v1, v2, ...).
fn ends_with_version_segment(base: &str) -> bool {
    let b = strip_trailing_slashes(base);
    let last = b.rsplit('/').next().unwrap_or("");
    let bytes = last.as_bytes();
    bytes.len() >= 2
        && (bytes[0] == b'v' || bytes[0] == b'V')
        && bytes[1..].iter().all(|c| c.is_ascii_digit())
}

fn push_unique(out: &mut Vec<String>, v: String) {
    if !out.contains(&v) {
        out.push(v);
    }
}

/// Chat completion candidates for a user-supplied base URL, best guess first.
///
/// - full ".../chat/completions" -> exactly that
/// - ends with a version segment -> only "{base}/chat/completions" (never /v1/v1)
/// - anything else -> "{base}/v1/chat/completions" then "{base}/chat/completions"
pub fn chat_endpoints(base: &str) -> Vec<String> {
    let b = strip_trailing_slashes(base);
    if b.is_empty() {
        return Vec::new();
    }
    if is_full_chat_endpoint(b) {
        return vec![b.to_string()];
    }
    let mut out = Vec::new();
    if ends_with_version_segment(b) {
        // Already versioned: appending another /v1 would only produce /v1/v1.
        push_unique(&mut out, format!("{}{}", b, CHAT_SUFFIX));
    } else {
        push_unique(&mut out, format!("{}/v1{}", b, CHAT_SUFFIX));
        push_unique(&mut out, format!("{}{}", b, CHAT_SUFFIX));
    }
    out
}

/// Model listing candidates, best guess first. Mirrors chat_endpoints.
pub fn model_endpoints(base: &str) -> Vec<String> {
    let b = strip_trailing_slashes(base);
    if b.is_empty() {
        return Vec::new();
    }
    if is_full_chat_endpoint(b) {
        // "https://host/v1/chat/completions" -> "https://host/v1/models"
        let root = &b[..b.len() - CHAT_SUFFIX.len()];
        return vec![format!("{}{}", root, MODELS_SUFFIX)];
    }
    let mut out = Vec::new();
    if ends_with_version_segment(b) {
        push_unique(&mut out, format!("{}{}", b, MODELS_SUFFIX));
    } else {
        push_unique(&mut out, format!("{}/v1{}", b, MODELS_SUFFIX));
        push_unique(&mut out, format!("{}{}", b, MODELS_SUFFIX));
    }
    out
}

/// A status that means "this path is wrong, try the next candidate".
/// Auth and business errors (400/401/403/429/5xx) are never retried.
pub fn is_path_miss(status: u16) -> bool {
    status == 404 || status == 405
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_prefix_prefers_v1() {
        let c = chat_endpoints("https://opencode.ai/zen/go");
        assert_eq!(c[0], "https://opencode.ai/zen/go/v1/chat/completions");
        assert_eq!(c[1], "https://opencode.ai/zen/go/chat/completions");
    }

    #[test]
    fn bare_host_prefers_v1() {
        let c = chat_endpoints("http://127.0.0.1:8901");
        assert_eq!(c[0], "http://127.0.0.1:8901/v1/chat/completions");
        assert_eq!(c[1], "http://127.0.0.1:8901/chat/completions");
    }

    #[test]
    fn versioned_base_tries_plain_first() {
        let c = chat_endpoints("http://127.0.0.1:8901/v1/");
        assert_eq!(c[0], "http://127.0.0.1:8901/v1/chat/completions");
        assert!(c.len() >= 1);
        assert!(c.iter().all(|u| !u.contains("/v1/v1/")));
    }

    #[test]
    fn full_endpoint_is_used_as_is() {
        let c = chat_endpoints("http://127.0.0.1:8901/v1/chat/completions");
        assert_eq!(c, vec!["http://127.0.0.1:8901/v1/chat/completions".to_string()]);
        // and never doubled
        assert!(!c[0].contains("chat/completions/v1"));
        assert!(!c[0].contains("chat/completions/chat/completions"));
    }

    #[test]
    fn trailing_slashes_are_ignored() {
        assert_eq!(chat_endpoints("https://h/v1///")[0], "https://h/v1/chat/completions");
        assert_eq!(chat_endpoints("  https://h/v1  ")[0], "https://h/v1/chat/completions");
    }

    #[test]
    fn empty_base_yields_nothing() {
        assert!(chat_endpoints("   ").is_empty());
        assert!(model_endpoints("").is_empty());
    }

    #[test]
    fn no_duplicates() {
        for base in ["https://h", "https://h/v1", "https://h/zen/go", "https://h/v1/chat/completions"] {
            let c = chat_endpoints(base);
            let mut u = c.clone();
            u.sort();
            u.dedup();
            assert_eq!(u.len(), c.len(), "duplicates for {}", base);
        }
    }

    #[test]
    fn models_mirror_chat_shapes() {
        assert_eq!(model_endpoints("https://opencode.ai/zen/go")[0], "https://opencode.ai/zen/go/v1/models");
        assert_eq!(model_endpoints("https://h/v1")[0], "https://h/v1/models");
        assert_eq!(
            model_endpoints("https://h/v1/chat/completions"),
            vec!["https://h/v1/models".to_string()]
        );
    }

    #[test]
    fn only_path_misses_retry() {
        assert!(is_path_miss(404));
        assert!(is_path_miss(405));
        for s in [400, 401, 403, 409, 422, 429, 500, 502, 503] {
            assert!(!is_path_miss(s), "{} must not be retried", s);
        }
    }

    #[test]
    fn version_segment_detection() {
        assert!(ends_with_version_segment("https://h/v1"));
        assert!(ends_with_version_segment("https://h/v2"));
        assert!(ends_with_version_segment("https://h/V10"));
        assert!(!ends_with_version_segment("https://h/zen/go"));
        assert!(!ends_with_version_segment("https://h"));
        assert!(!ends_with_version_segment("https://h/verbose"));
    }
}
