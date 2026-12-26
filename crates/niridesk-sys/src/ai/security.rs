//! AI Endpoint Validation, SSRF Guard & DNS/Redirect Pinning (`ai::security`).
//!
//! - **What this file owns**: SSRF-hardened URL parsing (cross-checked via `reqwest::Url`),
//!   IPv4/IPv6/IPv4-mapped/IPv4-compatible/NAT64 blocking, non-canonical `inet_aton` IPv4
//!   blocking, and a DNS/redirect-pinned `reqwest::Client` builder (`build_ai_http_client`).
//! - **Explicitly does NOT touch**: Performs no filesystem reads and keeps RFC1918/ULA allowed
//!   over `https://` for self-hosted LAN inference servers (cleartext `http://` is loopback-only).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};

use super::BLOCKED_METADATA_HOSTS;
use super::config::AiError;
use super::sanitize::is_bidi_format_char;

const MAX_AI_REDIRECTS: usize = 3;
const ALIBABA_METADATA_IPV4: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 200);
const AWS_EC2_METADATA_IPV6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);

/// Validate `base_url` against SSRF / parser-differential / credential-in-URL hazards and return
/// `(trimmed_url, is_loopback)`. Allows `http://` ONLY for loopback addresses (`127.0.0.1`,
/// `localhost`, `[::1]`); remote hosts require `https://`.
pub fn validate_and_classify_endpoint(raw_url: &str) -> Result<(String, bool), AiError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_format_char(c))
    {
        return Err(AiError::InvalidConfig("invalid HTTP(S) endpoint URL".into()));
    }
    // Reject backslashes before parsing to prevent WHATWG `\` -> `/` authority differentials
    // (e.g. `https://169.254.169.254\foo`).
    if trimmed.contains('\\') {
        return Err(AiError::InvalidConfig("invalid HTTP(S) endpoint URL".into()));
    }

    let (scheme, after_scheme) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err(AiError::InvalidConfig(
            "endpoint URL must start with https:// or http://".into(),
        ));
    };

    if after_scheme.contains('?') || after_scheme.contains('#') {
        return Err(AiError::InvalidConfig(
            "endpoint URL must not contain query parameters or fragments".into(),
        ));
    }

    let authority = after_scheme.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(AiError::InvalidConfig(
            "endpoint URL must not embed credentials".into(),
        ));
    }
    // Reject `%` anywhere in the authority (blocks IPv6 zone IDs and percent-encoded host/IP tricks).
    if authority.contains('%') {
        return Err(AiError::InvalidConfig(
            "percent-encoding or IPv6 zone IDs in URL host are blocked by SSRF policy".into(),
        ));
    }

    let raw_host_lower = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((ipv6_host, port_part)) = bracketed.split_once(']') else {
            return Err(AiError::InvalidConfig(
                "unclosed IPv6 bracket in URL".into(),
            ));
        };
        if !port_part.is_empty() {
            let Some(p) = port_part.strip_prefix(':') else {
                return Err(AiError::InvalidConfig(
                    "invalid trailing characters after IPv6 host in URL".into(),
                ));
            };
            if p.parse::<u16>().ok().filter(|&n| n > 0).is_none() {
                return Err(AiError::InvalidConfig("invalid port in URL".into()));
            }
        }
        ipv6_host.to_ascii_lowercase()
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if port_str.parse::<u16>().ok().filter(|&n| n > 0).is_none() {
            return Err(AiError::InvalidConfig("invalid port in URL".into()));
        }
        h.to_ascii_lowercase()
    } else {
        authority.to_ascii_lowercase()
    };

    // Check raw host BEFORE `reqwest::Url::parse` because WHATWG normalizes `0177.0.0.1` / `127.1`
    // / `2852039166` / `0xa9fea9fe` into canonical dotted-quad IPv4 literals.
    let raw_clean_host = raw_host_lower.trim_end_matches('.');
    if raw_clean_host.is_empty() || BLOCKED_METADATA_HOSTS.contains(&raw_clean_host) {
        return Err(AiError::InvalidConfig(
            "endpoint host is blocked by SSRF policy".into(),
        ));
    }
    if raw_clean_host.parse::<IpAddr>().is_err() && is_non_canonical_ipv4_literal(raw_clean_host) {
        return Err(AiError::InvalidConfig(
            "non-canonical IPv4 literal blocked by SSRF policy".into(),
        ));
    }

    // Cross-validate against the exact parser `reqwest` will use for the wire request.
    let parsed = Url::parse(trimmed)
        .map_err(|_| AiError::InvalidConfig("invalid HTTP(S) endpoint URL".into()))?;
    if parsed.scheme() != scheme
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.port() == Some(0)
    {
        return Err(AiError::InvalidConfig("invalid HTTP(S) endpoint URL".into()));
    }
    let Some(parsed_host_raw) = parsed.host_str() else {
        return Err(AiError::InvalidConfig(
            "endpoint host is blocked by SSRF policy".into(),
        ));
    };
    let parsed_unbracketed = parsed_host_raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(parsed_host_raw)
        .to_ascii_lowercase();
    let clean_host = parsed_unbracketed.trim_end_matches('.');
    if clean_host.is_empty() || BLOCKED_METADATA_HOSTS.contains(&clean_host) {
        return Err(AiError::InvalidConfig(
            "endpoint host is blocked by SSRF policy".into(),
        ));
    }

    let is_loopback = if clean_host == "localhost" {
        true
    } else if let Ok(ip) = clean_host.parse::<IpAddr>() {
        check_ip_loopback_and_ssrf(ip)?
    } else if is_non_canonical_ipv4_literal(clean_host) {
        return Err(AiError::InvalidConfig(
            "non-canonical IPv4 literal blocked by SSRF policy".into(),
        ));
    } else {
        false
    };

    if scheme == "http" && !is_loopback {
        return Err(AiError::InvalidConfig(
            "remote AI endpoints must use https://".into(),
        ));
    }

    Ok((trimmed.to_string(), is_loopback))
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

/// Detect non-canonical `inet_aton` IPv4 forms (`2130706433`, `0177.0.0.1`, `0x7f.0.0.1`, `127.1`)
/// that standard `IpAddr::from_str` rejects while HTTP clients may resolve directly without DNS.
fn is_non_canonical_ipv4_literal(host: &str) -> bool {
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
    // Block entire `0.0.0.0/8` ("this network"), link-local `169.254.0.0/16`, multicast,
    // broadcast, and Alibaba Cloud metadata IP `100.100.100.200`.
    v4.octets()[0] == 0
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_broadcast()
        || v4 == ALIBABA_METADATA_IPV4
}

pub(super) fn check_ip_loopback_and_ssrf(ip: IpAddr) -> Result<bool, AiError> {
    let normalized = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    };
    match normalized {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return Ok(true);
            }
            if is_blocked_ipv4(v4) {
                return Err(AiError::InvalidConfig(
                    "link-local, metadata, or unspecified IP blocked by SSRF policy".into(),
                ));
            }
            Ok(false)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return Ok(true);
            }
            let segs = v6.segments();
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            if v6 == Ipv6Addr::UNSPECIFIED
                || v6.is_multicast()
                || is_link_local
                || v6 == AWS_EC2_METADATA_IPV6
            {
                return Err(AiError::InvalidConfig(
                    "link-local, metadata, or unspecified IPv6 blocked by SSRF policy".into(),
                ));
            }
            // Reject deprecated IPv4-compatible `::/96` and NAT64 well-known `64:ff9b::/96`
            // addresses that embed a loopback, metadata, link-local, or unspecified IPv4 target.
            let is_v4_compat = segs[..6] == [0; 6];
            let is_nat64_well_known = segs[..6] == [0x0064, 0xff9b, 0, 0, 0, 0];
            if is_v4_compat || is_nat64_well_known {
                let embedded = Ipv4Addr::from(((segs[6] as u32) << 16) | (segs[7] as u32));
                if embedded.is_loopback() || is_blocked_ipv4(embedded) {
                    return Err(AiError::InvalidConfig(
                        "embedded IPv4-in-IPv6 address blocked by SSRF policy".into(),
                    ));
                }
            }
            Ok(false)
        }
    }
}

/// DNS resolver that validates every returned IP against SSRF rules and prevents DNS rebinding
/// across the loopback/remote boundary.
struct SsrfSafeDnsResolver {
    allow_loopback: bool,
}

impl Resolve for SsrfSafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let clean = host.trim_end_matches('.').to_ascii_lowercase();
            if BLOCKED_METADATA_HOSTS.contains(&clean.as_str()) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "blocked metadata host",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "DNS resolution returned no addresses",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &addrs {
                let is_loopback = check_ip_loopback_and_ssrf(addr.ip()).map_err(|e| {
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string())
                })?;
                if is_loopback != allow_loopback {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "resolved IP crossed loopback/remote SSRF boundary",
                    )) as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Build an SSRF-hardened `reqwest` + `rustls` client for AI streaming with DNS rebinding
/// protection, redirect re-validation (max 3 hops, zero HTTPS downgrade, zero loopback crossing),
/// and connect/read/total timeouts.
pub(super) fn build_ai_http_client(
    require_https: bool,
    initial_is_loopback: bool,
) -> Result<Client, reqwest::Error> {
    let redirect_policy = Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_AI_REDIRECTS {
            return attempt.error("too many HTTP redirects");
        }
        let next_url = attempt.url();
        if require_https && next_url.scheme() != "https" {
            return attempt.error("AI redirect attempted HTTPS downgrade");
        }
        let Ok((_, redirect_is_loopback)) = validate_and_classify_endpoint(next_url.as_str())
        else {
            return attempt.error("AI redirect blocked by SSRF policy");
        };
        if redirect_is_loopback != initial_is_loopback {
            return attempt.error("AI redirect crossed loopback/remote SSRF boundary");
        }
        attempt.follow()
    });

    Client::builder()
        .user_agent("NiriDesk/0.2")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(120))
        .dns_resolver(Arc::new(SsrfSafeDnsResolver {
            allow_loopback: initial_is_loopback,
        }))
        .redirect(redirect_policy)
        .build()
}
