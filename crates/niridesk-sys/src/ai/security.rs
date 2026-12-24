//! AI Endpoint Validation, SSRF Guard & Secret Redaction (`ai::security`).
//!
//! - **What this file owns**: Validating env var names and ASCII header tokens, scrubbing
//!   `Bearer`/`Basic`/`x-api-key`/`api_key=` secrets from diagnostic strings, blocking cloud
//!   metadata hosts, IPv6 zone IDs, link-local/unspecified IPs, and non-canonical `inet_aton`
//!   IPv4 literals, and requiring `https://` for remote endpoints.
//! - **Explicitly does NOT touch**: Never performs network I/O or filesystem reads.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::BLOCKED_METADATA_HOSTS;
use super::config::AiError;

pub(super) fn is_valid_env_var_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') || s.len() > 128 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn validate_ascii_header_token(key: &str) -> Result<(), AiError> {
    if key.bytes().all(|b| (33..=126).contains(&b)) {
        Ok(())
    } else {
        Err(AiError::InvalidConfig(
            "API key contains whitespace or non-ASCII control characters".into(),
        ))
    }
}

/// Scrub secret tokens, `Bearer ...`, `Basic ...`, `x-api-key: ...`, and `api_key=...`
/// from any diagnostic string without halting early after an already-redacted `[REDACTED]` prefix.
pub fn redact_ai_secrets(text: &str, known_secret: Option<&str>) -> String {
    let mut out = text.to_string();
    if let Some(sec) = known_secret
        && !sec.is_empty()
    {
        out = out.replace(sec, "[REDACTED]");
    }
    for prefix in [
        "Bearer ",
        "bearer ",
        "Basic ",
        "basic ",
        "x-api-key: ",
        "X-Api-Key: ",
        "api_key=",
        "key=",
    ] {
        let mut search_from = 0usize;
        while let Some(rel_idx) = out[search_from..].find(prefix) {
            let token_start = search_from + rel_idx + prefix.len();
            let rest = &out[token_start..];
            if rest.starts_with("[REDACTED]") {
                search_from = token_start + "[REDACTED]".len();
                continue;
            }
            let token_len = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && !matches!(*c, '"' | '\'' | '&' | ',' | ';'))
                .map(char::len_utf8)
                .sum::<usize>();
            if token_len == 0 {
                search_from = token_start;
                continue;
            }
            out.replace_range(token_start..token_start + token_len, "[REDACTED]");
            search_from = token_start + "[REDACTED]".len();
        }
    }
    out
}

/// Validate `base_url` against SSRF / credential-in-URL hazards and return `(trimmed_url, is_loopback)`.
/// Allows `http://` ONLY for loopback addresses (`127.0.0.1`, `localhost`, `[::1]`); remote hosts require `https://`.
pub fn validate_and_classify_endpoint(raw_url: &str) -> Result<(String, bool), AiError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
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

    let host_lower = if let Some(bracketed) = authority.strip_prefix('[') {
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
        if ipv6_host.contains('%') {
            return Err(AiError::InvalidConfig(
                "IPv6 zone IDs are blocked by SSRF policy".into(),
            ));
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

    let clean_host = host_lower.trim_end_matches('.');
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
    if let Some(hex) = part.strip_prefix("0x") {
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

fn check_ip_loopback_and_ssrf(ip: IpAddr) -> Result<bool, AiError> {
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
            if v4.is_unspecified() || v4.is_link_local() || v4.is_multicast() || v4.is_broadcast() {
                return Err(AiError::InvalidConfig(
                    "link-local or unspecified IP blocked by SSRF policy".into(),
                ));
            }
            Ok(false)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return Ok(true);
            }
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            if v6 == Ipv6Addr::UNSPECIFIED || v6.is_multicast() || is_link_local {
                return Err(AiError::InvalidConfig(
                    "link-local or unspecified IPv6 blocked by SSRF policy".into(),
                ));
            }
            Ok(false)
        }
    }
}
