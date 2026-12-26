//! Pure-Rust offline hash, variable-length integer & radix codec tools: CRC-64/XZ (`crc64`),
//! unsigned 7-bit big-endian MIDI Variable-Length Quantity (`vlq`), and Base36 unsigned 128-bit
//! integer codec (`b36`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_crc64` (`crc64 <text|0xHEX>`): CRC-64/XZ (ECMA-182 reflected polynomial
//!     `0xC96C5795D7870F42`, init `0xFFFFFFFFFFFFFFFF`, refin/refout `true`, xorout
//!     `0xFFFFFFFFFFFFFFFF`) over up to `1024` bytes of UTF-8 text or `0x`-prefixed even-length
//!     hex bytes. Copy value is `0x{:016X}`; subtitle reports algorithm, decimal `u64`, input mode
//!     (`utf8` / `hex`), and byte count with zero raw-text echo.
//!   - `eval_vlq` (`vlq <decimal_u128 | 0xHEX>` / `vlq dec <0xHEX>`): Unsigned MIDI/standard
//!     7-bit big-endian Variable-Length Quantity codec up to `u128::MAX` (`19` bytes max). Encode
//!     outputs `0x`-prefixed uppercase hex bytes; decode rejects trailing continuation bits,
//!     premature termination (extra trailing bytes), non-minimal leading `0x80`, and `u128`
//!     overflow.
//!   - `eval_b36` (`b36 <decimal_u128 | 0xHEX>` / `b36 dec <b36_str>`): Base36 codec using the
//!     lowercase canonical ASCII alphabet `0-9a-z` (zero-safe `"0"`, case-insensitive decode,
//!     checked `u128`). Encode outputs lowercase Base36; decode outputs decimal `u128` with `0x{:X}`
//!     in the subtitle.
//! - **Explicitly does NOT own**: Castagnoli CRC-32C / Base62 / Z85 (`fs_codec_tools.rs`),
//!   LEB128/ZigZag varint (`wire_codec_tools.rs`), IEEE CRC-32 / SHA-512 (`crypto_text_tools.rs`),
//!   network calls, subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe with middle-dot `·` separators matching
//!     `fs_codec_tools.rs` so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`crc64`, `vlq`, `b36`) never hijack
//!     desktop app search.

use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_CRC64_BYTES: usize = 1024;
const MAX_VLQ_INPUT_BYTES: usize = 128;
// 19 * 7 = 133 bits covers all u128 values (18 * 7 = 126 < 128).
const MAX_VLQ_BYTES: usize = 19;
const MAX_B36_INPUT_BYTES: usize = 128;

// Reflected ECMA-182 polynomial (normal form 0x42F0E1EBA9EA3693) used by CRC-64/XZ.
const CRC64_XZ_POLY_REFLECTED: u64 = 0xC96C_5795_D787_0F42;

const B36_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn split_first_ws(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(char::is_whitespace)?;
    let ch = input[idx..].chars().next()?;
    let head = &input[..idx];
    let tail = &input[idx + ch.len_utf8()..];
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    Some((head, tail))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_even_hex_bytes(hex: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let raw = hex.as_bytes();
    if raw.is_empty() || !raw.len().is_multiple_of(2) || raw.len() / 2 > max_bytes {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut i = 0usize;
    while i < raw.len() {
        let hi = hex_nibble(raw[i])?;
        let lo = hex_nibble(raw[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn encode_hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(char::from(HEX_UPPER[usize::from(b >> 4)]));
        out.push(char::from(HEX_UPPER[usize::from(b & 0x0F)]));
    }
    out
}

fn parse_strict_u128(token: &str) -> Option<u128> {
    if let Some(hex_body) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        if hex_body.is_empty() || !hex_body.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(hex_body, 16).ok()
    } else {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        token.parse::<u128>().ok()
    }
}

fn plural_chars(n: usize) -> &'static str {
    if n == 1 { "char" } else { "chars" }
}

/// Compute CRC-64/XZ over `bytes` (ECMA-182 reflected poly `0xC96C5795D7870F42`, init
/// `0xFFFFFFFFFFFFFFFF`, xorout `0xFFFFFFFFFFFFFFFF`).
/// Canonical check vector: `crc64_xz(b"123456789") == 0x995DC9BBDF1939FA`.
pub(super) fn crc64_xz(bytes: &[u8]) -> u64 {
    let mut crc: u64 = 0xFFFF_FFFF_FFFF_FFFF;
    for &byte in bytes {
        crc ^= u64::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ CRC64_XZ_POLY_REFLECTED;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Evaluate `crc64 <text|0xHEX>` returning `0x{:016X}` with decimal value, input mode, and byte
/// count. Rejects empty, whitespace-only, oversized (`> 1024 B`), odd/invalid hex, control, and
/// canonical 17 Bidi/invisible format chars; never echoes raw input.
pub(in crate::apps_and_store::omniray_dev) fn eval_crc64(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || has_control_or_bidi(arg) {
        return None;
    }

    let (sum, mode, byte_len) =
        if let Some(hex_body) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            let decoded = parse_even_hex_bytes(hex_body, MAX_CRC64_BYTES)?;
            (crc64_xz(&decoded), "hex", decoded.len())
        } else {
            let bytes = arg.as_bytes();
            if bytes.len() > MAX_CRC64_BYTES {
                return None;
            }
            (crc64_xz(bytes), "utf8", bytes.len())
        };

    Some(OmniEvalResult {
        primary_output: format!("0x{sum:016X}"),
        subtitle: format!("CRC-64/XZ · dec {sum} · {mode} · {byte_len} B"),
        color: None,
    })
}

/// Encode an unsigned 128-bit integer as canonical minimal big-endian 7-bit MIDI VLQ bytes.
/// The least-significant 7-bit group has MSB `0`; all preceding groups have MSB `1`.
pub(super) fn vlq_encode_u128(mut value: u128) -> Vec<u8> {
    let mut rev = [0u8; MAX_VLQ_BYTES];
    let mut len = 0usize;
    rev[len] = (value & 0x7F) as u8;
    len += 1;
    value >>= 7;
    while value > 0 {
        rev[len] = ((value & 0x7F) as u8) | 0x80;
        len += 1;
        value >>= 7;
    }
    let mut out = Vec::with_capacity(len);
    while len > 0 {
        len -= 1;
        out.push(rev[len]);
    }
    out
}

/// Decode a single canonical minimal big-endian 7-bit MIDI VLQ byte sequence into `u128`.
/// Rejects empty slices, oversized sequences (`> 19` bytes), trailing continuation bit,
/// premature termination (trailing extra bytes after a `MSB=0` byte), non-minimal leading
/// `0x80` group, and `u128` overflow.
pub(super) fn vlq_decode_u128(bytes: &[u8]) -> Option<u128> {
    if bytes.is_empty() || bytes.len() > MAX_VLQ_BYTES {
        return None;
    }
    // Reject non-minimal leading zero 7-bit group (`0x80 0x00`, `0x80 0x7F`, etc.).
    if bytes.len() > 1 && bytes[0] == 0x80 {
        return None;
    }
    let last_idx = bytes.len() - 1;
    let mut acc: u128 = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        let cont = (b & 0x80) != 0;
        if idx < last_idx && !cont {
            // Premature termination: another byte follows a terminating byte.
            return None;
        }
        if idx == last_idx && cont {
            // Truncated sequence: final byte still has continuation bit set.
            return None;
        }
        // Use checked_mul(128) rather than checked_shl(7), because checked_shl does not detect
        // high bits shifted out of u128.
        acc = acc.checked_mul(128)?.checked_add(u128::from(b & 0x7F))?;
    }
    Some(acc)
}

/// Evaluate `vlq <decimal_u128 | 0xHEX>` (encode) or `vlq dec <0xHEX>` (decode).
pub(in crate::apps_and_store::omniray_dev) fn eval_vlq(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_VLQ_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    if let Some((subcmd, rest)) = split_first_ws(arg) {
        if !subcmd.eq_ignore_ascii_case("dec") {
            return None;
        }
        let token = rest.trim();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return None;
        }
        let hex_body = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))?;
        let bytes = parse_even_hex_bytes(hex_body, MAX_VLQ_BYTES)?;
        let value = vlq_decode_u128(&bytes)?;
        let byte_len = bytes.len();
        return Some(OmniEvalResult {
            primary_output: format!("{value}"),
            subtitle: format!("VLQ · dec · 0x{value:X} · {byte_len} B"),
            color: None,
        });
    }

    let value = parse_strict_u128(arg)?;
    let encoded = vlq_encode_u128(value);
    let hex = encode_hex_upper(&encoded);
    let byte_len = encoded.len();
    Some(OmniEvalResult {
        primary_output: format!("0x{hex}"),
        subtitle: format!("VLQ · enc · dec {value} · {byte_len} B"),
        color: None,
    })
}

/// Encode an unsigned 128-bit integer to lowercase canonical Base36 (`0-9a-z`, zero-safe `"0"`).
pub(super) fn b36_encode_u128(mut value: u128) -> String {
    if value == 0 {
        return "0".to_string();
    }
    // ceil(128 / log2(36)) = 25 digits max for u128::MAX.
    let mut buf = [0u8; 28];
    let mut len = 0usize;
    while value > 0 {
        let rem = (value % 36) as usize;
        buf[len] = B36_ALPHABET[rem];
        len += 1;
        value /= 36;
    }
    let mut out = String::with_capacity(len);
    while len > 0 {
        len -= 1;
        out.push(char::from(buf[len]));
    }
    out
}

fn b36_digit(b: u8) -> Option<u128> {
    match b {
        b'0'..=b'9' => Some(u128::from(b - b'0')),
        b'a'..=b'z' => Some(u128::from(b - b'a' + 10)),
        b'A'..=b'Z' => Some(u128::from(b - b'A' + 10)),
        _ => None,
    }
}

/// Decode a non-empty Base36 string (`0-9a-z`, case-insensitive) into `u128`, rejecting invalid
/// digits, oversized inputs, and `u128` overflow.
pub(super) fn b36_decode_u128(input: &str) -> Option<u128> {
    if input.is_empty() || input.len() > MAX_B36_INPUT_BYTES {
        return None;
    }
    let mut acc: u128 = 0;
    for b in input.bytes() {
        let d = b36_digit(b)?;
        acc = acc.checked_mul(36)?.checked_add(d)?;
    }
    Some(acc)
}

/// Evaluate `b36 <decimal_u128 | 0xHEX>` (encode) or `b36 dec <b36_str>` (decode).
pub(in crate::apps_and_store::omniray_dev) fn eval_b36(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_B36_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    if let Some((subcmd, rest)) = split_first_ws(arg) {
        if !subcmd.eq_ignore_ascii_case("dec") {
            return None;
        }
        let token = rest.trim();
        if token.is_empty() || token.chars().any(char::is_whitespace) {
            return None;
        }
        let value = b36_decode_u128(token)?;
        let len = token.len();
        let unit = plural_chars(len);
        return Some(OmniEvalResult {
            primary_output: format!("{value}"),
            subtitle: format!("Base36 · dec · 0x{value:X} · {len} {unit}"),
            color: None,
        });
    }

    let value = parse_strict_u128(arg)?;
    let encoded = b36_encode_u128(value);
    let len = encoded.len();
    let unit = plural_chars(len);
    Some(OmniEvalResult {
        primary_output: encoded,
        subtitle: format!("Base36 · enc · dec {value} · 0x{value:X} · {len} {unit}"),
        color: None,
    })
}
