//! Pure-Rust offline network, token & markup utilities for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_mac` (`mac <addr>`): IEEE 48-bit MAC parser (`AA:BB:CC:DD:EE:FF`,
//!     `aa-bb-cc-dd-ee-ff`, Cisco `aabb.ccdd.eeff`, raw 12 hex) producing canonical lowercase
//!     colon notation, cast (`Unicast`/`Multicast`/`Broadcast`), admin bit (`Global (OUI)` /
//!     `LAA (local)`), and RFC 4291 EUI-64 IPv6 link-local `fe80::...` derivation.
//!   - `eval_jwt` (`jwt <token>`): Strictly offline, read-only JWT (`header.payload.sig`)
//!     inspector decoding base64url header/payload JSON to display `alg`/`typ` and key claims
//!     (`sub`, `iss`, `aud`, `exp`, `iat`, `nbf` formatted as UTC ISO-8601). Always labels
//!     results `"unverified signature"` and strips control + canonical 17 Bidi/BOM/ZWSP chars.
//!   - `eval_html` (`html <enc|dec> <text>`): HTML entity encoder (`&`, `<`, `>`, `"`, `'`) and
//!     single-pass decoder (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#39;`, `&nbsp;`, plus
//!     bounded numeric `&#...;` / `&#x...;` rejecting UTF-16 surrogates, C0/C1/DEL control chars,
//!     and the canonical 17 Bidi/BOM/ZWSP chars).
//! - **Explicitly does NOT own**: Signature verification, secret/key/cookie lookups, host file
//!   or network access, CIDR subnetting (`core_tools.rs`), or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()`/`expect()`, zero
//!     panics, zero new Cargo crates (`base64` and `serde_json` are workspace deps).
//!   - Bounded inputs and decoded buffers; callers enforce `<cmd> <non-empty arg>` so bare words
//!     (`mac`, `jwt`, `html`) never hijack desktop app search.

use std::net::Ipv6Addr;

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use serde_json::{Map, Value};

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::apps_and_store::omniray_snippets::unix_secs_to_ymd_hms;

const MAX_MAC_INPUT_BYTES: usize = 32;
const MAX_JWT_INPUT_BYTES: usize = 4096;
const MAX_JWT_DECODED_BYTES: usize = 3072;
const MAX_JWT_FIELD_CHARS: usize = 64;
const MAX_JWT_AUD_ITEMS: usize = 4;
const MAX_HTML_INPUT_BYTES: usize = 2048;
/// Covers `#x` + 8 hex digits (10 B) and `#` + 10 decimal digits (11 B).
const MAX_HTML_ENTITY_BODY_BYTES: usize = 12;
const MIN_ISO_UNIX_SECS: i64 = -62_135_596_800; // 0000-01-01T00:00:00Z
const MAX_ISO_UNIX_SECS: i64 = 253_402_300_799; // 9999-12-31T23:59:59Z

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted display strings.
fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_display(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0usize;
    for ch in raw.chars() {
        if is_bidi_or_invisible(ch) || ch.is_control() {
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

fn parse_mac(raw: &str) -> Option<[u8; 6]> {
    if raw.is_empty() || raw.len() > MAX_MAC_INPUT_BYTES || raw.contains(char::is_whitespace) {
        return None;
    }
    let sep = if raw.contains(':') {
        Some(':')
    } else if raw.contains('-') {
        Some('-')
    } else {
        raw.contains('.').then_some('.')
    };

    let mut out = [0u8; 6];
    match sep {
        Some(s @ (':' | '-')) => {
            let mut count = 0usize;
            for (idx, part) in raw.split(s).enumerate() {
                let bytes = part.as_bytes();
                if idx >= 6 || bytes.len() != 2 {
                    return None;
                }
                out[idx] = hex_byte(bytes[0], bytes[1])?;
                count += 1;
            }
            if count != 6 {
                return None;
            }
        }
        Some('.') => {
            let mut count = 0usize;
            for (idx, part) in raw.split('.').enumerate() {
                let bytes = part.as_bytes();
                if idx >= 3 || bytes.len() != 4 {
                    return None;
                }
                out[idx * 2] = hex_byte(bytes[0], bytes[1])?;
                out[idx * 2 + 1] = hex_byte(bytes[2], bytes[3])?;
                count += 1;
            }
            if count != 3 {
                return None;
            }
        }
        _ => {
            let bytes = raw.as_bytes();
            if bytes.len() != 12 {
                return None;
            }
            for (idx, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
                out[idx] = hex_byte(pair[0], pair[1])?;
            }
        }
    }
    Some(out)
}

/// Evaluate `mac <addr>` into canonical lowercase colon notation, bit flags, and RFC 4291 EUI-64.
pub(in crate::apps_and_store::omniray_dev) fn eval_mac(arg: &str) -> Option<OmniEvalResult> {
    let b = parse_mac(arg.trim())?;
    let canonical = format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5]
    );
    let cast = if b == [0xff; 6] { "Broadcast" } else if (b[0] & 0x01) != 0 { "Multicast" } else { "Unicast" };
    let admin = if (b[0] & 0x02) != 0 { "LAA (local)" } else { "Global (OUI)" };
    // RFC 4291 §2.5.1: invert universal/local bit (bit 1 of octet 0) and insert ff:fe.
    let link_local = Ipv6Addr::from([
        0xfe, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        b[0] ^ 0x02, b[1], b[2], 0xff, 0xfe, b[3], b[4], b[5],
    ]);

    Some(OmniEvalResult {
        primary_output: canonical,
        subtitle: format!("{cast} · {admin} · EUI-64 {link_local}"),
        color: None,
    })
}

fn decode_b64url(seg: &str, max_bytes: usize) -> Option<Vec<u8>> {
    if seg.is_empty()
        || seg.len() > MAX_JWT_INPUT_BYTES
        || !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
    {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(seg).or_else(|_| URL_SAFE.decode(seg)).ok()?;
    (bytes.len() <= max_bytes).then_some(bytes)
}

fn format_jwt_timestamp(val: &Value) -> Option<String> {
    let secs = val.as_i64().or_else(|| {
        val.as_f64()
            .filter(|f| ((MIN_ISO_UNIX_SECS as f64)..=(MAX_ISO_UNIX_SECS as f64)).contains(f))
            .map(|f| f.trunc() as i64)
    })?;
    if !(MIN_ISO_UNIX_SECS..=MAX_ISO_UNIX_SECS).contains(&secs) {
        return None;
    }
    let (y, mo, d, h, mi, s) = unix_secs_to_ymd_hms(secs);
    Some(format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z"))
}

fn push_str_claim(claims: &mut Vec<String>, obj: &Map<String, Value>, key: &str) {
    if let Some(raw) = obj.get(key).and_then(Value::as_str) {
        let clean = sanitize_display(raw, MAX_JWT_FIELD_CHARS);
        if !clean.is_empty() {
            claims.push(format!("{key}={clean}"));
        }
    }
}

/// Evaluate `jwt <token>` offline (read-only inspection, NEVER verifies signatures).
pub(in crate::apps_and_store::omniray_dev) fn eval_jwt(arg: &str) -> Option<OmniEvalResult> {
    let token = arg.trim();
    if token.is_empty()
        || token.len() > MAX_JWT_INPUT_BYTES
        || token.contains(char::is_whitespace)
    {
        return None;
    }
    let mut parts = token.split('.');
    let header_seg = parts.next()?;
    let payload_seg = parts.next()?;
    let sig_seg = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let header_bytes = decode_b64url(header_seg, MAX_JWT_DECODED_BYTES)?;
    let payload_bytes = decode_b64url(payload_seg, MAX_JWT_DECODED_BYTES)?;
    if !sig_seg.is_empty() {
        decode_b64url(sig_seg, MAX_JWT_DECODED_BYTES)?;
    }

    let header_val: Value = serde_json::from_slice(&header_bytes).ok()?;
    let payload_val: Value = serde_json::from_slice(&payload_bytes).ok()?;
    let header = header_val.as_object()?;
    let payload = payload_val.as_object()?;

    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .map(|s| sanitize_display(s, MAX_JWT_FIELD_CHARS))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "?".to_string());
    let typ = header
        .get("typ")
        .and_then(Value::as_str)
        .map(|s| sanitize_display(s, MAX_JWT_FIELD_CHARS))
        .filter(|s| !s.is_empty());
    let header_label = match typ {
        Some(t) => format!("{alg} · {t}"),
        None => alg,
    };
    let primary_output = if sig_seg.is_empty() {
        format!("{header_label} (unverified signature · unsigned)")
    } else {
        format!("{header_label} (unverified signature)")
    };

    let mut claims = Vec::with_capacity(6);
    push_str_claim(&mut claims, payload, "sub");
    push_str_claim(&mut claims, payload, "iss");
    if let Some(aud_val) = payload.get("aud") {
        match aud_val {
            Value::String(s) => {
                let clean = sanitize_display(s, MAX_JWT_FIELD_CHARS);
                if !clean.is_empty() {
                    claims.push(format!("aud={clean}"));
                }
            }
            Value::Array(items) => {
                let mut joined = Vec::with_capacity(items.len().min(MAX_JWT_AUD_ITEMS));
                for item in items.iter().take(MAX_JWT_AUD_ITEMS) {
                    if let Some(s) = item.as_str() {
                        let clean = sanitize_display(s, MAX_JWT_FIELD_CHARS);
                        if !clean.is_empty() {
                            joined.push(clean);
                        }
                    }
                }
                if !joined.is_empty() {
                    let extra = if items.len() > MAX_JWT_AUD_ITEMS { ", …" } else { "" };
                    claims.push(format!("aud={}{extra}", joined.join(", ")));
                }
            }
            _ => {}
        }
    }
    for key in ["exp", "iat", "nbf"] {
        if let Some(ts) = payload.get(key).and_then(format_jwt_timestamp) {
            claims.push(format!("{key}={ts}"));
        }
    }

    let subtitle = if claims.is_empty() { format!("{} claim(s) · no standard claims", payload.len()) } else { claims.join(" · ") };
    Some(OmniEvalResult { primary_output, subtitle, color: None })
}

fn encode_html_entities(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut escaped = 0usize;
    for ch in input.chars() {
        match ch {
            '&' => { out.push_str("&amp;"); escaped += 1; }
            '<' => { out.push_str("&lt;"); escaped += 1; }
            '>' => { out.push_str("&gt;"); escaped += 1; }
            '"' => { out.push_str("&quot;"); escaped += 1; }
            '\'' => { out.push_str("&#39;"); escaped += 1; }
            _ => out.push(ch),
        }
    }
    (out, escaped)
}

fn decode_named_entity(body: &str) -> Option<char> {
    match body {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        _ => None,
    }
}

fn decode_numeric_entity(body: &str) -> Option<char> {
    let digits = body.strip_prefix('#')?;
    let cp = if let Some(hex) = digits.strip_prefix('x').or_else(|| digits.strip_prefix('X')) {
        if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()?
    } else {
        if digits.is_empty() || digits.len() > 10 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok()?
    };
    let ch = char::from_u32(cp)?;
    if ch.is_control() || is_bidi_or_invisible(ch) {
        return None;
    }
    Some(ch)
}

fn decode_html_entities(input: &str) -> Option<(String, usize)> {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut decoded = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &bytes[i + 1..];
            let max_scan = rest.len().min(MAX_HTML_ENTITY_BODY_BYTES + 1);
            if let Some(semi_rel) = rest[..max_scan].iter().position(|&b| b == b';')
                && semi_rel > 0
                && semi_rel <= MAX_HTML_ENTITY_BODY_BYTES
            {
                let body = std::str::from_utf8(&rest[..semi_rel]).ok()?;
                if let Some(ch) = decode_named_entity(body) {
                    out.push(ch);
                    decoded += 1;
                    i += semi_rel + 2;
                    continue;
                }
                if body.starts_with('#') {
                    let ch = decode_numeric_entity(body)?;
                    out.push(ch);
                    decoded += 1;
                    i += semi_rel + 2;
                    continue;
                }
            }
            out.push('&');
            i += 1;
        } else {
            let tail = input.get(i..)?;
            let ch = tail.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    Some((out, decoded))
}

/// Evaluate `html <enc|dec> <text>` (requires explicit `enc`/`encode` or `dec`/`decode`).
pub(in crate::apps_and_store::omniray_dev) fn eval_html(arg: &str) -> Option<OmniEvalResult> {
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let sub = &trimmed[..ws_idx];
    let payload = trimmed[ws_idx..].trim_start();
    if payload.is_empty() || payload.len() > MAX_HTML_INPUT_BYTES {
        return None;
    }

    let mode = sub.to_ascii_lowercase();
    match mode.as_str() {
        "enc" | "encode" => {
            let (encoded, escaped) = encode_html_entities(payload);
            let subtitle = format!("HTML encoded ({escaped} escaped · {} B -> {} B)", payload.len(), encoded.len());
            Some(OmniEvalResult { primary_output: encoded, subtitle, color: None })
        }
        "dec" | "decode" => {
            let (decoded, count) = decode_html_entities(payload)?;
            let subtitle = format!("HTML decoded ({count} entities · {} B -> {} B)", payload.len(), decoded.len());
            Some(OmniEvalResult { primary_output: decoded, subtitle, color: None })
        }
        _ => None,
    }
}
