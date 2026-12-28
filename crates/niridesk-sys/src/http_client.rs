//! Shared pure-Rust `reqwest` + `rustls` HTTP client builder with strict scheme pinning
//! (`http`/`https` or `https`-only across both initial requests and redirects), SSRF metadata
//! guards, canonical 17-char Unicode Bidi sanitization helpers, and bounded timeouts.
//!
//! - **What this file owns**:
//!   - [`is_bidi_format_char`] & [`sanitize_single_line`]: canonical Bidi/control text sanitizers.
//!   - [`validate_strict_port`] & [`is_blocked_metadata_host`]: host/port SSRF guards.
//!   - [`validate_http_url_scheme`]: validates scheme, credentials, Bidi/control, and host safety.
//!   - [`build_http_client`]: builds a TLS 1.2+, bounded-timeout, redirect-pinned `reqwest::Client`.
//! - **Explicitly does NOT own**: Domain-specific retry/RFC1918 policies (`ai.rs`), mirror ranking
//!   (`speedtest.rs`), or AUR deprecation classification (`deprecated_rpc.rs`).
//! - **Safety & security boundaries**: Mirrors `curl -q --disable --proto =... --proto-redir =...`:
//!   never reads `~/.curlrc`, rejects `file://`/`ftp://`/`gopher://`, blocks HTTPS->HTTP downgrades,
//!   blocks cloud metadata / link-local / non-canonical IPv4 targets, refuses embedded credentials,
//!   and caps redirects at 5 hops. Loopback (`127.0.0.1`, `[::1]`) stays allowed for local tests and
//!   LAN Arch caches.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use reqwest::redirect::{Attempt, Policy};
use reqwest::tls::Version;
use reqwest::{Client, Url};

const MAX_HTTP_REDIRECTS: usize = 5;
const MAX_HTTP_URL_LEN: usize = 2048;
const ALIBABA_METADATA_IPV4: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 200);
const AWS_EC2_METADATA_IPV6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
const BLOCKED_METADATA_HOSTS: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "metadata.azure.internal",
    "metadata",
];

/// Canonical 17-character Unicode Bidi / invisible format code-point predicate.
pub(crate) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Strip canonical Bidi/format chars and control chars, collapse whitespace BEFORE dropping
/// remaining controls so adjacent tokens do not glue, trim edges, and cap to `max_chars`.
pub(crate) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    let mut prev_ws = true;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Strictly validate a decimal TCP port (`1..=65535`, rejecting signs like `+443`).
#[inline]
pub(crate) fn validate_strict_port(port_s: &str) -> bool {
    !port_s.is_empty()
        && port_s.bytes().all(|b| b.is_ascii_digit())
        && port_s.parse::<u16>().ok().is_some_and(|p| p > 0)
}

fn parse_inet_aton_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') {
        if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        return u32::from_str_radix(part, 8).ok();
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u32>().ok()
}

/// Detect non-canonical `inet_aton` IPv4 forms (`2852039166`, `0xa9fea9fe`, `0177.0.0.1`, `127.1`).
pub(crate) fn is_non_canonical_ipv4_literal(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if !(1..=4).contains(&parts.len()) {
        return false;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for part in &parts {
        let Some(v) = parse_inet_aton_part(part) else {
            return false;
        };
        vals.push(v);
    }
    match vals.as_slice() {
        [_] => true,
        [a, b] => *a <= 0xff && *b <= 0x00ff_ffff,
        [a, b, c] => *a <= 0xff && *b <= 0xff && *c <= 0xffff,
        [a, b, c, d] => *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff,
        _ => false,
    }
}

#[inline]
fn is_blocked_ipv4(v4: Ipv4Addr) -> bool {
    v4.octets()[0] == 0
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
        || v4 == ALIBABA_METADATA_IPV4
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    let normalized = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    };
    match normalized {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => {
            // Check canonical IPv6 loopback (`::1`) before the deprecated IPv4-compatible
            // `::/96` branch below; otherwise `::1` decodes as `0.0.0.1` and is falsely
            // rejected by `v4.octets()[0] == 0`, contradicting the loopback policy above.
            if v6.is_loopback() {
                return false;
            }
            let segs = v6.segments();
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            if v6 == Ipv6Addr::UNSPECIFIED
                || v6.is_multicast()
                || is_link_local
                || v6 == AWS_EC2_METADATA_IPV6
            {
                return true;
            }
            let is_v4_compat = segs[..6] == [0; 6];
            let is_nat64_well_known = segs[..6] == [0x0064, 0xff9b, 0, 0, 0, 0];
            if is_v4_compat || is_nat64_well_known {
                let embedded = Ipv4Addr::from(((segs[6] as u32) << 16) | (segs[7] as u32));
                return is_blocked_ipv4(embedded);
            }
            false
        }
    }
}

/// Return `true` for cloud metadata hosts, link-local/unspecified/multicast IPs,
/// IPv4-in-IPv6 wrappers targeting them, or non-canonical `inet_aton` IPv4 literals.
pub(crate) fn is_blocked_metadata_host(raw_host: &str) -> bool {
    let unbracketed = raw_host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if unbracketed.is_empty() || BLOCKED_METADATA_HOSTS.contains(&unbracketed.as_str()) {
        return true;
    }
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return is_blocked_ip(ip);
    }
    is_non_canonical_ipv4_literal(&unbracketed)
}

fn check_redirect_url(
    attempt_url: &Url,
    previous: &[Url],
    https_only: bool,
) -> Result<(), &'static str> {
    if previous.len() >= MAX_HTTP_REDIRECTS {
        return Err("too many HTTP redirects");
    }
    let scheme = attempt_url.scheme();
    let allowed = if https_only {
        scheme == "https"
    } else {
        scheme == "http" || scheme == "https"
    };
    if !allowed {
        return Err("redirect to disallowed URL scheme");
    }
    if !https_only && scheme == "http" && previous.iter().any(|u| u.scheme() == "https") {
        return Err("redirect HTTPS downgrade rejected");
    }
    if !attempt_url.username().is_empty() || attempt_url.password().is_some() {
        return Err("redirect with embedded credentials rejected");
    }
    let Some(host) = attempt_url.host_str().filter(|h| !h.is_empty()) else {
        return Err("redirect missing target host");
    };
    if is_blocked_metadata_host(host) {
        return Err("redirect target host blocked by SSRF policy");
    }
    Ok(())
}

/// Validate that `raw_url` parses cleanly, uses an allowed HTTP(S) scheme, and avoids
/// Bidi/control chars, backslashes, embedded credentials, non-canonical IPv4, and metadata hosts.
pub(crate) fn validate_http_url_scheme(raw_url: &str, https_only: bool) -> Result<Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_HTTP_URL_LEN
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_format_char(c))
        || trimmed.contains('\\')
    {
        return Err("invalid HTTP(S) URL".into());
    }
    let Some((scheme_raw, after_scheme)) = trimmed.split_once("://") else {
        return Err("URL missing scheme separator".into());
    };
    let raw_scheme_ok = if https_only {
        scheme_raw.eq_ignore_ascii_case("https")
    } else {
        scheme_raw.eq_ignore_ascii_case("https") || scheme_raw.eq_ignore_ascii_case("http")
    };
    if !raw_scheme_ok {
        return Err(format!("disallowed URL scheme '{}'", scheme_raw.to_ascii_lowercase()));
    }
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('%') {
        return Err("URL has empty host, credentials, or encoded authority".into());
    }
    let raw_host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((v6, tail)) = bracketed.split_once(']') else {
            return Err("unclosed IPv6 bracket in URL".into());
        };
        if !tail.is_empty() && !tail.strip_prefix(':').is_some_and(validate_strict_port) {
            return Err("invalid port in IPv6 URL".into());
        }
        v6
    } else if let Some((h, port_s)) = authority.rsplit_once(':') {
        if !validate_strict_port(port_s) {
            return Err("invalid port in URL".into());
        }
        h
    } else {
        authority
    };
    if is_blocked_metadata_host(raw_host) {
        return Err("URL host blocked by SSRF policy".into());
    }

    let parsed = Url::parse(trimmed).map_err(|e| format!("invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    let allowed = if https_only {
        scheme == "https"
    } else {
        scheme == "http" || scheme == "https"
    };
    if !allowed {
        return Err(format!("disallowed URL scheme '{scheme}'"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL must not embed credentials".into());
    }
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err("URL is missing host".into());
    };
    if is_blocked_metadata_host(host) {
        return Err("URL host blocked by SSRF policy".into());
    }
    Ok(parsed)
}

/// Build a pure-Rust `reqwest` + `rustls` client with TLS 1.2+ floor, bounded timeouts,
/// and strict redirect scheme/downgrade/SSRF/credential pinning.
pub(crate) fn build_http_client(
    https_only: bool,
    connect_timeout: Duration,
    request_timeout: Option<Duration>,
) -> Result<Client, reqwest::Error> {
    let redirect_policy = Policy::custom(move |attempt: Attempt| {
        match check_redirect_url(attempt.url(), attempt.previous(), https_only) {
            Ok(()) => attempt.follow(),
            Err(msg) => attempt.error(msg),
        }
    });

    build_client(https_only, connect_timeout, request_timeout, redirect_policy)
}

/// A disclosed destination (e.g. the AUR package lookup) cannot delegate a request
/// containing user-selected package names to another origin. Reject every redirect.
pub(crate) fn build_direct_https_client(timeout: Duration) -> Result<Client, reqwest::Error> {
    build_client(true, timeout, Some(timeout), Policy::none())
}

fn build_client(
    https_only: bool,
    connect_timeout: Duration,
    request_timeout: Option<Duration>,
    redirect_policy: Policy,
) -> Result<Client, reqwest::Error> {
    let mut builder = Client::builder()
        .user_agent("NiriDesk/0.2")
        .min_tls_version(Version::TLS_1_2)
        .https_only(https_only)
        .connect_timeout(connect_timeout)
        .redirect(redirect_policy);
    if let Some(timeout) = request_timeout {
        builder = builder.timeout(timeout).read_timeout(timeout);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_scheme_bidi_ssrf_and_redirect_pinning() {
        assert!(validate_http_url_scheme("https://aur.archlinux.org/rpc/v5/info", true).is_ok());
        assert!(validate_http_url_scheme("http://mirror.example.org/core", true).is_err());
        assert!(validate_http_url_scheme("http://mirror.example.org/core", false).is_ok());
        assert!(validate_http_url_scheme("http://127.0.0.1:8080/core.db", false).is_ok());
        assert!(validate_http_url_scheme("file:///etc/passwd", false).is_err());
        assert!(validate_http_url_scheme("ftp://example.org/file", false).is_err());
        assert!(validate_http_url_scheme("https://user:pass@example.org/", true).is_err());
        assert!(validate_http_url_scheme("https://example.org/\u{202E}rpc", true).is_err());
        assert!(validate_http_url_scheme("https://example.org\\evil", true).is_err());
        assert!(validate_http_url_scheme("https://169.254.169.254/latest", true).is_err());
        assert!(validate_http_url_scheme("https://2852039166/", true).is_err());
        assert!(validate_http_url_scheme("https://0xa9fea9fe/", true).is_err());
        assert!(validate_http_url_scheme("https://[::ffff:169.254.169.254]/", true).is_err());
        assert!(validate_http_url_scheme("https://metadata.google.internal./", true).is_err());
        assert!(validate_http_url_scheme("https://example.org:+443/", true).is_err());
        assert!(build_http_client(true, Duration::from_secs(3), Some(Duration::from_secs(5))).is_ok());

        let https_prev = vec![Url::parse("https://mirror.example.org/core.db").unwrap()];
        let http_next = Url::parse("http://mirror.example.org/core.db").unwrap();
        assert!(check_redirect_url(&http_next, &https_prev, false).is_err());
        let cred_next = Url::parse("https://u:p@mirror.example.org/core.db").unwrap();
        assert!(check_redirect_url(&cred_next, &https_prev, true).is_err());
        let meta_next = Url::parse("https://100.100.100.200/latest").unwrap();
        assert!(check_redirect_url(&meta_next, &https_prev, true).is_err());
        let ok_next = Url::parse("https://cdn.example.org/core.db").unwrap();
        assert!(check_redirect_url(&ok_next, &https_prev, true).is_ok());
        let too_many: Vec<Url> = (0..MAX_HTTP_REDIRECTS).map(|_| ok_next.clone()).collect();
        assert!(check_redirect_url(&ok_next, &too_many, true).is_err());

        let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        assert_eq!(sanitize_single_line(&format!("a\t{bidi_all}b\n\x1bc"), 16), "a b c");
    }

    #[test]
    fn allows_canonical_loopback_while_blocking_ssrf_and_unspecified_wrappers() {
        // Loopback (`127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`) is allowed by this client
        // policy (scheme pinning and HTTPS downgrade checks still apply).
        for ok_host in ["127.0.0.1", "[::1]", "::1", "[::ffff:127.0.0.1]"] {
            assert!(
                !is_blocked_metadata_host(ok_host),
                "expected loopback host {ok_host} to be allowed"
            );
        }
        assert!(validate_http_url_scheme("http://127.0.0.1:8080/core.db", false).is_ok());
        assert!(validate_http_url_scheme("http://[::1]:8080/core.db", false).is_ok());
        assert!(validate_http_url_scheme("https://[::1]:8443/core.db", true).is_ok());
        assert!(validate_http_url_scheme("http://[::1]:8080/core.db", true).is_err());
        assert!(validate_http_url_scheme("https://[::ffff:127.0.0.1]/core.db", true).is_ok());
        assert!(validate_http_url_scheme("http://[::ffff:127.0.0.1]:8080/core.db", false).is_ok());

        // Unspecified, non-loopback `0.0.0.0/8`, link-local, metadata, and IPv4-in-IPv6
        // wrappers targeting them must stay blocked.
        for blocked_host in [
            "0.0.0.0",
            "0.0.0.1",
            "::",
            "[::]",
            "[::0.0.0.2]",
            "[::ffff:0.0.0.1]",
            "[::ffff:169.254.169.254]",
            "[::169.254.169.254]",
            "[64:ff9b::169.254.169.254]",
            "[64:ff9b::0.0.0.1]",
            "[fe80::1]",
            "[fd00:ec2::254]",
        ] {
            assert!(
                is_blocked_metadata_host(blocked_host),
                "expected SSRF/unspecified host {blocked_host} to be blocked"
            );
        }
        assert!(validate_http_url_scheme("https://[::]/", true).is_err());
        assert!(validate_http_url_scheme("http://[::]:8080/", false).is_err());
        assert!(validate_http_url_scheme("https://[::0.0.0.2]/", true).is_err());
        assert!(validate_http_url_scheme("https://[::ffff:169.254.169.254]/", true).is_err());
        assert!(validate_http_url_scheme("https://[::169.254.169.254]/", true).is_err());
        assert!(validate_http_url_scheme("https://[64:ff9b::169.254.169.254]/", true).is_err());
        assert!(validate_http_url_scheme("https://[64:ff9b::0.0.0.1]/", true).is_err());

        // Redirect from HTTPS to loopback HTTP is still rejected as a downgrade.
        let https_prev = vec![Url::parse("https://mirror.example.org/core.db").unwrap()];
        let http_lo6 = Url::parse("http://[::1]:8080/core.db").unwrap();
        assert!(check_redirect_url(&http_lo6, &https_prev, false).is_err());
    }
}
