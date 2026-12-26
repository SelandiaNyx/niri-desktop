//! Pure-Rust offline CRC-8 digests (`crc8`), bidirectional reflected binary Gray code converter
//! (`gray`), and canonical xxHash32 + Murmur3-x86-32 digests (`xxh32`) for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_crc8` (`crc8 <text>`): Simultaneous CRC-8/SMBus (poly `0x07`, init `0x00`,
//!     refin/refout `false`, xorout `0x00`), CRC-8/MAXIM-DOW (poly `0x31`, reflected `0x8C`,
//!     init `0x00`, refin/refout `true`, xorout `0x00`), and CRC-8/AUTOSAR (poly `0x2F`,
//!     init `0xFF`, refin/refout `false`, xorout `0xFF`) over UTF-8 bytes. Copy value is
//!     `0x{:02X}` (SMBus); subtitle shows all three hex digests and the byte count with zero
//!     raw-text echo.
//!   - `eval_gray` (`gray <u64 | 0xHEX | 0bBIN>`): Bidirectional standard reflected binary Gray
//!     code converter over unsigned 64-bit integers (optional `_` digit separators stripped).
//!     Copy value is the encoded Gray integer in matching input radix (`dec`, `0xHEX`, or `0bBIN`);
//!     subtitle displays both `enc` (`n ^ (n >> 1)`) and `dec` (inverse Gray) with dec/hex/bin
//!     views.
//!   - `eval_xxh32` (`xxh32 <text>`): Simultaneous canonical xxHash32 (seed `0`) and
//!     Murmur3-x86-32 (seed `0`) over UTF-8 bytes. Copy value is `0x{:08X}` (XXH32); subtitle
//!     shows both hex digests, `seed 0`, and the byte count with zero raw-text echo.
//! - **Explicitly does NOT own**: IEEE CRC-32/SHA-512 (`crypto_text_tools.rs`), CRC-16/endianness
//!   (`binary_proto_tools.rs`), Adler-32/DJB2/SDBM (`checksum_float_tools.rs`), Fletcher/BSD-16
//!   (`net_port_fixed_tools.rs`), FNV-1a (`net_math_tools.rs`), radix/base conversion (`dev_calc.rs`),
//!   network calls, subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe (middle dot `·` separator matching `checksum_float_tools`
//!     and `net_port_fixed_tools`) so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`crc8`, `gray`, `xxh32`) never
//!     hijack desktop app search.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_GRAY_INPUT_BYTES: usize = 128;

// Canonical xxHash32 prime constants (Yann Collet specification).
const XXH32_PRIME1: u32 = 0x9E37_79B1;
const XXH32_PRIME2: u32 = 0x85EB_CA77;
const XXH32_PRIME3: u32 = 0xC2B2_AE3D;
const XXH32_PRIME4: u32 = 0x27D4_EB2F;
const XXH32_PRIME5: u32 = 0x1656_67B1;

// Canonical Murmur3-x86-32 constants (Austin Appleby specification).
const MURMUR3_C1: u32 = 0xCC9E_2D51;
const MURMUR3_C2: u32 = 0x1B87_3593;
const MURMUR3_N: u32 = 0xE654_6B64;

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from(bytes[offset])
        | (u32::from(bytes[offset + 1]) << 8)
        | (u32::from(bytes[offset + 2]) << 16)
        | (u32::from(bytes[offset + 3]) << 24)
}

/// Compute non-reflected MSB-first 8-bit CRC with explicit polynomial, initial value, and xorout.
fn crc8_msb(bytes: &[u8], poly: u8, init: u8, xorout: u8) -> u8 {
    let mut crc = init;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ poly;
            } else {
                crc <<= 1;
            }
        }
    }
    crc ^ xorout
}

/// Compute CRC-8/SMBus (ATM): poly `0x07`, init `0x00`, refin/refout `false`, xorout `0x00`.
pub(super) fn crc8_smbus(bytes: &[u8]) -> u8 {
    crc8_msb(bytes, 0x07, 0x00, 0x00)
}

/// Compute CRC-8/MAXIM-DOW (Dallas 1-Wire): poly `0x31` (reflected `0x8C`), init `0x00`,
/// refin/refout `true`, xorout `0x00`.
pub(super) fn crc8_maxim(bytes: &[u8]) -> u8 {
    let mut crc: u8 = 0x00;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x01) != 0 {
                crc = (crc >> 1) ^ 0x8C;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Compute CRC-8/AUTOSAR: poly `0x2F`, init `0xFF`, refin/refout `false`, xorout `0xFF`.
pub(super) fn crc8_autosar(bytes: &[u8]) -> u8 {
    crc8_msb(bytes, 0x2F, 0xFF, 0xFF)
}

/// Evaluate `crc8 <text>` returning SMBus, MAXIM, and AUTOSAR digests with zero raw-text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_crc8(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let smbus = crc8_smbus(bytes);
    let maxim = crc8_maxim(bytes);
    let autosar = crc8_autosar(bytes);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{smbus:02X}"),
        subtitle: format!(
            "CRC-8 · SMBus 0x{smbus:02X} · MAXIM 0x{maxim:02X} · AUTOSAR 0x{autosar:02X} · {byte_len} B"
        ),
        color: None,
    })
}

/// Encode binary `u64` into standard reflected binary Gray code (`n ^ (n >> 1)`).
pub(super) fn gray_encode(n: u64) -> u64 {
    n ^ (n >> 1)
}

/// Decode standard reflected binary Gray code back into binary `u64` via prefix-XOR folding.
pub(super) fn gray_decode(g: u64) -> u64 {
    let mut n = g;
    n ^= n >> 32;
    n ^= n >> 16;
    n ^= n >> 8;
    n ^= n >> 4;
    n ^= n >> 2;
    n ^= n >> 1;
    n
}

enum GrayRadix {
    Dec,
    Hex,
    Bin,
}

fn parse_gray_input(arg: &str) -> Option<(u64, GrayRadix)> {
    let (digits_raw, radix, base) =
        if let Some(rest) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            (rest, GrayRadix::Hex, 16)
        } else if let Some(rest) = arg.strip_prefix("0b").or_else(|| arg.strip_prefix("0B")) {
            (rest, GrayRadix::Bin, 2)
        } else {
            (arg, GrayRadix::Dec, 10)
        };

    let mut clean = String::with_capacity(digits_raw.len());
    for b in digits_raw.bytes() {
        if b == b'_' {
            continue;
        }
        let valid = match base {
            16 => b.is_ascii_hexdigit(),
            2 => b == b'0' || b == b'1',
            _ => b.is_ascii_digit(),
        };
        if !valid {
            return None;
        }
        clean.push(char::from(b));
    }
    if clean.is_empty() {
        return None;
    }

    let val = u64::from_str_radix(&clean, base).ok()?;
    Some((val, radix))
}

/// Evaluate `gray <u64 | 0xHEX | 0bBIN>` computing both Gray encode and inverse Gray decode.
pub(in crate::apps_and_store::omniray_dev) fn eval_gray(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_GRAY_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (val, radix) = parse_gray_input(arg)?;
    let enc = gray_encode(val);
    let dec = gray_decode(val);

    let primary_output = match radix {
        GrayRadix::Dec => format!("{enc}"),
        GrayRadix::Hex => format!("0x{enc:X}"),
        GrayRadix::Bin => format!("0b{enc:b}"),
    };

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "Gray · enc {enc} (0x{enc:X} / 0b{enc:b}) · dec {dec} (0x{dec:X} / 0b{dec:b})"
        ),
        color: None,
    })
}

fn xxh32_round(acc: u32, lane: u32) -> u32 {
    acc.wrapping_add(lane.wrapping_mul(XXH32_PRIME2))
        .rotate_left(13)
        .wrapping_mul(XXH32_PRIME1)
}

/// Compute canonical 32-bit xxHash32 (XXH32) over `bytes` with explicit `seed`.
///
/// Follows the official 4-lane stripe accumulation (`len >= 16`), 4-byte/1-byte tail consumption,
/// and 32-bit avalanche finalization with zero unsafe code or heap allocations.
pub(super) fn xxh32(bytes: &[u8], seed: u32) -> u32 {
    let len = bytes.len();
    let mut i = 0usize;
    let mut h: u32;

    if len >= 16 {
        let mut v1 = seed.wrapping_add(XXH32_PRIME1).wrapping_add(XXH32_PRIME2);
        let mut v2 = seed.wrapping_add(XXH32_PRIME2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(XXH32_PRIME1);

        while i + 16 <= len {
            v1 = xxh32_round(v1, read_u32_le(bytes, i));
            v2 = xxh32_round(v2, read_u32_le(bytes, i + 4));
            v3 = xxh32_round(v3, read_u32_le(bytes, i + 8));
            v4 = xxh32_round(v4, read_u32_le(bytes, i + 12));
            i += 16;
        }

        h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
    } else {
        h = seed.wrapping_add(XXH32_PRIME5);
    }

    // Spec mixes the low 32 bits of total byte length into the accumulator.
    h = h.wrapping_add(len as u32);

    while i + 4 <= len {
        let lane = read_u32_le(bytes, i);
        h = h
            .wrapping_add(lane.wrapping_mul(XXH32_PRIME3))
            .rotate_left(17)
            .wrapping_mul(XXH32_PRIME4);
        i += 4;
    }

    while i < len {
        h = h
            .wrapping_add(u32::from(bytes[i]).wrapping_mul(XXH32_PRIME5))
            .rotate_left(11)
            .wrapping_mul(XXH32_PRIME1);
        i += 1;
    }

    h ^= h >> 15;
    h = h.wrapping_mul(XXH32_PRIME2);
    h ^= h >> 13;
    h = h.wrapping_mul(XXH32_PRIME3);
    h ^= h >> 16;
    h
}

/// Compute canonical Murmur3-x86-32 digest over `bytes` with explicit `seed`.
pub(super) fn murmur3_32(bytes: &[u8], seed: u32) -> u32 {
    let len = bytes.len();
    let mut h = seed;
    let mut i = 0usize;

    while i + 4 <= len {
        let mut k = read_u32_le(bytes, i);
        k = k.wrapping_mul(MURMUR3_C1).rotate_left(15).wrapping_mul(MURMUR3_C2);
        h ^= k;
        h = h.rotate_left(13).wrapping_mul(5).wrapping_add(MURMUR3_N);
        i += 4;
    }

    let rem = len - i;
    if rem > 0 {
        let mut k: u32 = 0;
        if rem >= 3 {
            k ^= u32::from(bytes[i + 2]) << 16;
        }
        if rem >= 2 {
            k ^= u32::from(bytes[i + 1]) << 8;
        }
        k ^= u32::from(bytes[i]);
        k = k.wrapping_mul(MURMUR3_C1).rotate_left(15).wrapping_mul(MURMUR3_C2);
        h ^= k;
    }

    // Spec XORs the low 32 bits of total byte length before fmix32 finalization.
    h ^= len as u32;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h
}

/// Evaluate `xxh32 <text>` returning XXH32 and Murmur3-32 (seed `0`) with zero raw-text echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_xxh32(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let xxh = xxh32(bytes, 0);
    let murmur = murmur3_32(bytes, 0);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{xxh:08X}"),
        subtitle: format!(
            "XXH32 0x{xxh:08X} · Murmur3-32 0x{murmur:08X} · seed 0 · {byte_len} B"
        ),
        color: None,
    })
}
