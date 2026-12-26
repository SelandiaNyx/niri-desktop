//! Pure-Rust offline SipHash-2-4 / SipHash-1-3 digests (`siphash`), packed 8421 BCD converter
//! (`bcd`), and ISO/IEC 7812 Luhn validator / check-digit calculator (`luhn`) for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_siphash` (`siphash <text>`): Simultaneous canonical SipHash-2-4 and SipHash-1-3
//!     (Aumasson & Bernstein) with the fixed zero 128-bit key `[0u8; 16]` over UTF-8 bytes.
//!     Copy value is `0x{:016X}` (SipHash-2-4); subtitle displays both 64-bit hex digests,
//!     `key 0`, and byte count with zero raw-text echo.
//!   - `eval_bcd` (`bcd <u64 | 0xHEX>`): Bidirectional packed 8421 Binary-Coded Decimal converter.
//!     Decimal `u64` inputs (up to 16 digits, optional `_` stripped) encode to byte-aligned packed
//!     BCD `0xHEX`; `0x`/`0X` hex inputs (up to 16 nibbles, optional `_` stripped) validate every
//!     nibble in `0..=9` and decode to decimal. Subtitle reports direction, decimal, packed hex,
//!     and byte width with zero raw-text echo.
//!   - `eval_luhn` (`luhn <digits>`): Pure offline ISO/IEC 7812 Luhn validator and check-digit
//!     calculator over `1..=64` ASCII digits (optional spaces/`-` separators stripped). Copy value
//!     is `VALID` or `INVALID`; subtitle reports validity status, digit count, `next` check digit
//!     (to append to the input), and `expected` check digit (replacing the last digit) with zero
//!     raw digit-string echo.
//! - **Explicitly does NOT own**: IEEE CRC-32/SHA-512 (`crypto_text_tools.rs`), CRC-16/endianness
//!   (`binary_proto_tools.rs`), CRC-8/Gray/xxHash32/Murmur3 (`hash_bit_tools.rs`), FNV-1a
//!   (`net_math_tools.rs`), radix conversion (`dev_calc.rs`), network calls, subprocesses, or
//!   GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe (middle dot `·` separator matching `hash_bit_tools` and
//!     `net_port_fixed_tools`) so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`siphash`, `bcd`, `luhn`) never
//!     hijack desktop app search.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_BCD_INPUT_BYTES: usize = 64;
const MAX_BCD_DIGITS: usize = 16;
const MAX_BCD_DECIMAL: u64 = 9_999_999_999_999_999;
const MAX_LUHN_INPUT_BYTES: usize = 128;
const MAX_LUHN_DIGITS: usize = 64;

// Canonical SipHash initialization constants: ASCII `"somepseu"`, `"dorandom"`, `"lygenera"`,
// `"tedbytes"` encoded as little-endian 64-bit words.
const SIP_C0: u64 = 0x736F_6D65_7073_6575;
const SIP_C1: u64 = 0x646F_7261_6E64_6F6D;
const SIP_C2: u64 = 0x6C79_6765_6E65_7261;
const SIP_C3: u64 = 0x7465_6462_7974_6573;
const SIP_ZERO_KEY: [u8; 16] = [0u8; 16];

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    u64::from(bytes[offset])
        | (u64::from(bytes[offset + 1]) << 8)
        | (u64::from(bytes[offset + 2]) << 16)
        | (u64::from(bytes[offset + 3]) << 24)
        | (u64::from(bytes[offset + 4]) << 32)
        | (u64::from(bytes[offset + 5]) << 40)
        | (u64::from(bytes[offset + 6]) << 48)
        | (u64::from(bytes[offset + 7]) << 56)
}

#[inline]
fn sip_round(v0: &mut u64, v1: &mut u64, v2: &mut u64, v3: &mut u64) {
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13);
    *v1 ^= *v0;
    *v0 = v0.rotate_left(32);

    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16);
    *v3 ^= *v2;

    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21);
    *v3 ^= *v0;

    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17);
    *v1 ^= *v2;
    *v2 = v2.rotate_left(32);
}

/// Compute parameterized SipHash-`c`-`d` over `bytes` with explicit 128-bit `key`.
pub(super) fn siphash_c_d(bytes: &[u8], key: &[u8; 16], c_rounds: usize, d_rounds: usize) -> u64 {
    let k0 = read_u64_le(key, 0);
    let k1 = read_u64_le(key, 8);

    let mut v0 = k0 ^ SIP_C0;
    let mut v1 = k1 ^ SIP_C1;
    let mut v2 = k0 ^ SIP_C2;
    let mut v3 = k1 ^ SIP_C3;

    let len = bytes.len();
    let mut i = 0usize;
    while i + 8 <= len {
        let m = read_u64_le(bytes, i);
        v3 ^= m;
        for _ in 0..c_rounds {
            sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
        }
        v0 ^= m;
        i += 8;
    }

    // Spec encodes `len mod 256` in the MSB of the final padded 64-bit little-endian word.
    let mut last = u64::from((len & 0xFF) as u8) << 56;
    let rem = len - i;
    for j in 0..rem {
        last |= u64::from(bytes[i + j]) << (j * 8);
    }

    v3 ^= last;
    for _ in 0..c_rounds {
        sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
    }
    v0 ^= last;

    v2 ^= 0xFF;
    for _ in 0..d_rounds {
        sip_round(&mut v0, &mut v1, &mut v2, &mut v3);
    }

    v0 ^ v1 ^ v2 ^ v3
}

/// Compute canonical SipHash-2-4 digest over `bytes` with explicit 128-bit `key`.
pub(super) fn siphash_2_4(bytes: &[u8], key: &[u8; 16]) -> u64 {
    siphash_c_d(bytes, key, 2, 4)
}

/// Compute canonical SipHash-1-3 digest over `bytes` with explicit 128-bit `key`.
pub(super) fn siphash_1_3(bytes: &[u8], key: &[u8; 16]) -> u64 {
    siphash_c_d(bytes, key, 1, 3)
}

/// Evaluate `siphash <text>` returning SipHash-2-4 and SipHash-1-3 (`key = 0`) with zero echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_siphash(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let h24 = siphash_2_4(bytes, &SIP_ZERO_KEY);
    let h13 = siphash_1_3(bytes, &SIP_ZERO_KEY);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{h24:016X}"),
        subtitle: format!(
            "SipHash-2-4 0x{h24:016X} · SipHash-1-3 0x{h13:016X} · key 0 · {byte_len} B"
        ),
        color: None,
    })
}

/// Encode a decimal integer (`0..=9_999_999_999_999_999`) into packed 8421 BCD (`u64`).
pub(super) fn bcd_encode(mut value: u64) -> Option<u64> {
    if value > MAX_BCD_DECIMAL {
        return None;
    }
    let mut packed: u64 = 0;
    let mut shift: u32 = 0;
    while value > 0 {
        let digit = value % 10;
        packed |= digit << shift;
        value /= 10;
        shift += 4;
    }
    Some(packed)
}

/// Decode packed 8421 BCD (`u64`) into decimal, returning `None` if any nibble is in `0xA..=0xF`.
pub(super) fn bcd_decode(packed: u64) -> Option<u64> {
    let mut value: u64 = 0;
    let mut mult: u64 = 1;
    for i in 0..MAX_BCD_DIGITS {
        let nibble = (packed >> (i * 4)) & 0x0F;
        if nibble > 9 {
            return None;
        }
        value = value.checked_add(nibble.checked_mul(mult)?)?;
        if i + 1 < MAX_BCD_DIGITS {
            mult = mult.checked_mul(10)?;
        }
    }
    Some(value)
}

/// Format packed BCD hex padded to an even nibble count (minimum 1 byte / 2 hex digits).
fn format_bcd_hex(packed: u64) -> (String, usize) {
    let raw_len = format!("{packed:X}").len();
    let width = if raw_len % 2 == 1 {
        raw_len + 1
    } else {
        raw_len
    };
    (format!("0x{packed:0width$X}"), width / 2)
}

/// Evaluate `bcd <u64 | 0xHEX>` as a bidirectional packed 8421 BCD converter.
pub(in crate::apps_and_store::omniray_dev) fn eval_bcd(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_BCD_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
        let mut clean = String::with_capacity(hex_part.len());
        for b in hex_part.bytes() {
            if b == b'_' {
                continue;
            }
            if !b.is_ascii_hexdigit() {
                return None;
            }
            clean.push(char::from(b));
        }
        if clean.is_empty() || clean.len() > MAX_BCD_DIGITS {
            return None;
        }
        let packed = u64::from_str_radix(&clean, 16).ok()?;
        let dec = bcd_decode(packed)?;
        let (hex_str, byte_len) = format_bcd_hex(packed);

        Some(OmniEvalResult {
            primary_output: format!("{dec}"),
            subtitle: format!("BCD dec · dec {dec} · hex {hex_str} · {byte_len} B"),
            color: None,
        })
    } else {
        let mut clean = String::with_capacity(arg.len());
        for b in arg.bytes() {
            if b == b'_' {
                continue;
            }
            if !b.is_ascii_digit() {
                return None;
            }
            clean.push(char::from(b));
        }
        if clean.is_empty() || clean.len() > MAX_BCD_DIGITS {
            return None;
        }
        let dec = clean.parse::<u64>().ok()?;
        let packed = bcd_encode(dec)?;
        let (hex_str, byte_len) = format_bcd_hex(packed);

        Some(OmniEvalResult {
            primary_output: hex_str.clone(),
            subtitle: format!("BCD enc · dec {dec} · hex {hex_str} · {byte_len} B"),
            color: None,
        })
    }
}

/// Validate a full digit slice (`0..=9`) according to ISO/IEC 7812 Luhn mod-10 checksum.
pub(super) fn luhn_is_valid(digits: &[u8]) -> bool {
    if digits.is_empty() {
        return false;
    }
    let mut sum: u32 = 0;
    for (idx_from_right, &d) in digits.iter().rev().enumerate() {
        let mut v = u32::from(d);
        if idx_from_right % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

/// Compute the ISO/IEC 7812 Luhn check digit to append to `payload` (`0..=9`).
pub(super) fn luhn_check_digit(payload: &[u8]) -> u8 {
    let mut sum: u32 = 0;
    for (idx_from_right, &d) in payload.iter().rev().enumerate() {
        let mut v = u32::from(d);
        // Once the check digit is appended, payload index 0 from right sits at odd offset 1.
        if idx_from_right % 2 == 0 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    ((10 - (sum % 10)) % 10) as u8
}

/// Evaluate `luhn <digits>` returning `VALID`/`INVALID`, length, `next`, and `expected` digits.
pub(in crate::apps_and_store::omniray_dev) fn eval_luhn(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_LUHN_INPUT_BYTES || has_control_or_bidi(arg) {
        return None;
    }

    let mut digits = Vec::with_capacity(arg.len().min(MAX_LUHN_DIGITS));
    for b in arg.bytes() {
        match b {
            b' ' | b'-' => continue,
            b'0'..=b'9' => {
                if digits.len() >= MAX_LUHN_DIGITS {
                    return None;
                }
                digits.push(b - b'0');
            }
            _ => return None,
        }
    }
    if digits.is_empty() {
        return None;
    }

    let valid = luhn_is_valid(&digits);
    let status = if valid { "VALID" } else { "INVALID" };
    let len = digits.len();
    let next = luhn_check_digit(&digits);
    let expected = luhn_check_digit(&digits[..len - 1]);

    Some(OmniEvalResult {
        primary_output: status.to_string(),
        subtitle: format!(
            "Luhn · {status} · {len} digits · next {next} · expected {expected}"
        ),
        color: None,
    })
}
