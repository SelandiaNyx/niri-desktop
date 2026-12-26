//! Pure-Rust offline IP, bitfield & hex utilities for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_ip` (`ip <addr>`): IPv4 / IPv6 classifier (`std::net::IpAddr`) reporting scope/class
//!     (Loopback, RFC 1918 Private, CGNAT `100.64.0.0/10`, Link-Local, ULA `fc00::/7`, Multicast,
//!     Documentation, Unspecified, Broadcast, IPv4-mapped IPv6, Public/Global), IPv4 decimal `u32`
//!     + `0x` hex, and reverse DNS PTR (`in-addr.arpa` / `ip6.arpa`).
//!   - `eval_bits` (`bits <n>`): `u64` bit inspector supporting decimal, `0x`, `0b`, and `0o`
//!     literals with optional `_` separators, showing hex, nibble-grouped binary, popcount,
//!     leading/trailing zeros, bit width, set bit positions (when `popcount <= 16`), and `u32`
//!     (when fits) or `u64` endianness (`BE`/`LE`).
//!   - `eval_hex` (`hex <enc|dec> <text>`): UTF-8 <-> lowercase hex encoder/decoder (accepting
//!     optional ASCII spaces and colons in `dec`), stripping C0/C1/DEL control chars and the
//!     canonical 17 Bidi/BOM/ZWSP format chars in safe display previews and falling back to byte
//!     count + hex summary for non-UTF-8 or unsafe-only payloads.
//! - **Explicitly does NOT own**: CIDR subnet math (`core_tools.rs`), DNS lookups, network
//!   sockets, subprocesses, or launcher UI rendering (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, zero `todo!()`.
//!   - Bounded inputs; callers enforce `<cmd> <non-empty arg>` so bare words (`ip`, `bits`,
//!     `hex`) never hijack desktop app search.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_IP_INPUT_BYTES: usize = 64;
const MAX_BITS_INPUT_BYTES: usize = 96;
const MAX_HEX_INPUT_BYTES: usize = 2048;
const MAX_HEX_PREVIEW_BYTES: usize = 32;
const MAX_HEX_DISPLAY_CHARS: usize = 256;
const MAX_LISTED_SET_BITS: u32 = 16;
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0f)]));
    }
    out
}

fn format_hex_summary(bytes: &[u8]) -> String {
    let take = bytes.len().min(MAX_HEX_PREVIEW_BYTES);
    let mut out = encode_hex_lower(&bytes[..take]);
    if bytes.len() > MAX_HEX_PREVIEW_BYTES {
        out.push('…');
    }
    out
}

fn classify_ipv4(v4: Ipv4Addr) -> &'static str {
    let oct = v4.octets();
    if v4.is_unspecified() {
        "Unspecified"
    } else if v4.is_broadcast() {
        "Broadcast"
    } else if v4.is_loopback() {
        "Loopback"
    } else if v4.is_private() {
        "Private (RFC 1918)"
    } else if oct[0] == 100 && (oct[1] & 0xC0) == 64 {
        "CGNAT (100.64.0.0/10)"
    } else if v4.is_link_local() {
        "Link-Local"
    } else if v4.is_multicast() {
        "Multicast"
    } else if (oct[0] == 192 && oct[1] == 0 && oct[2] == 2)
        || (oct[0] == 198 && oct[1] == 51 && oct[2] == 100)
        || (oct[0] == 203 && oct[1] == 0 && oct[2] == 113)
    {
        "Documentation (RFC 5737)"
    } else if oct[0] == 198 && (oct[1] == 18 || oct[1] == 19) {
        "Benchmarking (RFC 2544)"
    } else if oct[0] == 0 {
        "This Network (RFC 1122)"
    } else if oct[0] == 192 && oct[1] == 0 && oct[2] == 0 {
        "Reserved (IETF Protocol)"
    } else if oct[0] >= 240 {
        "Reserved (Class E)"
    } else {
        "Public / Global"
    }
}

fn classify_ipv6(v6: Ipv6Addr) -> String {
    let seg = v6.segments();
    if v6.is_unspecified() {
        "Unspecified".to_string()
    } else if v6.is_loopback() {
        "Loopback".to_string()
    } else if let Some(mapped) = v6.to_ipv4_mapped() {
        format!("IPv4-mapped IPv6 ({})", classify_ipv4(mapped))
    } else if (seg[0] & 0xfe00) == 0xfc00 {
        "ULA (fc00::/7)".to_string()
    } else if (seg[0] & 0xffc0) == 0xfe80 {
        "Link-Local".to_string()
    } else if v6.is_multicast() {
        "Multicast".to_string()
    } else if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        "Documentation (RFC 3849)".to_string()
    } else {
        "Public / Global".to_string()
    }
}

fn ipv4_ptr(v4: Ipv4Addr) -> String {
    let o = v4.octets();
    format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
}

fn ipv6_ptr(v6: Ipv6Addr) -> String {
    let octets = v6.octets();
    let mut out = String::with_capacity(64 + "ip6.arpa".len());
    for &b in octets.iter().rev() {
        let _ = write!(out, "{:x}.{:x}.", b & 0x0f, b >> 4);
    }
    out.push_str("ip6.arpa");
    out
}

/// Evaluate `ip <addr>` into canonical IPv4/IPv6 classification, numeric form, and PTR name.
pub(in crate::apps_and_store::omniray_dev) fn eval_ip(arg: &str) -> Option<OmniEvalResult> {
    let s = arg.trim();
    if s.is_empty() || s.len() > MAX_IP_INPUT_BYTES || s.contains(char::is_whitespace) {
        return None;
    }
    let addr: IpAddr = s.parse().ok()?;
    match addr {
        IpAddr::V4(v4) => {
            let class = classify_ipv4(v4);
            let dec = u32::from(v4);
            let ptr = ipv4_ptr(v4);
            Some(OmniEvalResult {
                primary_output: format!("{v4} · {class}"),
                subtitle: format!("IPv4 · dec {dec} · 0x{dec:08x} · PTR {ptr}"),
                color: None,
            })
        }
        IpAddr::V6(v6) => {
            let class = classify_ipv6(v6);
            let ptr = ipv6_ptr(v6);
            let subtitle = if let Some(mapped) = v6.to_ipv4_mapped() {
                let dec = u32::from(mapped);
                format!("IPv6 · mapped {mapped} (dec {dec} · 0x{dec:08x}) · PTR {ptr}")
            } else {
                format!("IPv6 · PTR {ptr}")
            };
            Some(OmniEvalResult {
                primary_output: format!("{v6} · {class}"),
                subtitle,
                color: None,
            })
        }
    }
}

fn parse_u64_literal(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() || s.len() > MAX_BITS_INPUT_BYTES || s.contains(char::is_whitespace) {
        return None;
    }
    let (radix, body) = if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (16, rest)
    } else if let Some(rest) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        (2, rest)
    } else if let Some(rest) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
        (8, rest)
    } else {
        (10, s)
    };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return None;
    }
    let mut cleaned = String::with_capacity(body.len());
    for b in body.bytes() {
        if b == b'_' {
            continue;
        }
        let valid = match radix {
            2 => matches!(b, b'0' | b'1'),
            8 => matches!(b, b'0'..=b'7'),
            10 => b.is_ascii_digit(),
            16 => b.is_ascii_hexdigit(),
            _ => false,
        };
        if !valid {
            return None;
        }
        cleaned.push(char::from(b));
    }
    if cleaned.is_empty() {
        return None;
    }
    u64::from_str_radix(&cleaned, radix).ok()
}

fn format_grouped_binary(n: u64, bit_width: u32) -> String {
    let total_bits = bit_width.div_ceil(4) * 4;
    let mut out = String::with_capacity((total_bits + total_bits / 4) as usize);
    for shift in (0..total_bits).rev() {
        if shift != total_bits - 1 && (shift + 1).is_multiple_of(4) {
            out.push(' ');
        }
        out.push(if (n >> shift) & 1 == 1 { '1' } else { '0' });
    }
    out
}

/// Evaluate `bits <n>` for decimal, `0x`, `0b`, or `0o` `u64` literals (optional `_` separators).
pub(in crate::apps_and_store::omniray_dev) fn eval_bits(arg: &str) -> Option<OmniEvalResult> {
    let n = parse_u64_literal(arg)?;
    let pop = n.count_ones();
    let lz = n.leading_zeros();
    let tz = n.trailing_zeros();
    let width = if n == 0 { 1 } else { 64 - lz };
    let grouped_bin = format_grouped_binary(n, width);

    let endian = if let Ok(v32) = u32::try_from(n) {
        format!("u32 BE 0x{v32:08x} / LE 0x{:08x}", v32.swap_bytes())
    } else {
        format!("u64 BE 0x{n:016x} / LE 0x{:016x}", n.swap_bytes())
    };

    let mut subtitle = format!("dec {n} · pop {pop} · lz {lz} · tz {tz} · width {width}");
    if pop == 0 {
        subtitle.push_str(" · bits none");
    } else if pop <= MAX_LISTED_SET_BITS {
        let mut positions = Vec::with_capacity(pop as usize);
        let mut rem = n;
        while rem != 0 {
            let bit = rem.trailing_zeros();
            positions.push(bit.to_string());
            rem &= rem - 1;
        }
        let _ = write!(subtitle, " · bits [{}]", positions.join(","));
    }
    let _ = write!(subtitle, " · {endian}");

    Some(OmniEvalResult {
        primary_output: format!("0x{n:x} · 0b{grouped_bin}"),
        subtitle,
        color: None,
    })
}

fn decode_hex_bytes(input: &str) -> Option<Vec<u8>> {
    let mut cleaned = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b == b' ' || b == b':' {
            continue;
        }
        if !b.is_ascii_hexdigit() {
            return None;
        }
        cleaned.push(b);
    }
    let (pairs, rem) = cleaned.as_chunks::<2>();
    if pairs.is_empty() || !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn sanitize_utf8_preview(raw: &str) -> (String, usize) {
    let mut out = String::with_capacity(raw.len().min(MAX_HEX_DISPLAY_CHARS.saturating_mul(4)));
    let mut stripped = 0usize;
    let mut shown = 0usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            stripped += 1;
            continue;
        }
        if shown >= MAX_HEX_DISPLAY_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
        shown += 1;
    }
    (out, stripped)
}

/// Evaluate `hex <enc|dec> <text>` (UTF-8 <-> lowercase hex with safe display preview).
pub(in crate::apps_and_store::omniray_dev) fn eval_hex(arg: &str) -> Option<OmniEvalResult> {
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let sub = &trimmed[..ws_idx];
    let payload = trimmed[ws_idx..].trim_start();
    if payload.is_empty() || payload.len() > MAX_HEX_INPUT_BYTES {
        return None;
    }

    let mode = sub.to_ascii_lowercase();
    match mode.as_str() {
        "enc" | "encode" => {
            let bytes = payload.as_bytes();
            let encoded = encode_hex_lower(bytes);
            Some(OmniEvalResult {
                subtitle: format!(
                    "UTF-8 -> hex ({} B -> {} hex chars)",
                    bytes.len(),
                    encoded.len()
                ),
                primary_output: encoded,
                color: None,
            })
        }
        "dec" | "decode" => {
            let bytes = decode_hex_bytes(payload)?;
            let summary = format_hex_summary(&bytes);
            match std::str::from_utf8(&bytes) {
                Err(_) => Some(OmniEvalResult {
                    primary_output: format!("{} B (non-UTF-8: {summary})", bytes.len()),
                    subtitle: format!("hex decoded · invalid UTF-8 · {} B", bytes.len()),
                    color: None,
                }),
                Ok(text) => {
                    let (clean, stripped) = sanitize_utf8_preview(text);
                    if stripped == 0 {
                        Some(OmniEvalResult {
                            primary_output: clean,
                            subtitle: format!("hex decoded (UTF-8 · {} B)", bytes.len()),
                            color: None,
                        })
                    } else if clean.is_empty() {
                        Some(OmniEvalResult {
                            primary_output: format!(
                                "{} B (unsafe/control only: {summary})",
                                bytes.len()
                            ),
                            subtitle: format!(
                                "hex decoded · stripped {stripped} control/bidi char(s) · {} B",
                                bytes.len()
                            ),
                            color: None,
                        })
                    } else {
                        Some(OmniEvalResult {
                            primary_output: clean,
                            subtitle: format!(
                                "hex decoded · {} B · stripped {stripped} unsafe char(s) · raw {summary}",
                                bytes.len()
                            ),
                            color: None,
                        })
                    }
                }
            }
        }
        _ => None,
    }
}
