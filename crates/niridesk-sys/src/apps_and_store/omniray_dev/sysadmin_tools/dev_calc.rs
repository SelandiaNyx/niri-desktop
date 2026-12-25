//! Pure-Rust offline engineering calculators for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_ppi` (`ppi` | `dpi`): Pixel density (PPI), dot pitch (mm), physical W×H (mm & cm),
//!     recommended Wayland scale (`1`..`3` targeting ~120 logical DPI), and logical viewport size.
//!   - `eval_netmask` (`mask` | `netmask`): IPv4 contiguous dotted-quad netmask, CIDR prefix
//!     (`/0`..`/32`), wildcard mask, hex mask (`0x...`), and total/usable hosts (RFC 3021 `/31`).
//!   - `eval_freq` / `eval_period` (`freq` | `period`): Frequency (`Hz`/`kHz`/`MHz`/`GHz`/`BPM`) <->
//!     period (`s`/`ms`/`µs`/`ns`) converter with frame-budget and beats-per-second output.
//!     Bare numeric arguments default to **Hz** for `freq` and **ms** for `period`.
//!   - `eval_base` (`base` | `radix`): Decimal / hex (`0x`) / octal (`0o`) / grouped binary (`0b`)
//!     converter with minimal unsigned width (`u8`..`u64`) and two's-complement signed view.
//! - **Explicitly does NOT own**: General math/unit expressions (`omniray_eval/`), GCD aspect
//!   ratio (`ports_and_display.rs`), CIDR host math (`core_tools.rs`), or GTK4 launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()`/`.expect()`.
//!   - Bounded input lengths and strict `<cmd> <non-empty arg>` dispatch so bare words never
//!     hijack desktop app search.

use std::net::Ipv4Addr;

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_PPI_INPUT_BYTES: usize = 64;
const MAX_MASK_INPUT_BYTES: usize = 32;
const MAX_FREQ_INPUT_BYTES: usize = 48;
// Fits signed 64-bit nibble-grouped binary output (`-0b` + 64 bits + 15 `_` = 82 bytes) for round-tripping.
const MAX_BASE_INPUT_BYTES: usize = 96;
const MAX_DIMENSION_PX: u32 = 32_768;
const MIN_DIAG_INCHES: f64 = 1.0;
const MAX_DIAG_INCHES: f64 = 200.0;
const MM_PER_INCH: f64 = 25.4;
const TARGET_LOGICAL_DPI: f64 = 120.0;
const WAYLAND_SCALES: &[f64] = &[1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
const MAX_NEG_MAG_I64: u64 = (i64::MAX as u64) + 1;

/// Require non-empty ASCII digits with at most one `.` (rejects `NaN`, `inf`, signs, exponents).
fn is_plain_decimal(s: &str) -> bool {
    let (mut seen_dot, mut seen_digit) = (false, false);
    for b in s.bytes() {
        if b.is_ascii_digit() {
            seen_digit = true;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

/// Format a non-negative finite float with up to `decimals` places, stripping trailing zeros.
fn trim_decimal(val: f64, decimals: usize) -> String {
    let mut out = format!("{val:.decimals$}");
    if out.contains('.') {
        while out.ends_with('0') { out.pop(); }
        if out.ends_with('.') { out.pop(); }
    }
    out
}

fn format_val(val: f64) -> String {
    if val >= 1e9 || val < 1e-3 { format!("{val:.3e}") }
    else if val >= 1.0 { trim_decimal(val, 3) }
    else { trim_decimal(val, 6) }
}

fn parse_resolution(raw: &str) -> Option<(u32, u32)> {
    let sep_idx = raw.find(['x', 'X', '×'])?;
    let sep_len = raw[sep_idx..].chars().next()?.len_utf8();
    let w_str = raw[..sep_idx].trim();
    let h_str = raw[sep_idx + sep_len..].trim();
    if w_str.is_empty()
        || h_str.is_empty()
        || !w_str.bytes().all(|b| b.is_ascii_digit())
        || !h_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (w, h): (u32, u32) = (w_str.parse().ok()?, h_str.parse().ok()?);
    if !(1..=MAX_DIMENSION_PX).contains(&w) || !(1..=MAX_DIMENSION_PX).contains(&h) {
        return None;
    }
    Some((w, h))
}

fn strip_inch_suffix(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(stripped) = s
        .strip_suffix('"')
        .or_else(|| s.strip_suffix('”'))
        .or_else(|| s.strip_suffix('″'))
    {
        return stripped.trim_end();
    }
    for suffix in ["inches", "inch", "in"] {
        if s.len() >= suffix.len() {
            let split = s.len() - suffix.len();
            if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix) {
                return s[..split].trim_end();
            }
        }
    }
    s
}

/// Evaluate `ppi <WxH> <diag>` / `dpi <WxH> <diag>` (e.g. `ppi 3840x2160 27"`).
pub(in crate::apps_and_store::omniray_dev) fn eval_ppi(arg: &str) -> Option<OmniEvalResult> {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PPI_INPUT_BYTES {
        return None;
    }

    let mut parts = trimmed.split_whitespace();
    let res_tok = parts.next()?;
    let diag_tok = parts.next()?;
    let diag_str = match parts.next() {
        Some(unit_tok) => {
            let unit_ok = matches!(unit_tok.to_ascii_lowercase().as_str(), "in" | "inch" | "inches");
            if parts.next().is_some() || !unit_ok {
                return None;
            }
            diag_tok
        }
        None => strip_inch_suffix(diag_tok),
    };

    let (w, h) = parse_resolution(res_tok)?;
    if !is_plain_decimal(diag_str) {
        return None;
    }
    let diag_in: f64 = diag_str.parse().ok()?;
    if !diag_in.is_finite() || !(MIN_DIAG_INCHES..=MAX_DIAG_INCHES).contains(&diag_in) {
        return None;
    }

    let (fw, fh) = (f64::from(w), f64::from(h));
    let ppi = f64::hypot(fw, fh) / diag_in;
    if !ppi.is_finite() || ppi <= 0.0 {
        return None;
    }
    let dot_pitch_mm = MM_PER_INCH / ppi;
    let phys_w_mm = (fw / ppi) * MM_PER_INCH;
    let phys_h_mm = (fh / ppi) * MM_PER_INCH;

    // Pick the Wayland scale factor whose effective logical DPI lands closest to 120 DPI.
    let mut best_scale = WAYLAND_SCALES[0];
    let mut best_diff = (ppi / best_scale - TARGET_LOGICAL_DPI).abs();
    for &cand in &WAYLAND_SCALES[1..] {
        let diff = (ppi / cand - TARGET_LOGICAL_DPI).abs();
        if diff < best_diff {
            best_diff = diff;
            best_scale = cand;
        }
    }

    let scale_label = trim_decimal(best_scale, 2);
    let logical_dpi = ppi / best_scale;
    // `w, h <= 32_768` and `best_scale >= 1.0`, so rounded logical dimensions always fit in `u32`;
    // clamp to `1` so extreme aspect ratios (e.g. `1×32768 1"`) never report a 0-px viewport.
    let log_w = (fw / best_scale).round().max(1.0) as u32;
    let log_h = (fh / best_scale).round().max(1.0) as u32;

    Some(OmniEvalResult {
        primary_output: format!("{ppi:.1} PPI · {scale_label}× scale ({log_w}×{log_h})"),
        subtitle: format!(
            "Pitch {dot_pitch_mm:.3} mm · {phys_w_mm:.1}×{phys_h_mm:.1} mm ({:.1}×{:.1} cm) · ~{logical_dpi:.0} logical DPI",
            phys_w_mm / 10.0,
            phys_h_mm / 10.0
        ),
        color: None,
    })
}

/// True iff `mask` has contiguous leading 1-bits followed by trailing 0-bits (`/0`..`/32`).
///
/// `!mask` equals `2^k - 1` iff `inv & inv.wrapping_add(1) == 0` (exact for `/0` and `/32`).
fn is_contiguous_ipv4_mask(mask: u32) -> bool {
    let inv = !mask;
    inv & inv.wrapping_add(1) == 0
}

/// Evaluate `mask` / `netmask` for dotted-quad, CIDR (`/24` or `24`), or hex (`0xFFFFFF00`).
pub(in crate::apps_and_store::omniray_dev) fn eval_netmask(arg: &str) -> Option<OmniEvalResult> {
    let s = arg.trim();
    if s.is_empty() || s.len() > MAX_MASK_INPUT_BYTES || s.contains(char::is_whitespace) {
        return None;
    }

    let (mask, prefix) = if s.contains('.') {
        let bits = u32::from(s.parse::<Ipv4Addr>().ok()?);
        if !is_contiguous_ipv4_mask(bits) {
            return None;
        }
        (bits, bits.leading_ones() as u8)
    } else if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let bits = u32::from_str_radix(hex, 16).ok()?;
        if !is_contiguous_ipv4_mask(bits) {
            return None;
        }
        (bits, bits.leading_ones() as u8)
    } else {
        let num = s.strip_prefix('/').unwrap_or(s);
        if num.is_empty()
            || !num.bytes().all(|b| b.is_ascii_digit())
            || (num.len() > 1 && num.starts_with('0'))
        {
            return None;
        }
        let pfx: u8 = num.parse().ok()?;
        if pfx > 32 {
            return None;
        }
        (if pfx == 0 { 0 } else { u32::MAX << (32 - pfx) }, pfx)
    };

    let mask_addr = Ipv4Addr::from(mask);
    let wildcard_addr = Ipv4Addr::from(!mask);
    let total = 1u64 << (32 - prefix);
    let usable = match prefix {
        32 => 1,
        31 => 2,
        _ => total.saturating_sub(2),
    };
    let rfc_note = if prefix == 31 { " (RFC 3021)" } else { "" };

    Some(OmniEvalResult {
        primary_output: format!("{mask_addr} (/{prefix})"),
        subtitle: format!(
            "Wildcard {wildcard_addr} · 0x{mask:08X} · Total {total} · Usable {usable}{rfc_note}"
        ),
        color: None,
    })
}

fn split_num_and_unit(raw: &str) -> Option<(f64, &str)> {
    let s = raw.trim();
    if s.is_empty() || s.len() > MAX_FREQ_INPUT_BYTES {
        return None;
    }
    // Split at the first non-ASCII-digit/dot byte; everything before it is strictly ASCII.
    let idx = s
        .bytes()
        .position(|b| !b.is_ascii_digit() && b != b'.')
        .unwrap_or(s.len());
    let (num_str, unit) = (&s[..idx], s[idx..].trim());
    if !is_plain_decimal(num_str) || unit.contains(char::is_whitespace) {
        return None;
    }
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    Some((val, unit))
}

fn format_freq(hz: f64) -> String {
    if hz >= 1e9 { format!("{} GHz", format_val(hz / 1e9)) }
    else if hz >= 1e6 { format!("{} MHz", format_val(hz / 1e6)) }
    else if hz >= 1e3 { format!("{} kHz", format_val(hz / 1e3)) }
    else { format!("{} Hz", format_val(hz)) }
}

fn format_period(secs: f64) -> String {
    if secs >= 1.0 { format!("{} s", format_val(secs)) }
    else if secs >= 1e-3 { format!("{} ms", format_val(secs * 1e3)) }
    else if secs >= 1e-6 { format!("{} µs", format_val(secs * 1e6)) }
    // Cover sub-nanosecond clock periods (e.g. 2 GHz = 0.5 ns) before scientific fallback.
    else if secs >= 1e-12 { format!("{} ns", format_val(secs * 1e9)) }
    else { format!("{secs:.3e} s") }
}

/// Evaluate `freq <value>[Hz|kHz|MHz|GHz|BPM]`. Bare numbers default to **Hz**.
pub(in crate::apps_and_store::omniray_dev) fn eval_freq(arg: &str) -> Option<OmniEvalResult> {
    let (val, unit) = split_num_and_unit(arg)?;
    let (freq_hz, is_bpm) = match unit.to_ascii_lowercase().as_str() {
        "" | "hz" => (val, false),
        "khz" => (val * 1e3, false),
        "mhz" => (val * 1e6, false),
        "ghz" => (val * 1e9, false),
        "bpm" => (val / 60.0, true),
        _ => return None,
    };
    let period_s = 1.0 / freq_hz;
    if !freq_hz.is_finite() || freq_hz <= 0.0 || !period_s.is_finite() || period_s <= 0.0 {
        return None;
    }

    let (hz_str, period_str) = (format_freq(freq_hz), format_period(period_s));
    if is_bpm {
        return Some(OmniEvalResult {
            primary_output: format!("{period_str} · {hz_str}"),
            subtitle: format!("{} BPM · {} beats/s · {} s", format_val(val), format_val(freq_hz), format_val(period_s)),
            color: None,
        });
    }

    let subtitle = if (1e-4..=1.0).contains(&period_s) {
        let (ms, us, bpm) = (format_val(period_s * 1e3), format_val(period_s * 1e6), freq_hz * 60.0);
        if bpm <= 100_000.0 {
            format!("{hz_str} · {ms} ms frame budget · {us} µs · {} BPM", format_val(bpm))
        } else {
            format!("{hz_str} · {ms} ms frame budget · {us} µs")
        }
    } else {
        format!("{hz_str} · {} s period", format_val(period_s))
    };

    Some(OmniEvalResult {
        primary_output: period_str,
        subtitle,
        color: None,
    })
}

/// Evaluate `period <value>[s|ms|µs|us|ns]`. Bare numbers default to **ms**.
pub(in crate::apps_and_store::omniray_dev) fn eval_period(arg: &str) -> Option<OmniEvalResult> {
    let (val, unit) = split_num_and_unit(arg)?;
    // Use Unicode `to_lowercase()` so Greek capital Mu (`Μs`, U+039C) normalizes to `μs`.
    let period_s = match unit.to_lowercase().as_str() {
        "" | "ms" => val * 1e-3,
        "s" | "sec" | "secs" => val,
        "us" | "µs" | "μs" => val * 1e-6,
        "ns" => val * 1e-9,
        _ => return None,
    };
    let freq_hz = 1.0 / period_s;
    if !period_s.is_finite() || period_s <= 0.0 || !freq_hz.is_finite() || freq_hz <= 0.0 {
        return None;
    }

    let (hz_str, period_str) = (format_freq(freq_hz), format_period(period_s));
    let subtitle = if freq_hz <= 20.0 {
        format!("{period_str} · {} ms · {} beats/s · {} BPM", format_val(period_s * 1e3), format_val(freq_hz), format_val(freq_hz * 60.0))
    } else if (1e-4..=1.0).contains(&period_s) {
        format!("{period_str} · {} µs · frame budget", format_val(period_s * 1e6))
    } else {
        format!("{period_str} · {} µs · {} ms", format_val(period_s * 1e6), format_val(period_s * 1e3))
    };

    Some(OmniEvalResult {
        primary_output: hz_str,
        subtitle,
        color: None,
    })
}

/// Format `val` in binary padded to full 4-bit nibbles (minimum `min_bits`) separated by `_`.
fn format_binary_grouped(val: u64, min_bits: usize) -> String {
    let used_bits = if val == 0 {
        1
    } else {
        64 - val.leading_zeros() as usize
    };
    let width = used_bits.max(min_bits).div_ceil(4) * 4;
    let bits = format!("{val:0width$b}");
    let mut out = String::with_capacity(2 + width + width / 4);
    out.push_str("0b");
    for (idx, b) in bits.bytes().enumerate() {
        if idx > 0 && idx.is_multiple_of(4) {
            out.push('_');
        }
        out.push(char::from(b));
    }
    out
}

fn parse_digits_for_radix(raw: &str, radix: u32) -> Option<u64> {
    if raw.is_empty() || raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return None;
    }
    let mut cleaned = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b == b'_' {
            continue;
        }
        let valid = match radix {
            2 => matches!(b, b'0' | b'1'),
            8 => (b'0'..=b'7').contains(&b),
            10 => b.is_ascii_digit(),
            16 => b.is_ascii_hexdigit(),
            _ => false,
        };
        if !valid {
            return None;
        }
        cleaned.push(char::from(b));
    }
    u64::from_str_radix(&cleaned, radix).ok()
}

/// Evaluate `base <num>` / `radix <num>` for decimal, `0x`, `0b`, `0o`, and signed negatives.
pub(in crate::apps_and_store::omniray_dev) fn eval_base(arg: &str) -> Option<OmniEvalResult> {
    let s = arg.trim();
    if s.is_empty() || s.len() > MAX_BASE_INPUT_BYTES || s.contains(char::is_whitespace) {
        return None;
    }

    let (is_neg, unsigned_raw) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else {
        (false, s.strip_prefix('+').unwrap_or(s))
    };

    let (radix, is_dec, digits_raw) =
        if let Some(r) = unsigned_raw.strip_prefix("0x").or_else(|| unsigned_raw.strip_prefix("0X")) {
            (16u32, false, r)
        } else if let Some(r) = unsigned_raw.strip_prefix("0b").or_else(|| unsigned_raw.strip_prefix("0B")) {
            (2u32, false, r)
        } else if let Some(r) = unsigned_raw.strip_prefix("0o").or_else(|| unsigned_raw.strip_prefix("0O")) {
            (8u32, false, r)
        } else {
            (10u32, true, unsigned_raw)
        };

    let mag = parse_digits_for_radix(digits_raw, radix)?;

    if is_neg && mag > 0 {
        if mag > MAX_NEG_MAG_I64 { return None; }
        let sval = mag.wrapping_neg() as i64;
        let (s_w, u_w, twos, min_bits) = if sval >= i64::from(i8::MIN) {
            ("i8", "u8", u64::from((sval as i8) as u8), 8)
        } else if sval >= i64::from(i16::MIN) {
            ("i16", "u16", u64::from((sval as i16) as u16), 16)
        } else if sval >= i64::from(i32::MIN) {
            ("i32", "u32", u64::from((sval as i32) as u32), 32)
        } else {
            ("i64", "u64", sval as u64, 64)
        };
        let bin = format_binary_grouped(twos, min_bits);
        return Some(OmniEvalResult {
            primary_output: format!("{sval} · 0x{twos:X}"),
            subtitle: format!("{s_w} {sval} · HEX 0x{twos:X} · OCT 0o{twos:o} · {bin} · {u_w}={twos}"),
            color: None,
        });
    }

    let (u_w, signed_note) = if mag <= u64::from(u8::MAX) {
        ("u8", if mag >= 0x80 { format!(" · i8={}", (mag as u8) as i8) } else { String::new() })
    } else if mag <= u64::from(u16::MAX) {
        ("u16", if mag >= 0x8000 { format!(" · i16={}", (mag as u16) as i16) } else { String::new() })
    } else if mag <= u64::from(u32::MAX) {
        ("u32", if mag >= 0x8000_0000 { format!(" · i32={}", (mag as u32) as i32) } else { String::new() })
    } else {
        ("u64", if mag >= 0x8000_0000_0000_0000 { format!(" · i64={}", mag as i64) } else { String::new() })
    };

    let bin = format_binary_grouped(mag, 8);
    let primary_output = if is_dec { format!("0x{mag:X} · {mag}") } else { format!("{mag} · 0x{mag:X}") };
    Some(OmniEvalResult {
        primary_output,
        subtitle: format!("DEC {mag} · HEX 0x{mag:X} · OCT 0o{mag:o} · {bin} · {u_w}{signed_note}"),
        color: None,
    })
}
