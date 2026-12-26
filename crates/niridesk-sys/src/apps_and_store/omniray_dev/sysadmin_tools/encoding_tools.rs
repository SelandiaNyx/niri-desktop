//! Pure-Rust offline Base32, JSON minifier/validator, and Roman numeral tools for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_b32` (`b32 <enc|dec> <text>`): RFC 4648 Base32 encoder/decoder. `enc` encodes UTF-8
//!     bytes to uppercase Base32 with `=` padding. `dec` is case-insensitive, ignores ASCII spaces
//!     and hyphens, validates alphabet, canonical padding, and zero trailing bits, strips C0/DEL/C1
//!     controls and the canonical 17 Unicode Bidi/BOM/ZWSP chars from decoded UTF-8, and formats
//!     lowercase hex when decoded bytes are invalid UTF-8.
//!   - `eval_json` (`json <text>`): Offline RFC 8259 validator & minifier via
//!     `serde_json::from_str::<serde_json::Value>`. Uses an iterative nesting-depth pre-flight
//!     check and iterative AST depth walk capped at `MAX_JSON_DEPTH = 127` (matching `serde_json`
//!     1.0.156's `remaining_depth = 128` limit, which rejects depth 128) for zero recursion stack
//!     overflow. Escapes DEL/C1 controls and the canonical 17 Bidi/BOM/ZWSP chars as `\uXXXX` so
//!     output stays valid JSON with identical semantics and zero invisible spoofing chars.
//!   - `eval_roman` (`roman <int|ROMAN>`): Bidirectional converter between `1..=3999` and strict
//!     canonical Roman numerals (`I`..`MMMCMXCIX`, case-insensitive input), rejecting `0`,
//!     `>= 4000`, negatives, and non-canonical forms (`IIII`, `VV`, `IC`, `IL`, `XM`, etc.) via
//!     canonical round-trip verification.
//! - **Explicitly does NOT own**: Base64/URL/SHA-256 (`core_tools.rs`), hex/IP/bitfields
//!   (`data_tools.rs`), network calls, subprocesses, or GTK4 launcher UI (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero panicking unwraps, and zero new
//!     Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>` so
//!     bare words (`b32`, `json`, `roman`) never hijack desktop app search.

use std::cmp::Ordering;
use std::fmt::Write as _;

use serde_json::Value;

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const B32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
const MAX_DISPLAY_CHARS: usize = 256;
const MAX_HEX_PREVIEW_BYTES: usize = 128;
// `serde_json` 1.0.156 starts `remaining_depth = 128` and decrements before checking `== 0`,
// so depth 127 is the deepest JSON it accepts without returning `RecursionLimitExceeded`.
const MAX_JSON_DEPTH: usize = 127;
const MAX_ROMAN_INPUT_BYTES: usize = 16;

const ROMAN_TABLE: &[(u16, &str)] = &[
    (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"),
    (100, "C"),  (90, "XC"),  (50, "L"),  (40, "XL"),
    (10, "X"),   (9, "IX"),   (5, "V"),   (4, "IV"),
    (1, "I"),
];

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped or escaped in untrusted output.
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

fn format_hex_summary(bytes: &[u8]) -> String {
    let take = bytes.len().min(MAX_HEX_PREVIEW_BYTES);
    let mut out = String::with_capacity(take.saturating_mul(2).saturating_add(3));
    for &b in &bytes[..take] {
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0F)]));
    }
    if bytes.len() > MAX_HEX_PREVIEW_BYTES {
        out.push('…');
    }
    out
}

fn sanitize_utf8_preview(raw: &str) -> (String, usize) {
    let mut out = String::with_capacity(raw.len().min(MAX_DISPLAY_CHARS.saturating_mul(4)));
    let (mut stripped, mut shown) = (0usize, 0usize);
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            stripped += 1;
            continue;
        }
        if shown >= MAX_DISPLAY_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
        shown += 1;
    }
    (out, stripped)
}

fn encode_base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5).saturating_mul(8));
    let (mut buffer, mut bits_left): (u16, u8) = (0, 0);
    for &byte in bytes {
        // Before shifting, `bits_left <= 4`, so `bits_left + 8 <= 12` fits safely in `u16`.
        buffer = (buffer << 8) | u16::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            out.push(char::from(B32_ALPHABET[usize::from((buffer >> bits_left) & 0x1F)]));
        }
        buffer &= (1u16 << bits_left) - 1;
    }
    if bits_left > 0 {
        out.push(char::from(B32_ALPHABET[usize::from((buffer << (5 - bits_left)) & 0x1F)]));
    }
    while !out.len().is_multiple_of(8) {
        out.push('=');
    }
    out
}

fn b32_value(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a'),
        b'2'..=b'7' => Some(b - b'2' + 26),
        _ => None,
    }
}

fn decode_base32(input: &str) -> Option<Vec<u8>> {
    let (mut data_len, mut pad_len, mut seen_pad) = (0usize, 0usize, false);
    let (mut buffer, mut bits_left): (u16, u8) = (0, 0);
    let mut out = Vec::with_capacity((input.len() / 8).saturating_mul(5).saturating_add(5));

    for b in input.bytes() {
        if b == b' ' || b == b'-' {
            continue;
        }
        if b == b'=' {
            seen_pad = true;
            pad_len += 1;
            continue;
        }
        if seen_pad {
            return None;
        }
        let val = b32_value(b)?;
        data_len += 1;
        // Before shifting, `bits_left <= 7`, so `bits_left + 5 <= 12` fits safely in `u16`.
        buffer = (buffer << 5) | u16::from(val);
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(u8::try_from((buffer >> bits_left) & 0xFF).ok()?);
            buffer &= (1u16 << bits_left) - 1;
        }
    }

    // RFC 4648 Section 6: only 0, 1, 3, 4, or 6 trailing `=` chars map to whole bytes.
    let expected_pad = match data_len % 8 {
        0 => 0, 2 => 6, 4 => 4, 5 => 3, 7 => 1, _ => return None,
    };
    if data_len == 0
        || !(data_len + pad_len).is_multiple_of(8)
        || pad_len != expected_pad
        || buffer != 0
        || out.is_empty()
    {
        return None;
    }
    Some(out)
}

/// Evaluate `b32 <enc|dec> <text>` using strict RFC 4648 Base32 rules.
pub(in crate::apps_and_store::omniray_dev) fn eval_b32(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let sub = &trimmed[..ws_idx];
    let payload = trimmed[ws_idx..].trim_start();
    if payload.is_empty() || payload.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }

    match sub.to_ascii_lowercase().as_str() {
        "enc" | "encode" => {
            let encoded = encode_base32(payload.as_bytes());
            let subtitle = format!("UTF-8 -> Base32 ({} B -> {} chars)", payload.len(), encoded.len());
            Some(OmniEvalResult { primary_output: encoded, subtitle, color: None })
        }
        "dec" | "decode" => {
            let bytes = decode_base32(payload)?;
            let len = bytes.len();
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Some(OmniEvalResult {
                    primary_output: format_hex_summary(&bytes),
                    subtitle: format!("Base32 decoded · invalid UTF-8 · {len} B"),
                    color: None,
                });
            };
            let (clean, stripped) = sanitize_utf8_preview(text);
            let (primary_output, subtitle) = if stripped == 0 {
                (clean, format!("Base32 decoded (UTF-8 · {len} B)"))
            } else if clean.is_empty() {
                (
                    format!("{len} B (control/bidi only: {})", format_hex_summary(&bytes)),
                    format!("Base32 decoded · stripped {stripped} control/bidi char(s) · {len} B"),
                )
            } else {
                (clean, format!("Base32 decoded · UTF-8 · {len} B · stripped {stripped} unsafe char(s)"))
            };
            Some(OmniEvalResult { primary_output, subtitle, color: None })
        }
        _ => None,
    }
}

/// Iterative pre-flight nesting check rejecting deeply nested or unbalanced containers before
/// `serde_json` allocates any DOM nodes.
fn check_json_depth_preflight(input: &str) -> bool {
    let (mut in_string, mut escaped, mut depth) = (false, false, 0usize);
    for b in input.bytes() {
        if in_string {
            if escaped { escaped = false; }
            else if b == b'\\' { escaped = true; }
            else if b == b'"' { in_string = false; }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => { depth += 1; if depth > MAX_JSON_DEPTH { return false; } }
            b'}' | b']' => { if depth == 0 { return false; } depth -= 1; }
            _ => {}
        }
    }
    !in_string && depth == 0
}

fn json_max_depth_iterative(root: &Value) -> Option<usize> {
    let mut max_depth = 0usize;
    let mut stack = vec![(root, 0usize)];
    while let Some((val, parent_depth)) = stack.pop() {
        let depth = match val {
            Value::Object(_) | Value::Array(_) => parent_depth.checked_add(1)?,
            _ => continue,
        };
        if depth > MAX_JSON_DEPTH { return None; }
        max_depth = max_depth.max(depth);
        match val {
            Value::Object(map) => {
                for c in map.values() {
                    if matches!(c, Value::Object(_) | Value::Array(_)) {
                        stack.push((c, depth));
                    }
                }
            }
            Value::Array(items) => {
                for c in items {
                    if matches!(c, Value::Object(_) | Value::Array(_)) {
                        stack.push((c, depth));
                    }
                }
            }
            _ => {}
        }
    }
    Some(max_depth)
}

fn json_root_desc(root: &Value) -> String {
    match root {
        Value::Object(map) if map.len() == 1 => "object · 1 key".to_string(),
        Value::Object(map) => format!("object · {} keys", map.len()),
        Value::Array(items) if items.len() == 1 => "array · 1 element".to_string(),
        Value::Array(items) => format!("array · {} elements", items.len()),
        Value::String(s) => format!("string · {} chars", s.chars().count()),
        Value::Number(_) => "number".to_string(),
        Value::Bool(_) => "bool".to_string(),
        Value::Null => "null".to_string(),
    }
}

fn escape_json_unsafe_chars(raw: &str) -> String {
    if !raw.chars().any(|c| c.is_control() || is_bidi_or_invisible(c)) {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible(ch) {
            // `serde_json` already escapes C0; DEL/C1 and all 17 Bidi/BOM/ZWSP chars are in BMP.
            let _ = write!(out, "\\u{:04x}", u32::from(ch));
        } else {
            out.push(ch);
        }
    }
    out
}

/// Evaluate `json <text>`: validates RFC 8259 JSON, minifies it, and reports structural metadata.
pub(in crate::apps_and_store::omniray_dev) fn eval_json(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() || !check_json_depth_preflight(trimmed) {
        return None;
    }

    let value = serde_json::from_str::<Value>(trimmed).ok()?;
    let depth = json_max_depth_iterative(&value)?;
    let minified = escape_json_unsafe_chars(&serde_json::to_string(&value).ok()?);
    let (raw_bytes, min_bytes) = (trimmed.len(), minified.len());
    let delta = match min_bytes.cmp(&raw_bytes) {
        Ordering::Less => format!("-{} B", raw_bytes - min_bytes),
        Ordering::Equal => "0 B".to_string(),
        Ordering::Greater => format!("+{} B", min_bytes - raw_bytes),
    };
    let root_desc = json_root_desc(&value);

    Some(OmniEvalResult {
        primary_output: minified,
        subtitle: format!("JSON {root_desc} · depth {depth} · {raw_bytes} -> {min_bytes} B ({delta})"),
        color: None,
    })
}

fn to_roman(mut n: u16) -> Option<String> {
    if !(1..=3999).contains(&n) {
        return None;
    }
    let mut out = String::with_capacity(15);
    for &(val, sym) in ROMAN_TABLE {
        while n >= val {
            out.push_str(sym);
            n -= val;
        }
    }
    Some(out)
}

fn roman_digit(b: u8) -> Option<(u8, i32)> {
    match b {
        b'I' | b'i' => Some((b'I', 1)),
        b'V' | b'v' => Some((b'V', 5)),
        b'X' | b'x' => Some((b'X', 10)),
        b'L' | b'l' => Some((b'L', 50)),
        b'C' | b'c' => Some((b'C', 100)),
        b'D' | b'd' => Some((b'D', 500)),
        b'M' | b'm' => Some((b'M', 1000)),
        _ => None,
    }
}

fn from_roman(raw: &str) -> Option<(String, u16)> {
    if raw.is_empty() || raw.len() > 15 {
        return None;
    }
    let mut upper = String::with_capacity(raw.len());
    let mut vals = Vec::with_capacity(raw.len());
    for b in raw.bytes() {
        let (ch, val) = roman_digit(b)?;
        upper.push(char::from(ch));
        vals.push(val);
    }

    // Use signed `i32` so leading subtractive pairs like `IV`, `IX`, or `CMXLIV` never underflow.
    let mut total: i32 = 0;
    for (idx, &val) in vals.iter().enumerate() {
        let next = vals.get(idx + 1).copied().unwrap_or(0);
        total += if val < next { -val } else { val };
    }
    let n = u16::try_from(total).ok()?;
    // Canonical round-trip strictly rejects IIII, VV, IC, IL, XM, IXI, IIV, and > 3999.
    if to_roman(n).as_deref() != Some(upper.as_str()) {
        return None;
    }
    Some((upper, n))
}

/// Evaluate `roman <int|ROMAN>` bidirectionally across `1..=3999` <-> `I`..`MMMCMXCIX`.
pub(in crate::apps_and_store::omniray_dev) fn eval_roman(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ROMAN_INPUT_BYTES {
        return None;
    }

    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let n = trimmed.parse::<u16>().ok()?;
        let roman = to_roman(n)?;
        return Some(OmniEvalResult {
            subtitle: format!("{n} = {roman} (Roman numeral)"),
            primary_output: roman,
            color: None,
        });
    }

    let (upper, n) = from_roman(trimmed)?;
    Some(OmniEvalResult {
        primary_output: n.to_string(),
        subtitle: format!("{upper} = {n} (decimal)"),
        color: None,
    })
}
