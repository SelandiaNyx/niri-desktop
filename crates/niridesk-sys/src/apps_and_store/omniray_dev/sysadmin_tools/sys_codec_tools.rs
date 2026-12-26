//! Pure-Rust offline IPv6 inspector (`ip6`), Adobe Ascii85 codec (`b85`), and bitwise/scalar
//! Hamming distance calculator (`ham`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_ip6` (`ip6 <addr>[%zone][/prefix]`): RFC 5952 canonical compressed form, full 32-hex
//!     expanded form (`8×4` lowercase hex), scope/classification (unspecified, loopback,
//!     link-local, ULA `fc00::/7`, multicast, IPv4-mapped `::ffff:0:0/96`, documentation
//!     `2001:db8::/32`, global unicast, reserved), optional zone ID validation, and optional
//!     `/prefix` (`0..=128`) host/network info.
//!   - `eval_b85` (`b85 <enc|dec> <text>`): Adobe Ascii85 (`!`..=`u` radix-85, `z` shorthand for
//!     `0x00000000` on full 4-byte zero groups, optional `<~...~>` framing on decode, ASCII
//!     whitespace ignored on decode). Rejects controls/Bidi, invalid digits, `'y'`, partial 1-char
//!     groups, `> u32::MAX` overflow, and non-UTF-8 decoded payloads.
//!   - `eval_ham` (`ham <a> <b>` or `ham <a> | <b>`): Bitwise `u128` Hamming distance for
//!     unsigned/signed integers (decimal, `0x`/`0X`, `0b`/`0B`, `0o`/`0O` with optional `_`
//!     separators) plus XOR hex/bin summary, or Unicode-scalar Hamming distance across a single
//!     `|` separator with equal non-empty trimmed sides.
//! - **Explicitly does NOT own**: Core CIDR/Base64 tools (`core_tools.rs`), IPv4/IPv6 PTR lookup
//!   (`data_tools.rs`), Base58 (`math_crypto_tools.rs`), network calls, subprocesses, or GTK4 UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>`.
//!   - Reuses `crate::text_sanitize::is_bidi_or_invisible_format` to reject the canonical 17
//!     Unicode Bidi/BOM/ZWSP chars without duplicating code-point tables.

use std::fmt::Write as _;
use std::net::Ipv6Addr;

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_IP6_INPUT_BYTES: usize = 128;
const MAX_ZONE_ID_LEN: usize = 64;
// All-'z' input of length MAX_DEV_INPUT_BYTES expands 4x to 16 KiB.
const MAX_B85_DECODED_BYTES: usize = MAX_DEV_INPUT_BYTES * 4;

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn has_non_ws_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| is_bidi_or_invisible_format(c) || (c.is_control() && !c.is_ascii_whitespace()))
}

fn parse_strict_u8(s: &str) -> Option<u8> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u8>().ok()
}

fn ipv6_prefix_mask(prefix: u8) -> u128 {
    // Guard `prefix == 0` so shift amount never equals bit width (128).
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - u32::from(prefix))
    }
}

/// Format `v6` in RFC 5952 canonical compressed lowercase notation.
pub(super) fn format_rfc5952(v6: Ipv6Addr) -> String {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return format!("::ffff:{v4}");
    }
    let segs = v6.segments();
    let (mut best_start, mut best_len) = (0usize, 0usize);
    let (mut cur_start, mut cur_len) = (0usize, 0usize);
    for (idx, &seg) in segs.iter().enumerate() {
        if seg == 0 {
            if cur_len == 0 {
                cur_start = idx;
            }
            cur_len += 1;
            // Strict `>` preserves the leftmost run on ties (RFC 5952 §4.2.3).
            if cur_len > best_len {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_len = 0;
        }
    }
    // RFC 5952 §4.2.2: never compress a single 16-bit zero field.
    if best_len < 2 {
        return format!(
            "{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}",
            segs[0], segs[1], segs[2], segs[3], segs[4], segs[5], segs[6], segs[7]
        );
    }
    let best_end = best_start + best_len;
    let mut out = String::with_capacity(39);
    for (idx, &seg) in segs[..best_start].iter().enumerate() {
        if idx > 0 {
            out.push(':');
        }
        let _ = write!(out, "{seg:x}");
    }
    out.push_str("::");
    for (offset, &seg) in segs[best_end..].iter().enumerate() {
        if offset > 0 {
            out.push(':');
        }
        let _ = write!(out, "{seg:x}");
    }
    out
}

fn format_ipv6_expanded(v6: Ipv6Addr) -> String {
    let s = v6.segments();
    format!(
        "{:04x}:{:04x}:{:04x}:{:04x}:{:04x}:{:04x}:{:04x}:{:04x}",
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]
    )
}

fn classify_ipv6_scope(v6: Ipv6Addr) -> &'static str {
    let seg = v6.segments();
    if v6.is_unspecified() {
        "Unspecified"
    } else if v6.is_loopback() {
        "Loopback"
    } else if v6.to_ipv4_mapped().is_some() {
        "IPv4-mapped (::ffff:0:0/96)"
    } else if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        "Documentation (2001:db8::/32)"
    } else if (seg[0] & 0xffc0) == 0xfe80 {
        "Link-Local (fe80::/10)"
    } else if (seg[0] & 0xfe00) == 0xfc00 {
        "ULA (fc00::/7)"
    } else if v6.is_multicast() {
        "Multicast (ff00::/8)"
    } else if (seg[0] & 0xe000) == 0x2000 {
        "Global Unicast"
    } else {
        "Reserved / Special"
    }
}

fn is_valid_zone_id(zone: &str) -> bool {
    !zone.is_empty()
        && zone.len() <= MAX_ZONE_ID_LEN
        && zone.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Evaluate `ip6 <addr>[%zone][/prefix]` with RFC 5952 compression, full expansion, and scope.
pub(in crate::apps_and_store::omniray_dev) fn eval_ip6(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_IP6_INPUT_BYTES
        || has_control_or_bidi(arg) || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (addr_zone, prefix) = match arg.split_once('/') {
        Some((left, right)) => {
            if right.contains('/') { return None; }
            let p = parse_strict_u8(right)?;
            if p > 128 { return None; }
            (left, Some(p))
        }
        None => (arg, None),
    };
    let (addr_str, zone) = match addr_zone.split_once('%') {
        Some((a, z)) if is_valid_zone_id(z) => (a, Some(z)),
        Some(_) => return None,
        None => (addr_zone, None),
    };

    let v6: Ipv6Addr = addr_str.parse().ok()?;
    let mut primary_output = format_rfc5952(v6);
    if let Some(z) = zone { let _ = write!(primary_output, "%{z}"); }
    if let Some(p) = prefix { let _ = write!(primary_output, "/{p}"); }
    let (expanded, scope) = (format_ipv6_expanded(v6), classify_ipv6_scope(v6));
    let mut subtitle = if let Some(p) = prefix {
        let raw = u128::from(v6);
        let mask = ipv6_prefix_mask(p);
        let net_u128 = raw & mask;
        let net = format_rfc5952(Ipv6Addr::from(net_u128));
        let last = format_rfc5952(Ipv6Addr::from(net_u128 | !mask));
        let role = if p == 128 { "single host" } else if raw == net_u128 { "network" } else { "host" };
        format!("{scope} · {role} · net {net}/{p} · last {last} · full {expanded}")
    } else {
        format!("{scope} · full {expanded}")
    };
    if let Some(z) = zone { let _ = write!(subtitle, " · zone %{z}"); }
    Some(OmniEvalResult { primary_output, subtitle, color: None })
}

fn push_b85_digits(out: &mut String, mut val: u32, count: usize) {
    let mut digits = [0u8; 5];
    for slot in digits.iter_mut().rev() {
        *slot = (val % 85) as u8 + b'!';
        val /= 85;
    }
    for &d in &digits[..count] {
        out.push(char::from(d));
    }
}

/// Encode raw bytes using Adobe Ascii85 (`!`..=`u` radix-85, `z` for full 4-byte zero groups).
pub(super) fn ascii85_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(5).div_ceil(4));
    let (chunks, rem) = bytes.as_chunks::<4>();
    for chunk in chunks {
        let val = u32::from_be_bytes(*chunk);
        if val == 0 {
            out.push('z');
        } else {
            push_b85_digits(&mut out, val, 5);
        }
    }
    if !rem.is_empty() {
        // Partial zero groups must NOT emit 'z' shorthand.
        let mut padded = [0u8; 4];
        padded[..rem.len()].copy_from_slice(rem);
        push_b85_digits(&mut out, u32::from_be_bytes(padded), rem.len() + 1);
    }
    out
}

fn decode_b85_group(group: &[u8; 5]) -> Option<u32> {
    let mut val: u64 = 0;
    for &b in group {
        let digit = u64::from(b.checked_sub(b'!')?);
        val = val.checked_mul(85)?.checked_add(digit)?;
    }
    // Reject groups representing values above u32::MAX (e.g. `s8W-"` or `uuuuu`).
    u32::try_from(val).ok()
}

/// Decode Adobe Ascii85 with optional `<~...~>` framing, ignoring ASCII whitespace.
pub(super) fn ascii85_decode(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        return None;
    }
    let body = if let Some(rest) = trimmed.strip_prefix("<~") {
        rest.strip_suffix("~>")?
    } else if trimmed.ends_with("~>") {
        return None;
    } else {
        trimmed
    };

    let mut out = Vec::with_capacity(body.len());
    let mut group = [0u8; 5];
    let mut group_len = 0usize;

    for b in body.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'z' {
            if group_len != 0 || out.len().saturating_add(4) > MAX_B85_DECODED_BYTES {
                return None;
            }
            out.extend_from_slice(&[0u8; 4]);
            continue;
        }
        // Only Adobe Ascii85 digits '!'..='u' are accepted; btoa 'y' shorthand is rejected.
        if !matches!(b, b'!'..=b'u') {
            return None;
        }
        *group.get_mut(group_len)? = b;
        group_len += 1;
        if group_len == 5 {
            let val = decode_b85_group(&group)?;
            if out.len().saturating_add(4) > MAX_B85_DECODED_BYTES {
                return None;
            }
            out.extend_from_slice(&val.to_be_bytes());
            group_len = 0;
        }
    }

    if group_len == 1 {
        return None;
    }
    if group_len > 1 {
        // Pad partial trailing group with 'u' (84) per Adobe Ascii85 specification.
        for slot in &mut group[group_len..] {
            *slot = b'u';
        }
        let val = decode_b85_group(&group)?;
        let emit = group_len - 1;
        if out.len().saturating_add(emit) > MAX_B85_DECODED_BYTES {
            return None;
        }
        out.extend_from_slice(&val.to_be_bytes()[..emit]);
    }

    (!out.is_empty()).then_some(out)
}

/// Evaluate `b85 <enc|dec> <text>` using Adobe Ascii85 encoding/decoding.
pub(in crate::apps_and_store::omniray_dev) fn eval_b85(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed_start = arg.trim_start();
    let ws_idx = trimmed_start.find(char::is_whitespace)?;
    let sub = &trimmed_start[..ws_idx];
    let payload = trimmed_start[ws_idx..].trim_start();
    if payload.is_empty() {
        return None;
    }

    if sub.eq_ignore_ascii_case("enc") {
        if has_control_or_bidi(payload) {
            return None;
        }
        let encoded = ascii85_encode(payload.as_bytes());
        let in_len = payload.len();
        let out_len = encoded.len();
        Some(OmniEvalResult {
            primary_output: encoded,
            subtitle: format!("Ascii85 encoded (Adobe) · {in_len} B -> {out_len} chars"),
            color: None,
        })
    } else if sub.eq_ignore_ascii_case("dec") {
        if has_non_ws_control_or_bidi(payload) {
            return None;
        }
        let raw = ascii85_decode(payload)?;
        let decoded = String::from_utf8(raw).ok()?;
        if has_control_or_bidi(&decoded) {
            return None;
        }
        let in_len = payload.trim_matches(|c: char| c.is_ascii_whitespace()).len();
        let out_len = decoded.len();
        Some(OmniEvalResult {
            primary_output: decoded,
            subtitle: format!("Ascii85 decoded (Adobe) · {in_len} chars -> {out_len} B"),
            color: None,
        })
    } else {
        None
    }
}

fn parse_int_u128_bits(raw: &str) -> Option<u128> {
    let (negative, rest) = if let Some(s) = raw.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = raw.strip_prefix('+') {
        (false, s)
    } else {
        (false, raw)
    };
    if rest.is_empty() {
        return None;
    }
    let (radix, digits) =
        if let Some(r) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            (16, r)
        } else if let Some(r) = rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")) {
            (2, r)
        } else if let Some(r) = rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")) {
            (8, r)
        } else {
            (10, rest)
        };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut cleaned = String::with_capacity(digits.len());
    for b in digits.bytes() {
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
    let mag = u128::from_str_radix(&cleaned, radix).ok()?;
    if negative {
        // Bound signed literals to two's-complement `i128` range (`-2^127 ..= 0`).
        if mag > (1u128 << 127) {
            return None;
        }
        Some(mag.wrapping_neg())
    } else {
        Some(mag)
    }
}

/// Evaluate `ham <a> <b>` (bitwise `u128` distance) or `ham <a> | <b>` (Unicode scalar distance).
pub(in crate::apps_and_store::omniray_dev) fn eval_ham(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    if let Some((left, right)) = arg.split_once('|') {
        if right.contains('|') { return None; }
        let (a, b) = (left.trim(), right.trim());
        if a.is_empty() || b.is_empty() { return None; }
        let (len_a, len_b) = (a.chars().count(), b.chars().count());
        if len_a != len_b { return None; }
        let dist = a.chars().zip(b.chars()).filter(|(x, y)| x != y).count();
        return Some(OmniEvalResult {
            primary_output: format!("{dist}"),
            subtitle: format!("Hamming distance (scalars) · {dist}/{len_a} differ"),
            color: None,
        });
    }

    let mut parts = arg.split_whitespace();
    let (a_tok, b_tok) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let a = parse_int_u128_bits(a_tok)?;
    let b = parse_int_u128_bits(b_tok)?;
    let xor = a ^ b;
    let dist = xor.count_ones();
    let bin_summary = if xor == 0 {
        "0b0".to_string()
    } else if 128 - xor.leading_zeros() <= 32 {
        format!("0b{xor:b}")
    } else {
        format!("{}-bit", 128 - xor.leading_zeros())
    };
    Some(OmniEvalResult {
        primary_output: format!("{dist}"),
        subtitle: format!("Hamming distance (bitwise) · XOR 0x{xor:x} ({bin_summary})"),
        color: None,
    })
}
