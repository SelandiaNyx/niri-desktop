//! Pure-Rust offline RFC 9562 UUID v7 codec/generator (`uuid7`), simultaneous CRC-16 digest
//! (`crc16`), and fixed-width hex endianness / float inspector (`endian`) for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_uuid7_new` (`uuid7` bare) / `eval_uuid7` (`uuid7 <new | uuid-str>`): Generates
//!     RFC 9562 UUID v7 values from 48-bit Unix epoch ms (`SystemTime::now()`) and 74 CSPRNG bits
//!     (`ring::rand::SystemRandom`), and strictly validates/decodes hyphenated `8-4-4-4-12` UUID v7
//!     strings (rejecting non-v7 versions, non-RFC4122 variants, and invalid hex).
//!   - `eval_crc16` (`crc16 <text>`): Computes simultaneous CRC-16/CCITT-FALSE (`0x1021`/`0xFFFF`),
//!     CRC-16/MODBUS (`0x8005` reflected `0xA001`/`0xFFFF`), and CRC-16/XMODEM (`0x1021`/`0x0000`)
//!     over UTF-8 bytes with zero raw-text echo in subtitles.
//!   - `eval_endian` (`endian <0xHEX>`): Byte-swaps exact-width `u16` (4 hex), `u32` (8 hex),
//!     `u64` (16 hex), or `u128` (32 hex) values (stripping optional `_` separators), displaying
//!     unsigned/signed BE & LE values plus IEEE-754 `f32`/`f64` interpretations for 32/64-bit inputs.
//! - **Explicitly does NOT own**: UUID v4 (`core_tools.rs`), UUID v5 (`math_crypto_tools.rs`),
//!   IEEE CRC-32 (`crypto_text_tools.rs`), ULID/IPv6 CIDR/FNV (`net_math_tools.rs`), network calls,
//!   subprocess spawns, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` / `.expect()`,
//!     zero `chunks_exact`, zero panics, zero new Cargo dependencies.
//!   - Uses workspace `ring::rand::SystemRandom` (never `getrandom` directly).
//!   - Rejects empty, whitespace-only, oversized (`> MAX_DEV_INPUT_BYTES`), control, and canonical
//!     17 Unicode Bidi/BOM/ZWSP format characters via `crate::text_sanitize::is_bidi_or_invisible_format`.

use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::apps_and_store::omniray_snippets::unix_secs_to_ymd_hms;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_UUID7_INPUT_BYTES: usize = 64;
const MAX_ENDIAN_INPUT_BYTES: usize = 96;
const MAX_UUID7_MS: u64 = 0xFFFF_FFFF_FFFF; // 2^48 - 1

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn format_uuid_lower(bytes: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx == 4 || idx == 6 || idx == 8 || idx == 10 {
            out.push('-');
        }
        out.push(char::from(HEX_LOWER[usize::from(b >> 4)]));
        out.push(char::from(HEX_LOWER[usize::from(b & 0x0F)]));
    }
    out
}

fn parse_uuid_strict(s: &str) -> Option<[u8; 16]> {
    let b = s.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let mut out = [0u8; 16];
    let mut out_idx = 0usize;
    let mut pos = 0usize;
    while pos < 36 {
        if pos == 8 || pos == 13 || pos == 18 || pos == 23 {
            pos += 1;
            continue;
        }
        let hi = hex_nibble(*b.get(pos)?)?;
        let lo = hex_nibble(*b.get(pos + 1)?)?;
        *out.get_mut(out_idx)? = (hi << 4) | lo;
        out_idx += 1;
        pos += 2;
    }
    (out_idx == 16).then_some(out)
}

fn format_unix_ms_iso_utc(ms: u64) -> String {
    // Max 48-bit `ms / 1000` is ~2.8e11, well within `i64::MAX`.
    let secs = (ms / 1000) as i64;
    let rem_ms = ms % 1000;
    let (year, month, day, hour, minute, second) = unix_secs_to_ymd_hms(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{rem_ms:03}Z")
}

/// Extract RFC 9562 UUID v7 `(unix_ts_ms, rand_a_12bit, rand_b_62bit)` fields.
fn extract_uuid7_fields(bytes: &[u8; 16]) -> (u64, u16, u64) {
    let ms = u64::from_be_bytes([
        0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
    ]);
    let rand_a = (u16::from(bytes[6] & 0x0F) << 8) | u16::from(bytes[7]);
    let rand_b = u64::from_be_bytes([
        bytes[8] & 0x3F,
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ]);
    (ms, rand_a, rand_b)
}

/// Generate a fresh RFC 9562 UUID v7 using current Unix ms and `ring::rand::SystemRandom`.
pub(in crate::apps_and_store::omniray_dev) fn eval_uuid7_new() -> Option<OmniEvalResult> {
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    let ms = u64::try_from(now_ms).ok()?;
    if ms > MAX_UUID7_MS {
        return None;
    }

    let rng = SystemRandom::new();
    let mut rand_bytes = [0u8; 10];
    rng.fill(&mut rand_bytes).ok()?;

    let ts_be = ms.to_be_bytes();
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&ts_be[2..8]);
    bytes[6..].copy_from_slice(&rand_bytes);
    // RFC 9562 §5.7: version nibble `7` (0111) and RFC 4122 variant `10xx`.
    bytes[6] = (bytes[6] & 0x0F) | 0x70;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;

    let uuid_str = format_uuid_lower(&bytes);
    let (ts_ms, rand_a, rand_b) = extract_uuid7_fields(&bytes);
    let iso = format_unix_ms_iso_utc(ts_ms);

    Some(OmniEvalResult {
        primary_output: uuid_str,
        subtitle: format!(
            "UUID v7 generated · {iso} · ms {ts_ms} · rand_a 0x{rand_a:03x} · rand_b 0x{rand_b:016x}"
        ),
        color: None,
    })
}

/// Evaluate `uuid7 <new | uuid-str>` for RFC 9562 UUID v7 generation or strict decode.
pub(in crate::apps_and_store::omniray_dev) fn eval_uuid7(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_UUID7_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    if arg.eq_ignore_ascii_case("new") {
        return eval_uuid7_new();
    }

    let bytes = parse_uuid_strict(arg)?;
    // Strict RFC 9562 UUID v7 check: version nibble == 7 and variant top 2 bits == 0b10.
    if (bytes[6] >> 4) != 7 || (bytes[8] & 0xC0) != 0x80 {
        return None;
    }

    let (ms, rand_a, rand_b) = extract_uuid7_fields(&bytes);
    let iso = format_unix_ms_iso_utc(ms);
    let canonical = format_uuid_lower(&bytes);

    Some(OmniEvalResult {
        primary_output: iso,
        subtitle: format!(
            "UUID v7 decoded · ms {ms} · rand_a 0x{rand_a:03x} · rand_b 0x{rand_b:016x} · {canonical}"
        ),
        color: None,
    })
}

/// Compute non-reflected MSB-first 16-bit CRC (used for CCITT-FALSE and XMODEM).
pub(super) fn crc16_msb(bytes: &[u8], init: u16, poly: u16) -> u16 {
    let mut crc = init;
    for &b in bytes {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ poly;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Compute reflected CRC-16/MODBUS (poly `0x8005`, reflected `0xA001`, init `0xFFFF`, xorout `0`).
pub(super) fn crc16_modbus(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in bytes {
        crc ^= u16::from(b);
        for _ in 0..8 {
            if (crc & 0x0001) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Evaluate `crc16 <text>` returning CCITT-FALSE, MODBUS, and XMODEM digests with zero raw echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_crc16(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let ccitt = crc16_msb(bytes, 0xFFFF, 0x1021);
    let modbus = crc16_modbus(bytes);
    let xmodem = crc16_msb(bytes, 0x0000, 0x1021);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{ccitt:04X}"),
        subtitle: format!(
            "CRC-16 · CCITT-FALSE 0x{ccitt:04X} · MODBUS 0x{modbus:04X} · XMODEM 0x{xmodem:04X} · {byte_len} B"
        ),
        color: None,
    })
}

fn format_f32_clean(val: f32) -> String {
    if val.is_nan() {
        "NaN".to_string()
    } else if val.is_infinite() {
        if val.is_sign_negative() {
            "-Inf".to_string()
        } else {
            "+Inf".to_string()
        }
    } else if val == 0.0 {
        if val.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        }
    } else if val.fract() == 0.0 && val.abs() < 1e7 {
        format!("{val:.1}")
    } else if val.abs() >= 1e7 || val.abs() < 1e-4 {
        format!("{val:.6e}")
    } else {
        format!("{val}")
    }
}

fn format_f64_clean(val: f64) -> String {
    if val.is_nan() {
        "NaN".to_string()
    } else if val.is_infinite() {
        if val.is_sign_negative() {
            "-Inf".to_string()
        } else {
            "+Inf".to_string()
        }
    } else if val == 0.0 {
        if val.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        }
    } else if val.fract() == 0.0 && val.abs() < 1e12 {
        format!("{val:.1}")
    } else if val.abs() >= 1e12 || val.abs() < 1e-4 {
        format!("{val:.6e}")
    } else {
        format!("{val}")
    }
}

/// Evaluate `endian <0xHEX>` for exact-width `u16`/`u32`/`u64`/`u128` hex inputs.
pub(in crate::apps_and_store::omniray_dev) fn eval_endian(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_ENDIAN_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let hex_part = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X"))?;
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

    let raw = u128::from_str_radix(&digits, 16).ok()?;
    match digits.len() {
        4 => {
            let be = u16::try_from(raw).ok()?;
            let le = be.swap_bytes();
            Some(OmniEvalResult {
                primary_output: format!("0x{le:04X}"),
                subtitle: format!("u16 · BE {be} (i16 {}) · LE {le} (i16 {})", be as i16, le as i16),
                color: None,
            })
        }
        8 => {
            let be = u32::try_from(raw).ok()?;
            let le = be.swap_bytes();
            let f_be = format_f32_clean(f32::from_bits(be));
            let f_le = format_f32_clean(f32::from_bits(le));
            Some(OmniEvalResult {
                primary_output: format!("0x{le:08X}"),
                subtitle: format!(
                    "u32 · BE {be} (i32 {}) · LE {le} (i32 {}) · f32 BE {f_be} / LE {f_le}",
                    be as i32, le as i32
                ),
                color: None,
            })
        }
        16 => {
            let be = u64::try_from(raw).ok()?;
            let le = be.swap_bytes();
            let f_be = format_f64_clean(f64::from_bits(be));
            let f_le = format_f64_clean(f64::from_bits(le));
            Some(OmniEvalResult {
                primary_output: format!("0x{le:016X}"),
                subtitle: format!(
                    "u64 · BE {be} (i64 {}) · LE {le} (i64 {}) · f64 BE {f_be} / LE {f_le}",
                    be as i64, le as i64
                ),
                color: None,
            })
        }
        32 => {
            let be = raw;
            let le = be.swap_bytes();
            Some(OmniEvalResult {
                primary_output: format!("0x{le:032X}"),
                subtitle: format!(
                    "u128 · BE {be} (i128 {}) · LE {le} (i128 {})",
                    be as i128, le as i128
                ),
                color: None,
            })
        }
        _ => None,
    }
}
