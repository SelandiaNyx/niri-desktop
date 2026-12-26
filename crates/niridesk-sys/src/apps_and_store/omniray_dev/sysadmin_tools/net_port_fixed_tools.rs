//! Pure-Rust offline Fletcher/BSD-16 checksums (`fletcher`), IEEE-754 binary16 half-precision
//! float inspector (`ieee16`), and signed Q16.16 fixed-point converter (`q16`) for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_fletcher` (`fletcher <text>`): Simultaneous Fletcher-16 (mod 255), Fletcher-32
//!     (16-bit little-endian word pairs mod 65535 over zero-padded bytes), and BSD-16 rotating
//!     checksums over UTF-8 bytes. Copy value is `0x{:04X}` (Fletcher-16); subtitle displays all
//!     three hex digests and the byte count with zero raw-text echo.
//!   - `eval_ieee16` (`ieee16 <f16 | 0x4HEX>`): Bidirectional IEEE-754 binary16 (`f16`) bit
//!     inspector with pure-Rust round-to-nearest-ties-to-even conversion (zero external crates).
//!     Accepts decimal/special floats (`0.0`, `-0.0`, `1.0`, `-2.5`, `inf`, `-inf`, `nan`) or a
//!     `0x`/`0X` 4-hex-digit pattern (optional `_` separators stripped). Reports sign (`+`/`-`),
//!     raw & unbiased 5-bit exponent, 10-bit mantissa hex (`0x{:03X}`), and classification.
//!   - `eval_q16` (`q16 <float | 0x8HEX>`): Bidirectional signed Q16.16 fixed-point converter
//!     (`[-32768.0, 32767.9999847412109375]` <-> signed `i32` / `0xXXXXXXXX` hex, optional `_`
//!     separators stripped in hex). Shows exact decoded decimal, raw `i32`, `0xHEX`, and rounding
//!     error with zero raw-text echo. Rejects out-of-range, `NaN`, and `Inf` inputs.
//! - **Explicitly does NOT own**: Port lookups (`ports_and_display.rs`), IEEE-754 `f32` inspection
//!   (`dev_formats.rs`), IEEE-754 `f64`/Adler-32 (`checksum_float_tools.rs`), CRC-16/endianness
//!   (`binary_proto_tools.rs`), network calls, subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero `.chunks_exact()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Subtitles are strictly ASCII-safe (middle dot `·` separator matching `checksum_float_tools`)
//!     so both `UiLocale::ZhCn` and `UiLocale::EnUs` pass single-language purity checks.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`fletcher`, `ieee16`, `q16`) never
//!     hijack desktop app search.

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const MAX_IEEE16_INPUT_BYTES: usize = 64;
const MAX_Q16_INPUT_BYTES: usize = 64;
const Q16_SCALE: f64 = 65_536.0;
const Q16_MIN: f64 = -32_768.0;
// Exact `i32::MAX as f64 / 65536.0` = 32767.9999847412109375.
const Q16_MAX: f64 = (i32::MAX as f64) / Q16_SCALE;
const F16_SUBNORMAL_UNIT: f64 = 1.0 / 16_777_216.0; // Exact 2^-24.

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn parse_hex_exact<const N: usize>(hex_part: &str) -> Option<u32> {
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
    if digits.len() != N {
        return None;
    }
    u32::from_str_radix(&digits, 16).ok()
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

/// Compute Fletcher-16 checksum (modulo 255) over `bytes`.
///
/// Reducing `s1` and `s2` modulo 255 per byte keeps intermediate sums `<= 509`, so `u32` never
/// overflows and the final packed value fits losslessly in `u16`.
pub(super) fn fletcher16(bytes: &[u8]) -> u16 {
    let mut s1: u32 = 0;
    let mut s2: u32 = 0;
    for &byte in bytes {
        s1 = (s1 + u32::from(byte)) % 255;
        s2 = (s2 + s1) % 255;
    }
    ((s2 << 8) | s1) as u16
}

/// Compute Fletcher-32 checksum over little-endian 16-bit word pairs (zero-padded if odd length).
///
/// Reducing modulo 65535 per word keeps intermediate sums `<= 131069` (zero `u32` overflow) and
/// matches Wikipedia canonical vectors (`"abcde"` -> `0xF04FC729`, `"abcdef"` -> `0x56502D2A`).
pub(super) fn fletcher32(bytes: &[u8]) -> u32 {
    let mut s1: u32 = 0;
    let mut s2: u32 = 0;
    let mut i = 0usize;
    while i < bytes.len() {
        let lo = u32::from(bytes[i]);
        let hi = if i + 1 < bytes.len() {
            u32::from(bytes[i + 1])
        } else {
            0
        };
        let word = lo | (hi << 8);
        s1 = (s1 + word) % 65_535;
        s2 = (s2 + s1) % 65_535;
        i += 2;
    }
    (s2 << 16) | s1
}

/// Compute BSD 16-bit rotating checksum (`sum` default algorithm) over `bytes`.
pub(super) fn bsd16(bytes: &[u8]) -> u16 {
    let mut c: u16 = 0;
    for &byte in bytes {
        c = c.rotate_right(1).wrapping_add(u16::from(byte));
    }
    c
}

/// Evaluate `fletcher <text>` returning Fletcher-16, Fletcher-32, and BSD-16 digests without echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_fletcher(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let f16 = fletcher16(bytes);
    let f32_sum = fletcher32(bytes);
    let bsd = bsd16(bytes);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{f16:04X}"),
        subtitle: format!(
            "Fletcher-16 0x{f16:04X} · Fletcher-32 0x{f32_sum:08X} · BSD-16 0x{bsd:04X} · {byte_len} B"
        ),
        color: None,
    })
}

/// Convert IEEE-754 `f64` to binary16 (`u16`) using round-to-nearest-ties-to-even.
pub(super) fn f64_to_f16_bits(val: f64) -> u16 {
    let f64_bits = val.to_bits();
    // Top bit masked to 1 before shifting into bit 15, so narrowing to `u16` is lossless.
    let sign = (((f64_bits >> 63) & 1) as u16) << 15;
    // Masked to 11 bits (`0..=2047`), so narrowing to `i32` is lossless.
    let exp_f64 = ((f64_bits >> 52) & 0x07FF) as i32;
    let mant_f64 = f64_bits & 0x000F_FFFF_FFFF_FFFF;

    if exp_f64 == 0x07FF {
        if mant_f64 == 0 {
            return sign | 0x7C00;
        }
        return 0x7E00; // Canonical quiet NaN.
    }
    if exp_f64 == 0 && mant_f64 == 0 {
        return sign;
    }

    let mut exp16 = (exp_f64 - 1023) + 15;
    if exp16 >= 31 {
        return sign | 0x7C00;
    }

    if exp16 <= 0 {
        // Below half the smallest subnormal (`2^-25`) always ties-to-even down to signed zero.
        if exp16 < -10 {
            return sign;
        }
        let sig = (1u64 << 52) | mant_f64;
        // For `-10 <= exp16 <= 0`, `shift` is in `43..=53`, strictly `< 64`.
        let shift = (42 + (1 - exp16)) as u32;
        let mut quot = sig >> shift;
        let rem = sig & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        if rem > half || (rem == half && (quot & 1) == 1) {
            quot += 1;
        }
        // `quot <= 0x0400`; when it hits `0x0400` it naturally forms smallest normal `exp=1, m=0`.
        return sign | (quot as u16);
    }

    let mut quot = mant_f64 >> 42;
    let rem = mant_f64 & ((1u64 << 42) - 1);
    let half = 1u64 << 41;
    if rem > half || (rem == half && (quot & 1) == 1) {
        quot += 1;
        if quot == 0x0400 {
            quot = 0;
            exp16 += 1;
            if exp16 >= 31 {
                return sign | 0x7C00;
            }
        }
    }
    sign | ((exp16 as u16) << 10) | (quot as u16)
}

/// Losslessly widen IEEE-754 binary16 (`u16`) bits to `f64`.
pub(super) fn f16_bits_to_f64(bits: u16) -> f64 {
    let sign_bit = u64::from((bits >> 15) & 1);
    let exp_raw = (bits >> 10) & 0x1F;
    let mant = bits & 0x03FF;

    if exp_raw == 0x1F {
        if mant == 0 {
            return if sign_bit == 1 {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        return f64::from_bits((sign_bit << 63) | 0x7FF8_0000_0000_0000);
    }
    if exp_raw == 0 {
        if mant == 0 {
            return if sign_bit == 1 { -0.0 } else { 0.0 };
        }
        let mag = f64::from(mant) * F16_SUBNORMAL_UNIT;
        return if sign_bit == 1 { -mag } else { mag };
    }

    let f64_exp = u64::from(exp_raw) + 1008; // (exp_raw - 15) + 1023
    f64::from_bits((sign_bit << 63) | (f64_exp << 52) | (u64::from(mant) << 42))
}

/// Evaluate `ieee16 <f16 | 0x4HEX>` as a bidirectional IEEE-754 binary16 bit inspector.
pub(in crate::apps_and_store::omniray_dev) fn eval_ieee16(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_IEEE16_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (bits, is_hex_input) =
        if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            let raw = parse_hex_exact::<4>(hex_part)?;
            (u16::try_from(raw).ok()?, true)
        } else {
            let val = arg.parse::<f64>().ok()?;
            (f64_to_f16_bits(val), false)
        };

    let sign_bit = (bits >> 15) & 1;
    let sign_char = if sign_bit == 1 { '-' } else { '+' };
    let exp_raw = (bits >> 10) & 0x1F;
    let mantissa = bits & 0x03FF;

    let (class, unbiased_str) = if exp_raw == 0x1F {
        if mantissa == 0 {
            let inf_class = if sign_bit == 1 { "-Inf" } else { "+Inf" };
            (inf_class, "n/a".to_string())
        } else {
            ("NaN", "n/a".to_string())
        }
    } else if exp_raw == 0 {
        if mantissa == 0 {
            ("zero", "n/a".to_string())
        } else {
            ("subnormal", "-14".to_string())
        }
    } else {
        let unbiased = i32::from(exp_raw) - 15;
        ("normal", unbiased.to_string())
    };

    let raw_hex = format!("0x{bits:04X}");
    let primary_output = if is_hex_input {
        format_f64_clean(f16_bits_to_f64(bits))
    } else {
        raw_hex.clone()
    };

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "IEEE-754 f16 · {class} · sign {sign_char} · exp {exp_raw} (unbiased {unbiased_str}) · mant 0x{mantissa:03X} · {raw_hex}"
        ),
        color: None,
    })
}

/// Evaluate `q16 <float | 0x8HEX>` as a bidirectional signed Q16.16 fixed-point converter.
pub(in crate::apps_and_store::omniray_dev) fn eval_q16(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_Q16_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (raw, err, is_hex_input) =
        if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            let u = parse_hex_exact::<8>(hex_part)?;
            (u as i32, 0.0, true)
        } else {
            let val = arg.parse::<f64>().ok()?;
            if !val.is_finite() || !(Q16_MIN..=Q16_MAX).contains(&val) {
                return None;
            }
            let scaled = (val * Q16_SCALE).round();
            if scaled < f64::from(i32::MIN) || scaled > f64::from(i32::MAX) {
                return None;
            }
            // Bounds checked above against `i32::MIN..=i32::MAX`, so the cast cannot saturate.
            let q = scaled as i32;
            let repr = f64::from(q) / Q16_SCALE;
            (q, repr - val, false)
        };

    let raw_u32 = raw as u32;
    let decoded = f64::from(raw) / Q16_SCALE;
    let dec_str = format_f64_clean(decoded);
    let err_str = if err == 0.0 {
        "0".to_string()
    } else {
        format!("{err:+.2e}")
    };
    let raw_hex = format!("0x{raw_u32:08X}");
    let primary_output = if is_hex_input {
        dec_str.clone()
    } else {
        raw_hex
    };

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "Q16.16 · dec {dec_str} · raw {raw} · hex 0x{raw_u32:08X} · err {err_str}"
        ),
        color: None,
    })
}
