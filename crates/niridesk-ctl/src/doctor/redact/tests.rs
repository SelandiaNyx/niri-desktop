//! Focused unit tests for `doctor::redact` edge cases (tabs, quoted headers, escaped quotes,
//! extended secret prefixes, and Rust `::` paths).

use super::{RedactionContext, audit_no_pii_leaks, redact_text};

#[test]
fn redact_handles_tab_separated_secrets_quoted_line_headers_and_escaped_quotes() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    let sample = "\
Authorization:\tBearer SuperSecretTabToken99
Cookie: \"a=1\"; session=TopSecretCookieTail
api_key=\"abc\\\"DEF999\" tail_ok
X-API-Key:\tMySecretApiHeader42
password=\"unclosed_next_line
safe_after_newline=1
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 5, "expected >= 5 redactions, got {count}");
    for leaked in [
        "SuperSecretTabToken99",
        "TopSecretCookieTail",
        "abc\\\"DEF999",
        "MySecretApiHeader42",
        "unclosed_next_line",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(redacted.contains("tail_ok"), "over-consumed past escaped quote:\n{redacted}");
    assert!(redacted.contains("safe_after_newline=1"), "over-consumed past newline:\n{redacted}");
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn redact_ipv6_ignores_rust_double_colon_paths_and_scrubs_extended_secret_prefixes() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let sample = "\
path=dead::beef::cafe
v6=fe80::1
tokens: ghu_1234567890ab ghs_abcdefghijkl ghr_001122334455 glpat-xyz987654321 AKIAIOSFODNN7EXAMPLE
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 6, "expected >= 6 redactions, got {count}");
    assert!(redacted.contains("dead::beef::cafe"), "corrupted Rust path:\n{redacted}");
    assert!(redacted.contains("v6=<redacted-ipv6>"), "missed IPv6:\n{redacted}");
    for leaked in [
        "ghu_1234567890ab",
        "ghs_abcdefghijkl",
        "ghr_001122334455",
        "glpat-xyz987654321",
        "AKIAIOSFODNN7EXAMPLE",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}
