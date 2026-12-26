//! Pure-Rust offline non-cryptographic checksums (`adler`), IEEE-754 binary64 inspector
//! (`ieee64`), and IPv6 prefix mask / hostmask calculator (`mask6`) for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_adler` (`adler <text>`): Simultaneous RFC 1950 Adler-32, DJB2 32-bit, and SDBM 32-bit
//!     digests over UTF-8 bytes. Copy value is `0x{:08X}` (Adler-32); subtitle displays all three
//!     hex digests and the byte count with zero raw-text echo.
//!   - `eval_ieee64` (`ieee64 <f64 | 0x16HEX>`): Bidirectional IEEE-754 double-precision (`f64`)
//!     bit inspector accepting either a decimal/special float (`0.0`, `-0.0`, `1.0`, `-2.5`,
//!     `inf`, `-inf`, `nan`) or a `0x`/`0X` 16-hex-digit pattern (optional `_` separators stripped).
//!     Reports sign (`+`/`-`), raw & unbiased 11-bit exponent, 52-bit mantissa hex (`0x{:013X}`),
//!     and classification (`normal`/`subnormal`/`zero`/`+Inf`/`-Inf`/`NaN`).
//!   - `eval_mask6` (`mask6 </0..=/128 | 0..=128>`): Overflow-safe `u128` IPv6 prefix-length mask
//!     and wildcard hostmask calculator. Copy value is the canonical RFC 5952 netmask; subtitle
//!     shows `/P`, pure-hex RFC 5952 hostmask, `/64` subnet count, and host address count.
//! - **Explicitly does NOT own**: IEEE-754 `f32` inspection (`dev_formats.rs`), CRC-32/SHA-512
//!   (`crypto_text_tools.rs`), CRC-16/endianness (`binary_proto_tools.rs`), FNV-1a and IPv6 CIDR
//!   address calculation (`net_math_tools.rs`), IPv4 netmask (`dev_calc.rs`), network calls,
//!   subprocesses, or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, zero new Cargo dependencies.
//!   - Rejects empty, oversized, control, and canonical 17 Unicode Bidi/BOM/ZWSP format chars via
//!     `crate::text_sanitize::is_bidi_or_invisible_format`.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`adler`, `ieee64`, `mask6`) never
//!     hijack desktop app search.

use std::net::Ipv6Addr;

use super::sys_codec_tools::format_rfc5952;
use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;
use crate::text_sanitize::is_bidi_or_invisible_format;

const ADLER_MOD: u32 = 65_521;
const DJB2_SEED: u32 = 5_381;
const MAX_IEEE64_INPUT_BYTES: usize = 128;
const MAX_MASK6_INPUT_BYTES: usize = 16;

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

/// Compute RFC 1950 Adler-32 checksum over `bytes`.
///
/// Because `a` and `b` are reduced modulo `65521` after each byte, `a + byte <= 65775` and
/// `b + a <= 131040`, so intermediate sums never overflow `u32`.
pub(super) fn adler32(bytes: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in bytes {
        a = (a + u32::from(byte)) % ADLER_MOD;
        b = (b + a) % ADLER_MOD;
    }
    (b << 16) | a
}

/// Compute 32-bit DJB2 digest (`h = 5381; h = h * 33 + b`).
pub(super) fn djb2_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = DJB2_SEED;
    for &byte in bytes {
        h = h.wrapping_mul(33).wrapping_add(u32::from(byte));
    }
    h
}

/// Compute 32-bit SDBM digest (`h = b + (h << 6) + (h << 16) - h`).
pub(super) fn sdbm_32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0;
    for &byte in bytes {
        h = u32::from(byte)
            .wrapping_add(h << 6)
            .wrapping_add(h << 16)
            .wrapping_sub(h);
    }
    h
}

/// Evaluate `adler <text>` returning Adler-32, DJB2, and SDBM 32-bit digests with zero raw echo.
pub(in crate::apps_and_store::omniray_dev) fn eval_adler(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.trim().is_empty()
        || arg.len() > MAX_DEV_INPUT_BYTES
        || has_control_or_bidi(arg)
    {
        return None;
    }

    let bytes = arg.as_bytes();
    let adler = adler32(bytes);
    let djb2 = djb2_32(bytes);
    let sdbm = sdbm_32(bytes);
    let byte_len = bytes.len();

    Some(OmniEvalResult {
        primary_output: format!("0x{adler:08X}"),
        subtitle: format!(
            "Adler-32 0x{adler:08X} · DJB2 0x{djb2:08X} · SDBM 0x{sdbm:08X} · {byte_len} B"
        ),
        color: None,
    })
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

fn parse_hex_u64_exact_16(hex_part: &str) -> Option<u64> {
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
    if digits.len() != 16 {
        return None;
    }
    u64::from_str_radix(&digits, 16).ok()
}

/// Evaluate `ieee64 <f64 | 0x16HEX>` as a bidirectional IEEE-754 binary64 bit inspector.
pub(in crate::apps_and_store::omniray_dev) fn eval_ieee64(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_IEEE64_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let (bits, is_hex_input) =
        if let Some(hex_part) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
            (parse_hex_u64_exact_16(hex_part)?, true)
        } else {
            let val = arg.parse::<f64>().ok()?;
            (val.to_bits(), false)
        };

    let sign_bit = (bits >> 63) & 1;
    let sign_char = if sign_bit == 1 { '-' } else { '+' };
    // Masked to 11 bits (`0..=2047`), so narrowing to `u16` is lossless.
    let exp_raw = ((bits >> 52) & 0x07FF) as u16;
    let mantissa = bits & 0x000F_FFFF_FFFF_FFFF;

    let (class, unbiased_str) = if exp_raw == 0x07FF {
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
            ("subnormal", "-1022".to_string())
        }
    } else {
        let unbiased = i32::from(exp_raw) - 1023;
        ("normal", unbiased.to_string())
    };

    let raw_hex = format!("0x{bits:016X}");
    let primary_output = if is_hex_input {
        format_f64_clean(f64::from_bits(bits))
    } else {
        raw_hex.clone()
    };

    Some(OmniEvalResult {
        primary_output,
        subtitle: format!(
            "IEEE-754 f64 · {class} · sign {sign_char} · exp {exp_raw} (unbiased {unbiased_str}) · mant 0x{mantissa:013X} · {raw_hex}"
        ),
        color: None,
    })
}

fn format_mask_rfc5952(v6: Ipv6Addr) -> String {
    // Keep `/80` hostmask in pure hex (`::ffff:ffff:ffff`) instead of IPv4-mapped notation
    // (`::ffff:255.255.255.255`), while reusing `format_rfc5952` for all other bitmasks.
    if v6.to_ipv4_mapped().is_some() {
        let segs = v6.segments();
        return format!("::{:x}:{:x}:{:x}", segs[5], segs[6], segs[7]);
    }
    format_rfc5952(v6)
}

fn format_subnet64_count(prefix: u8) -> String {
    if prefix > 64 {
        return "< 1 (/64)".to_string();
    }
    let exp = 64 - u32::from(prefix);
    if exp == 0 {
        "1".to_string()
    } else if exp <= 32 {
        format!("{} (2^{exp})", 1u64 << exp)
    } else {
        format!("2^{exp}")
    }
}

fn format_host_count(prefix: u8) -> String {
    let host_bits = 128 - u32::from(prefix);
    if host_bits == 0 {
        "1".to_string()
    } else if host_bits <= 32 {
        format!("{} (2^{host_bits})", 1u128 << host_bits)
    } else {
        format!("2^{host_bits}")
    }
}

/// Evaluate `mask6 </0..=/128 | 0..=128>` returning canonical RFC 5952 netmask, hostmask,
/// `/64` subnet count, and host address count.
pub(in crate::apps_and_store::omniray_dev) fn eval_mask6(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty()
        || arg.len() > MAX_MASK6_INPUT_BYTES
        || has_control_or_bidi(arg)
        || arg.chars().any(char::is_whitespace)
    {
        return None;
    }

    let digits = arg.strip_prefix('/').unwrap_or(arg);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = digits.parse::<u8>().ok()?;
    if prefix > 128 {
        return None;
    }

    // Guard `prefix == 0` so the left shift count never equals the 128-bit width.
    let mask: u128 = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - u32::from(prefix))
    };
    let netmask = format_mask_rfc5952(Ipv6Addr::from(mask));
    let hostmask = format_mask_rfc5952(Ipv6Addr::from(!mask));
    let subnets = format_subnet64_count(prefix);
    let hosts = format_host_count(prefix);

    Some(OmniEvalResult {
        primary_output: netmask,
        subtitle: format!(
            "IPv6 /{prefix} · hostmask {hostmask} · /64 subnets: {subnets} · hosts: {hosts}"
        ),
        color: None,
    })
}
