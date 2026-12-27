//! CSS Color 4 token parsing, formatting, and premultiplied-alpha OKLab mixing.
//!
//! ## What This Module Owns
//! - Parsing `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `transparent`, `black`, and
//!   `white` via [`parse_css_color`].
//! - Sanitizing non-finite floats and formatting `(Rgb, alpha)` via [`format_css_color`].
//! - Premultiplied-alpha OKLab interpolation via [`mix_oklab_premul`] per CSS Color Module Level 5.
//!
//! ## What This Module Does NOT Own
//! - `color-mix(...)` expression scanning/parsing (`color_mix.rs`) or template flattening
//!   (`flatten.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - Non-ASCII hex inputs return `None` without panicking on UTF-8 slice boundaries.
//! - Non-finite (`NaN`/`±Inf`) channel, alpha, and weight inputs collapse safely to `None` or
//!   `0.0` without leaking invalid floats into emitted CSS.

use crate::contrast::Rgb;

/// Parse a CSS color token into `(Rgb, alpha)` where `alpha` is clamped to `0.0..=1.0`.
///
/// Supports `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(r, g, b)`, `rgba(r, g, b, a)`, `transparent`,
/// `black`, and `white`.
pub fn parse_css_color(raw: &str) -> Option<(Rgb, f64)> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some((Rgb::BLACK, 0.0));
    }
    if s.eq_ignore_ascii_case("black") {
        return Some((Rgb::BLACK, 1.0));
    }
    if s.eq_ignore_ascii_case("white") {
        return Some((Rgb::WHITE, 1.0));
    }
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
                Some((Rgb::new(r * 17, g * 17, b * 17), 1.0))
            }
            6 => Some((Rgb::from_hex(s).ok()?, 1.0)),
            8 => {
                let rgb = Rgb::from_hex(&s[0..7]).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some((rgb, f64::from(a) / 255.0))
            }
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return None;
        }
        let r = parse_u8_channel(parts[0])?;
        let g = parse_u8_channel(parts[1])?;
        let b = parse_u8_channel(parts[2])?;
        let a = parse_alpha_value(parts[3])?;
        return Some((Rgb::new(r, g, b), a));
    }
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return None;
        }
        let r = parse_u8_channel(parts[0])?;
        let g = parse_u8_channel(parts[1])?;
        let b = parse_u8_channel(parts[2])?;
        return Some((Rgb::new(r, g, b), 1.0));
    }
    None
}

fn parse_u8_channel(s: &str) -> Option<u8> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(((v.clamp(0.0, 100.0) / 100.0) * 255.0).round() as u8)
    } else {
        let v: f64 = s.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(v.clamp(0.0, 255.0).round() as u8)
    }
}

fn parse_alpha_value(s: &str) -> Option<f64> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some((v / 100.0).clamp(0.0, 1.0))
    } else {
        let v: f64 = s.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(v.clamp(0.0, 1.0))
    }
}

/// Clamp a float to `0.0..=1.0`, mapping any non-finite (`NaN`/`±Inf`) value to `0.0`.
#[inline]
fn finite_unit(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Format `(Rgb, alpha)` as `#rrggbb` when effectively opaque, or `rgba(r, g, b, a)` otherwise.
pub fn format_css_color(rgb: Rgb, alpha: f64) -> String {
    let a = finite_unit(alpha);
    if a >= 0.9995 {
        rgb.to_hex()
    } else if a <= 0.0005 {
        "rgba(0, 0, 0, 0.000)".to_string()
    } else {
        rgb.to_rgba_css(a as f32)
    }
}

/// CSS Color 4 premultiplied-alpha OKLab color mixing (`color-mix(in oklab, c1 w1, c2 w2)`).
///
/// Weights `w1` and `w2` are unit fractions (e.g. `0.46` for `46%`). Handles transparent and
/// semi-transparent inputs per CSS Color Module Level 5 §2.2 so mixing an accent with `transparent`
/// scales alpha cleanly without pulling lightness toward black.
pub fn mix_oklab_premul(c1: (Rgb, f64), c2: (Rgb, f64), w1: f64, w2: f64) -> String {
    let p1 = finite_unit(w1);
    let p2 = finite_unit(w2);
    let sum = p1 + p2;
    if sum <= 1e-9 {
        return "rgba(0, 0, 0, 0.000)".to_string();
    }
    let (norm1, norm2, alpha_mult) = if sum < 1.0 {
        (p1 / sum, p2 / sum, sum)
    } else {
        (p1 / sum, p2 / sum, 1.0)
    };

    let a1 = finite_unit(c1.1);
    let a2 = finite_unit(c2.1);
    let premul_denom = a1 * norm1 + a2 * norm2;
    let a_out = premul_denom * alpha_mult;
    if premul_denom <= 1e-9 || a_out <= 0.0005 {
        return "rgba(0, 0, 0, 0.000)".to_string();
    }

    let (l1, ok_a1, ok_b1) = c1.0.to_oklab();
    let (l2, ok_a2, ok_b2) = c2.0.to_oklab();
    let l = (l1 * a1 * norm1 + l2 * a2 * norm2) / premul_denom;
    let ok_a = (ok_a1 * a1 * norm1 + ok_a2 * a2 * norm2) / premul_denom;
    let ok_b = (ok_b1 * a1 * norm1 + ok_b2 * a2 * norm2) / premul_denom;
    let rgb = Rgb::from_oklab(l, ok_a, ok_b);
    format_css_color(rgb, a_out)
}
