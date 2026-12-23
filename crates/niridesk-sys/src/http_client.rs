//! Shared pure-Rust `reqwest` + `rustls` HTTP client builder with strict scheme pinning
//! (`http`/`https` or `https`-only across both initial requests and redirects), replacing all
//! external `curl` subprocess spawns across `niridesk-sys`.
//!
//! - **What this file owns**:
//!   - [`validate_http_url_scheme`]: rejects non-HTTP(S) schemes before any network I/O.
//!   - [`build_http_client`]: builds a bounded-timeout, redirect-scheme-pinned `reqwest::Client`.
//! - **Explicitly does NOT own**: Domain-specific retry/SSRF policies (`ai.rs`), mirror ranking
//!   (`speedtest.rs`), or AUR deprecation classification (`deprecated_rpc.rs`).
//! - **Safety & security boundaries**: Mirrors `curl -q --disable --proto =... --proto-redir =...`:
//!   never reads `~/.curlrc`, rejects `file://`/`ftp://`/`gopher://`, and caps redirects at 5 hops.

use std::time::Duration;

use reqwest::redirect::{Attempt, Policy};
use reqwest::{Client, Url};

const MAX_HTTP_REDIRECTS: usize = 5;

/// Validate that `raw_url` parses cleanly and uses an allowed HTTP(S) scheme.
pub(crate) fn validate_http_url_scheme(raw_url: &str, https_only: bool) -> Result<Url, String> {
    let parsed = Url::parse(raw_url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    let allowed = if https_only {
        scheme == "https"
    } else {
        scheme == "http" || scheme == "https"
    };
    if !allowed {
        return Err(format!("disallowed URL scheme '{scheme}'"));
    }
    Ok(parsed)
}

/// Build a pure-Rust `reqwest` + `rustls` client with strict redirect scheme pinning.
pub(crate) fn build_http_client(
    https_only: bool,
    connect_timeout: Duration,
    request_timeout: Option<Duration>,
) -> Result<Client, reqwest::Error> {
    let redirect_policy = Policy::custom(move |attempt: Attempt| {
        if attempt.previous().len() >= MAX_HTTP_REDIRECTS {
            return attempt.error("too many HTTP redirects");
        }
        let scheme = attempt.url().scheme();
        let allowed = if https_only {
            scheme == "https"
        } else {
            scheme == "http" || scheme == "https"
        };
        if !allowed {
            return attempt.error("redirect to disallowed URL scheme");
        }
        attempt.follow()
    });

    let mut builder = Client::builder()
        .user_agent("NiriDesk/0.2")
        .connect_timeout(connect_timeout)
        .redirect(redirect_policy);
    if let Some(timeout) = request_timeout {
        builder = builder.timeout(timeout);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_http_and_https_url_scheme_pinning() {
        assert!(validate_http_url_scheme("https://aur.archlinux.org/rpc/v5/info", true).is_ok());
        assert!(validate_http_url_scheme("http://mirror.example.org/core", true).is_err());
        assert!(validate_http_url_scheme("http://mirror.example.org/core", false).is_ok());
        assert!(validate_http_url_scheme("file:///etc/passwd", false).is_err());
        assert!(validate_http_url_scheme("ftp://example.org/file", false).is_err());
        assert!(build_http_client(true, Duration::from_secs(3), Some(Duration::from_secs(5))).is_ok());
    }
}
