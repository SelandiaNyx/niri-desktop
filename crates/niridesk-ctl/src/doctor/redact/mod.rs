//! Zero-PII text redaction and fail-closed post-redaction leak auditing for `niridesk-ctl doctor`.
//!
//! - **Submodules**:
//!   - `mod.rs`: Public facade (`RedactionContext`, `redact_text`, `audit_no_pii_leaks`).
//!   - `context.rs`: Trusted `getpwuid_r` host identity resolution (4 `// SAFETY:` proofs).
//!   - `text_secrets.rs`: Home paths, usernames, hostnames, PEM private-key blocks, SSH key blobs,
//!     HTTP headers, and labeled secrets (tab & quoted-line aware).
//!   - `token_prefixes.rs`: Cloud/VCS/AI/chat token prefix scanner shared by redaction & auditing.
//!   - `network_addrs.rs`: MAC, IPv4, and IPv6 scrubbers preserving PCI BDFs, USB VID:PIDs, clocks,
//!     and Rust `a::b::c` paths.
//!   - `tests.rs`: Focused unit tests for tab/quote/header secrets, extended prefixes, and IPv6.
//! - **Does NOT own**: System probing (`collect.rs`, `topology.rs`), archive writing (`archive.rs`),
//!   or CLI dispatch (`crate::cli`).
//! - **Safety & privacy boundaries**: Zero network/subprocess calls; zero GTK/`niridesk-sys`.

mod context;
mod network_addrs;
mod text_secrets;
mod token_prefixes;

#[cfg(test)]
mod tests;

pub use self::context::RedactionContext;
use self::network_addrs::{redact_ipv4_addresses, redact_ipv6_addresses, redact_mac_addresses};
use self::text_secrets::{
    RedactValueSpan, SENSITIVE_HEADER_LABELS, has_pem_private_key_marker, redact_home_paths,
    redact_labeled_values, redact_pem_private_keys, redact_ssh_keys, replace_word_exact,
};
use self::token_prefixes::{find_leaked_token_prefixes, redact_known_token_prefixes};

/// Apply all zero-PII redaction passes to `raw`, returning `(sanitized_text, redaction_count)`.
///
/// Preserves PCI BDFs (`0000:03:00.0`), USB VID:PIDs (`1532:00c5`), ISO timestamps (`12:34:56`),
/// Rust `::` module paths (`dead::beef::cafe`), and 3-part kernel/semver versions (`6.14.2`, `0.2.0`).
pub fn redact_text(raw: &str, ctx: &RedactionContext) -> (String, usize) {
    let mut total = 0_usize;
    let (s, c) = redact_pem_private_keys(raw);
    total += c;
    let (s, c) = redact_ssh_keys(&s);
    total += c;
    let (s, c) = redact_home_paths(&s, ctx.home_dir.as_deref());
    total += c;
    let (s, c) = match ctx.username.as_deref().filter(|u| u.len() >= 3) {
        Some(user) => replace_word_exact(&s, user, "<user>"),
        None => (s, 0),
    };
    total += c;
    let (s, c) = match ctx.hostname.as_deref().filter(|h| h.len() >= 3) {
        Some(host) => replace_word_exact(&s, host, "<host>"),
        None => (s, 0),
    };
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        SENSITIVE_HEADER_LABELS,
        "<redacted-secret>",
        RedactValueSpan::Line,
    );
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &[
            "bearer ",
            "api_key=",
            "api_key:",
            "api-key=",
            "api-key:",
            "apikey=",
            "apikey:",
            "password=",
            "password:",
            "passwd=",
            "passwd:",
            "db_password=",
            "db_password:",
            "secret=",
            "secret:",
            "client_secret=",
            "client_secret:",
            "token=",
            "token:",
            "access_token=",
            "access_token:",
            "refresh_token=",
            "refresh_token:",
            "id_token=",
            "id_token:",
            "auth_token=",
            "auth_token:",
            "psk=",
            "psk:",
            "wpa_psk=",
            "wpa_psk:",
        ],
        "<redacted-secret>",
        RedactValueSpan::Token,
    );
    total += c;
    let (s, c) = redact_known_token_prefixes(&s);
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &["ssid=", "essid=", "ssid:"],
        "<redacted-ssid>",
        RedactValueSpan::Field,
    );
    total += c;
    let (s, c) = redact_labeled_values(
        &s,
        &["serial=", "serial:", "s/n:", "machine-id=", "product_uuid="],
        "<redacted-id>",
        RedactValueSpan::Token,
    );
    total += c;
    let (s, c) = redact_mac_addresses(&s);
    total += c;
    let (s, c) = redact_ipv4_addresses(&s);
    total += c;
    let (s, c) = redact_ipv6_addresses(&s);
    total += c;
    (s, total)
}

/// Fail-closed post-redaction safety gate verifying no obvious raw PII or secrets survive.
pub fn audit_no_pii_leaks(text: &str, ctx: &RedactionContext) -> Result<(), Vec<String>> {
    let mut leaks = Vec::new();
    if let Some(home) = ctx.home_dir.as_deref().filter(|h| h.len() > 2)
        && text.contains(home)
    {
        leaks.push("raw $HOME path survived redaction".to_string());
    }
    if let Some(user) = ctx.username.as_deref().filter(|u| u.len() >= 4) {
        let (_, hits) = replace_word_exact(text, user, "<user>");
        if hits > 0 {
            leaks.push("raw username survived redaction".to_string());
        }
    }
    for marker in find_leaked_token_prefixes(text) {
        leaks.push(format!("secret token prefix '{marker}' survived redaction"));
    }
    let (_, bearer_hits) = redact_labeled_values(
        text,
        &["bearer "],
        "<redacted-secret>",
        RedactValueSpan::Token,
    );
    if bearer_hits > 0 {
        leaks.push("unredacted Bearer token survived redaction".to_string());
    }
    if has_pem_private_key_marker(text) {
        leaks.push("PEM private key marker survived redaction".to_string());
    }
    let (_, ssh_hits) = redact_ssh_keys(text);
    if ssh_hits > 0 {
        leaks.push("unredacted SSH key blob survived redaction".to_string());
    }
    let (_, header_hits) = redact_labeled_values(
        text,
        SENSITIVE_HEADER_LABELS,
        "<redacted-secret>",
        RedactValueSpan::Line,
    );
    if header_hits > 0 {
        leaks.push("unredacted sensitive HTTP header survived redaction".to_string());
    }
    if leaks.is_empty() {
        Ok(())
    } else {
        Err(leaks)
    }
}
