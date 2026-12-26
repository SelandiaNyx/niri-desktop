//! Pure-Rust offline RFC 4648 §5 Base64url (`b64u`), LEB128 / Protobuf ZigZag Varint (`varint`),
//! and IPv4 <-> `u32` integer (`ipint`) tools for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_b64u` (`b64u <enc|dec> <value>`): Strict RFC 4648 §5 URL-safe Base64 codec (`-` and
//!     `_`). `enc` produces unpadded Base64url from UTF-8 text (rejecting controls/Bidi); `dec`
//!     accepts unpadded or properly `=`-padded input, enforces zero canonical trailing bits, rejects
//!     standard `+`/`/`, validates UTF-8, and rejects control/Bidi chars. Zero raw-text echo.
//!   - `eval_varint` (`varint <u64 | -i64 | 0x<hex-bytes>>`): Encodes non-negative `u64` to
//!     unsigned LEB128 hex bytes (plus Protobuf ZigZag signed LEB128 when in `i64` range), encodes
//!     negative `i64` via ZigZag LEB128, and decodes 1..=10 byte `0x` hex payloads (optional spaces
//!     and `_`, even hex digits), rejecting truncated MSB=1 final bytes, trailing bytes after the
//!     terminator, and 10th-byte `u64` overflow (`> 0x01`).
//!   - `eval_ipint` (`ipint <a.b.c.d | u32 | 0xHEX>`): Converts between strict dotted-quad IPv4
//!     and `u32` integer/hex representations, reporting decimal, `0x{:08X}`, dotted binary, and
//!     IPv4-mapped IPv6 `::ffff:a.b.c.d`.
//! - **Explicitly does NOT own**: Standard Base64 (`core_tools.rs`), Base32 (`encoding_tools.rs`),
//!   Base58 (`math_crypto_tools.rs`), Ascii85 (`sys_codec_tools.rs`), IP scope/PTR (`data_tools.rs`),
//!   CIDR math (`core_tools.rs` / `color_net_tools.rs`), network calls, subprocesses, or GTK4 UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network/subprocesses, zero `unsafe`, zero panics/unwraps, zero new crates.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words never hijack desktop app search.

use std::net::Ipv4Addr;

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_VARINT_INPUT_BYTES: usize = 96;
const MAX_IPINT_INPUT_BYTES: usize = 64;
const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn b64url_value(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn strip_ascii_underscores_digits(raw: &str) -> Option<String> {
    let mut digits = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b == b'_' {
            continue;
        }
        if !b.is_ascii_digit() {
            return None;
        }
        digits.push(char::from(b));
    }
    (!digits.is_empty()).then_some(digits)
}

/// Encode raw bytes as unpadded RFC 4648 §5 URL-safe Base64 (`-` and `_`).
pub(super) fn encode_b64u_unpadded(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() / 3).saturating_mul(4).saturating_add(4));
    let mut idx = 0usize;
    while idx + 3 <= bytes.len() {
        let (b0, b1, b2) = (bytes[idx], bytes[idx + 1], bytes[idx + 2]);
        for v in [b0 >> 2, ((b0 & 3) << 4) | (b1 >> 4), ((b1 & 0x0F) << 2) | (b2 >> 6), b2 & 0x3F] {
            out.push(char::from(B64URL_ALPHABET[usize::from(v)]));
        }
        idx += 3;
    }
    match bytes.len() - idx {
        1 => {
            let b0 = bytes[idx];
            out.push(char::from(B64URL_ALPHABET[usize::from(b0 >> 2)]));
            out.push(char::from(B64URL_ALPHABET[usize::from((b0 & 3) << 4)]));
        }
        2 => {
            let (b0, b1) = (bytes[idx], bytes[idx + 1]);
            for v in [b0 >> 2, ((b0 & 3) << 4) | (b1 >> 4), (b1 & 0x0F) << 2] {
                out.push(char::from(B64URL_ALPHABET[usize::from(v)]));
            }
        }
        _ => {}
    }
    out
}

/// Strictly decode RFC 4648 §5 URL-safe Base64 (unpadded or canonically `=`-padded).
///
/// Rejects standard `+`/`/`, whitespace, embedded `=`, bad pad lengths, non-zero trailing bits,
/// and empty payloads. Returns `(decoded_bytes, was_padded)`.
pub(super) fn decode_b64u_strict(input: &str) -> Option<(Vec<u8>, bool)> {
    let raw = input.as_bytes();
    let mut data_len = raw.len();
    let mut pad_len = 0usize;
    while data_len > 0 && raw[data_len - 1] == b'=' {
        data_len -= 1;
        pad_len += 1;
    }
    if data_len == 0 {
        return None;
    }
    let rem = data_len % 4;
    if rem == 1 {
        return None;
    }
    if pad_len > 0 {
        let expected_pad = match rem {
            2 => 2,
            3 => 1,
            _ => return None,
        };
        if pad_len != expected_pad {
            return None;
        }
    }

    let data = &raw[..data_len];
    let mut out = Vec::with_capacity((data_len / 4).saturating_mul(3).saturating_add(2));
    let mut idx = 0usize;
    while idx + 4 <= data_len {
        let v0 = b64url_value(*data.get(idx)?)?;
        let v1 = b64url_value(*data.get(idx + 1)?)?;
        let v2 = b64url_value(*data.get(idx + 2)?)?;
        let v3 = b64url_value(*data.get(idx + 3)?)?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push(((v1 & 0x0F) << 4) | (v2 >> 2));
        out.push(((v2 & 0x03) << 6) | v3);
        idx += 4;
    }
    match rem {
        2 => {
            let (v0, v1) = (b64url_value(*data.get(idx)?)?, b64url_value(*data.get(idx + 1)?)?);
            if (v1 & 0x0F) != 0 {
                return None; // Canonical RFC 4648 §3.5: unused 4 trailing bits must be zero.
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        3 => {
            let v0 = b64url_value(*data.get(idx)?)?;
            let v1 = b64url_value(*data.get(idx + 1)?)?;
            let v2 = b64url_value(*data.get(idx + 2)?)?;
            if (v2 & 0x03) != 0 {
                return None; // Canonical RFC 4648 §3.5: unused 2 trailing bits must be zero.
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push(((v1 & 0x0F) << 4) | (v2 >> 2));
        }
        _ => {}
    }
    Some((out, pad_len > 0))
}

/// Evaluate `b64u <enc|dec> <value>` with strict RFC 4648 §5 rules and zero raw-text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_b64u(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    let trimmed = arg.trim_start();
    let ws_idx = trimmed.find(char::is_whitespace)?;
    let sub = &trimmed[..ws_idx];
    let payload = trimmed[ws_idx..].trim_start();
    if payload.is_empty() || payload.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    if sub.eq_ignore_ascii_case("enc") || sub.eq_ignore_ascii_case("encode") {
        let encoded = encode_b64u_unpadded(payload.as_bytes());
        let (byte_len, char_count) = (payload.len(), payload.chars().count());
        return Some(OmniEvalResult {
            primary_output: encoded,
            subtitle: format!("RFC 4648 §5 unpadded · {byte_len} B · {char_count} chars"),
            color: None,
        });
    }
    if sub.eq_ignore_ascii_case("dec") || sub.eq_ignore_ascii_case("decode") {
        let compact = payload.trim_end();
        if compact.chars().any(char::is_whitespace) {
            return None;
        }
        let (bytes, was_padded) = decode_b64u_strict(compact)?;
        let byte_len = bytes.len();
        let text = String::from_utf8(bytes).ok()?;
        if has_control_or_bidi(&text) {
            return None;
        }
        let pad_label = if was_padded { "padded" } else { "unpadded" };
        return Some(OmniEvalResult {
            primary_output: text,
            subtitle: format!("Base64url decoded · RFC 4648 §5 {pad_label} · {byte_len} B"),
            color: None,
        });
    }
    None
}

/// Encode a `u64` into unsigned LEB128 bytes (1..=10 bytes).
pub(super) fn encode_uleb128(mut value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
    out
}

/// Decode unsigned LEB128 bytes (1..=10 bytes) into `u64`, rejecting truncation, trailing bytes,
/// and 10th-byte overflow (`> 0x01`).
pub(super) fn decode_uleb128(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    let mut value: u64 = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        // Bit 63 is the only valid bit in the 10th byte; `> 0x01` overflows u64 or asks for byte 11.
        if idx == 9 && b > 0x01 {
            return None;
        }
        value |= u64::from(b & 0x7F) << (idx * 7);
        if (b & 0x80) == 0 {
            return (idx + 1 == bytes.len()).then_some(value);
        }
    }
    None
}

/// Protobuf ZigZag encode `i64 -> u64` (`0 -> 0`, `-1 -> 1`, `1 -> 2`, `i64::MIN -> u64::MAX`).
pub(super) fn zigzag_encode_i64(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

/// Protobuf ZigZag decode `u64 -> i64` (exact inverse of `zigzag_encode_i64`).
pub(super) fn zigzag_decode_u64(n: u64) -> i64 {
    ((n >> 1) as i64) ^ (-((n & 1) as i64))
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 + bytes.len().saturating_mul(3));
    out.push_str("0x");
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push(char::from(HEX_UPPER[usize::from(b >> 4)]));
        out.push(char::from(HEX_UPPER[usize::from(b & 0x0F)]));
    }
    out
}

fn format_uleb_result(val: u64) -> OmniEvalResult {
    let u_bytes = encode_uleb128(val);
    let u_hex = format_hex_bytes(&u_bytes);
    let u_len = u_bytes.len();
    let zz_part = match i64::try_from(val) {
        Ok(s) => {
            let zz_bytes = encode_uleb128(zigzag_encode_i64(s));
            format!("ZigZag {} ({} B)", format_hex_bytes(&zz_bytes), zz_bytes.len())
        }
        Err(_) => "ZigZag out of i64 range".to_string(),
    };
    OmniEvalResult {
        primary_output: u_hex,
        subtitle: format!("ULEB128 · {val} · {u_len} B · {zz_part}"),
        color: None,
    }
}

fn eval_varint_decode_hex(hex_part: &str) -> Option<OmniEvalResult> {
    let mut digits = String::with_capacity(hex_part.len());
    for b in hex_part.bytes() {
        if b == b' ' || b == b'_' {
            continue;
        }
        if !b.is_ascii_hexdigit() {
            return None;
        }
        digits.push(char::from(b));
    }
    if digits.is_empty() || digits.len() > 20 || !digits.len().is_multiple_of(2) {
        return None;
    }
    let raw = digits.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len() / 2);
    let mut idx = 0usize;
    while idx < raw.len() {
        bytes.push((hex_nibble(*raw.get(idx)?)? << 4) | hex_nibble(*raw.get(idx + 1)?)?);
        idx += 2;
    }
    let val = decode_uleb128(&bytes)?;
    let zz = zigzag_decode_u64(val);
    Some(OmniEvalResult {
        primary_output: val.to_string(),
        subtitle: format!(
            "ULEB128 decoded · ZigZag i64 {zz} · {} B · {}",
            bytes.len(),
            format_hex_bytes(&bytes)
        ),
        color: None,
    })
}

/// Evaluate `varint <u64 | -i64 | 0x<hex-bytes>>` for LEB128 and Protobuf ZigZag codecs.
pub(in crate::apps_and_store::omniray_dev) fn eval_varint(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_VARINT_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }
    if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
        return eval_varint_decode_hex(hex_part);
    }
    if arg.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(mag_str) = arg.strip_prefix('-') {
        let digits = strip_ascii_underscores_digits(mag_str)?;
        let signed_val = format!("-{digits}").parse::<i64>().ok()?;
        if signed_val == 0 {
            return Some(format_uleb_result(0));
        }
        let zz_u64 = zigzag_encode_i64(signed_val);
        let zz_bytes = encode_uleb128(zz_u64);
        return Some(OmniEvalResult {
            primary_output: format_hex_bytes(&zz_bytes),
            subtitle: format!(
                "ZigZag LEB128 · i64 {signed_val} · u64 {zz_u64} · {} B",
                zz_bytes.len()
            ),
            color: None,
        });
    }
    let val = strip_ascii_underscores_digits(arg)?.parse::<u64>().ok()?;
    Some(format_uleb_result(val))
}

fn format_ipv4_dotted_binary(v4: Ipv4Addr) -> String {
    let oct = v4.octets();
    format!("{:08b}.{:08b}.{:08b}.{:08b}", oct[0], oct[1], oct[2], oct[3])
}

/// Evaluate `ipint <a.b.c.d | u32 | 0xHEX>` for IPv4 <-> integer conversion.
pub(in crate::apps_and_store::omniray_dev) fn eval_ipint(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_IPINT_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Ok(v4) = arg.parse::<Ipv4Addr>() {
        let val = u32::from(v4);
        let bin = format_ipv4_dotted_binary(v4);
        return Some(OmniEvalResult {
            primary_output: val.to_string(),
            subtitle: format!("IPv4 {v4} · 0x{val:08X} · {bin} · ::ffff:{v4}"),
            color: None,
        });
    }
    let val = if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
        let mut digits = String::with_capacity(hex_part.len());
        for b in hex_part.bytes() {
            if b == b'_' {
                continue;
            }
            if !b.is_ascii_hexdigit() {
                return None;
            }
            digits.push(char::from(b));
        }
        if digits.is_empty() || digits.len() > 8 {
            return None;
        }
        u32::from_str_radix(&digits, 16).ok()?
    } else {
        strip_ascii_underscores_digits(arg)?.parse::<u32>().ok()?
    };
    let v4 = Ipv4Addr::from(val);
    let bin = format_ipv4_dotted_binary(v4);
    Some(OmniEvalResult {
        primary_output: v4.to_string(),
        subtitle: format!("u32 {val} · 0x{val:08X} · {bin} · ::ffff:{v4}"),
        color: None,
    })
}
