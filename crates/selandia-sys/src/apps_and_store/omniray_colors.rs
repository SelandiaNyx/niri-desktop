//! CSS color literal/function parser and pure-Rust sRGB / HSL / OKLCH color-space converter
//! for Omni-Ray color swatches.
//!
//! - **What this file owns**: `ColorSwatchInfo`, `#RGB` / `#RRGGBB` / `#RRGGBBAA` hex color parsing
//!   (`parse_hex_color`), `rgb()` / `rgba()` / `hsl()` / `hsla()` CSS function parsing
//!   (`parse_css_color_func`), and sRGB -> HSL / linear sRGB -> OKLab -> OKLCH conversion.
//! - **Explicitly does NOT own**: Arithmetic/unit expression evaluation (`omniray_eval.rs`) or
//!   screen color picking and swatch ring-buffer persistence (`capture.rs`).
//! - **Safety invariants**: Rejects non-ASCII multi-byte payloads before byte slicing in hex
//!   parsing so untrusted UTF-8 strings never panic; validates finite, in-range channel inputs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorSwatchInfo {
    pub hex: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub hsl_summary: String,
    pub oklch_summary: String,
}

/// Parse 3-, 6-, or 8-digit ASCII hex color strings (with optional `_` separators).
pub(super) fn parse_hex_color(hex: &str) -> Option<ColorSwatchInfo> {
    let clean: String = hex.chars().filter(|&c| c != '_').collect();
    // Guard byte indexing below against multi-byte UTF-8 payloads whose byte length happens to be 3/6/8.
    if !clean.is_ascii() {
        return None;
    }
    let (r, g, b, a) = match clean.len() {
        3 => {
            let r = u8::from_str_radix(&clean[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&clean[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&clean[2..3], 16).ok()? * 17;
            (r, g, b, 255)
        }
        6 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            (r, g, b, 255)
        }
        8 => {
            let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
            let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
            let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
            let a = u8::from_str_radix(&clean[6..8], 16).ok()?;
            (r, g, b, a)
        }
        _ => return None,
    };

    Some(build_color_swatch(r, g, b, a))
}

fn build_color_swatch(r: u8, g: u8, b: u8, a: u8) -> ColorSwatchInfo {
    let formatted_hex = if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    };
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let (ok_l, ok_c, ok_h) = rgb_to_oklch(r, g, b);

    ColorSwatchInfo {
        hex: formatted_hex,
        r,
        g,
        b,
        a,
        hsl_summary: format!("HSL({:.0}°, {:.0}%, {:.0}%)", h, s * 100.0, l * 100.0),
        oklch_summary: format!("OKLCH({:.1}%, {:.3}, {:.1}°)", ok_l * 100.0, ok_c, ok_h),
    }
}

fn parse_css_alpha(raw: &str) -> Option<u8> {
    let t = raw.trim();
    let ratio = if let Some(pct) = t.strip_suffix('%') {
        pct.trim().parse::<f64>().ok()? / 100.0
    } else {
        t.parse::<f64>().ok()?
    };
    if !ratio.is_finite() || !(0.0..=1.0).contains(&ratio) {
        return None;
    }
    Some((ratio * 255.0).round() as u8)
}

fn split_css_color_args(inner: &str) -> Vec<&str> {
    let inner = inner.trim();
    if inner.contains(',') {
        inner.split(',').map(str::trim).collect()
    } else {
        inner
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// Parse CSS `rgb(...)`, `rgba(...)`, `hsl(...)`, and `hsla(...)` color functions into a swatch.
pub(super) fn parse_css_color_func(trimmed: &str) -> Option<ColorSwatchInfo> {
    let open = trimmed.find('(')?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let name = trimmed[..open].trim().to_ascii_lowercase();
    let args = split_css_color_args(&trimmed[open + 1..trimmed.len() - 1]);
    match name.as_str() {
        "rgb" | "rgba" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let mut ch = [0_u8; 3];
            for (slot, raw) in ch.iter_mut().zip(args.iter().take(3)) {
                let v = if let Some(pct) = raw.strip_suffix('%') {
                    pct.trim().parse::<f64>().ok()? * 2.55
                } else {
                    raw.parse::<f64>().ok()?
                };
                if !v.is_finite() || !(0.0..=255.0).contains(&v) {
                    return None;
                }
                *slot = v.round() as u8;
            }
            let alpha = if args.len() == 4 {
                parse_css_alpha(args[3])?
            } else {
                255
            };
            Some(build_color_swatch(ch[0], ch[1], ch[2], alpha))
        }
        "hsl" | "hsla" => {
            if args.len() != 3 && args.len() != 4 {
                return None;
            }
            let h_raw = args[0]
                .strip_suffix("deg")
                .unwrap_or(args[0])
                .trim()
                .parse::<f64>()
                .ok()?;
            let s_pct = args[1]
                .strip_suffix('%')
                .unwrap_or(args[1])
                .trim()
                .parse::<f64>()
                .ok()?;
            let l_pct = args[2]
                .strip_suffix('%')
                .unwrap_or(args[2])
                .trim()
                .parse::<f64>()
                .ok()?;
            if !h_raw.is_finite()
                || !s_pct.is_finite()
                || !l_pct.is_finite()
                || !(0.0..=100.0).contains(&s_pct)
                || !(0.0..=100.0).contains(&l_pct)
            {
                return None;
            }
            let alpha = if args.len() == 4 {
                parse_css_alpha(args[3])?
            } else {
                255
            };
            let (r, g, b) = hsl_to_rgb(h_raw, s_pct / 100.0, l_pct / 100.0);
            Some(build_color_swatch(r, g, b, alpha))
        }
        _ => None,
    }
}

fn hsl_to_rgb(h_deg: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= 1e-9 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f64| -> f64 {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (
        (hue2rgb(h + 1.0 / 3.0) * 255.0).round() as u8,
        (hue2rgb(h) * 255.0).round() as u8,
        (hue2rgb(h - 1.0 / 3.0) * 255.0).round() as u8,
    )
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d.abs() < 1e-9 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let mut h = if (max - rf).abs() < 1e-9 {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < 1e-9 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h, s, l)
}

fn srgb_to_linear(c: u8) -> f64 {
    let v = f64::from(c) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert sRGB bytes to perceptual OKLCH `(L in 0..1, chroma, hue degrees 0..360)` via Björn Ottosson's OKLab LMS matrices.
fn rgb_to_oklch(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();

    let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let chroma = ok_a.hypot(ok_b);
    let mut hue = ok_b.atan2(ok_a).to_degrees();
    if hue < 0.0 {
        hue += 360.0;
    }
    (ok_l, chroma, hue)
}
