//! Pure-Rust GTK 4.12 static CSS flattener (`var(--*)`, `:root`, and CSS Color 4 premultiplied
//! OKLab `color-mix(in oklab, ...)`).
//!
//! ## What This Module Owns
//! - Parsing concrete CSS Color 4 tokens (`#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`,
//!   `transparent`, `black`, `white`).
//! - CSS Color 4 premultiplied-alpha OKLab interpolation (`mix_oklab_premul`) so translucent mixes
//!   such as `color-mix(in oklab, #e05252 46%, transparent)` preserve chromaticity instead of
//!   darkening toward black.
//! - Compiling NiriDesk CSS templates (`niridesk-design`, `niridesk-studio`, `niridesk-capture`)
//!   into a single static GTK 4.12-compatible CSS dialect containing zero `var(--*)`, zero
//!   `color-mix(...)`, zero `:root`, and zero `@media` queries.
//! - Static regression detector [`find_gtk416_css_tokens`] used by unit tests and Studio self-test.
//!
//! ## What This Module Does NOT Own
//! - Theme token computation (`tokens/`, `gtk_css.rs`) or disk writers (`writers/`).
//! - Runtime GTK `CssProvider` loading (zero GTK dependency in `niridesk-design` runtime).
//!
//! ## Safety & Degradation Boundaries
//! - Pure deterministic string/math transformations with zero I/O, zero panics on malformed inputs
//!   in [`flatten_gtk4_css`] (returns [`CssFlattenError`]), and bounded loop guards against malformed
//!   CSS.

use thiserror::Error;

use crate::contrast::Rgb;
use crate::gtk_css::niridesk_css_tokens;
use crate::tokens::ResolvedTheme;

/// CSS syntax tokens introduced in GTK 4.16–4.20 that break GTK 4.12–4.14 (`Ubuntu 24.04` /
/// `Debian 13` / older Arch) `GtkCssProvider` parsers.
pub const FORBIDDEN_GTK416_CSS_TOKENS: [&str; 4] = ["var(--", "color-mix(", ":root", "@media"];

/// Structured error returned when flattening an invalid CSS template.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CssFlattenError {
    #[error("unknown CSS custom property referenced in var(): {0}")]
    UnknownToken(String),
    #[error("unterminated CSS expression: {0}")]
    UnterminatedExpression(&'static str),
    #[error("unsupported or invalid color-mix() expression: {0}")]
    InvalidColorMix(String),
}

/// Scan emitted CSS for any GTK 4.16+ / 4.20+ syntax (`var(--`, `color-mix(`, `:root`, `@media`).
pub fn find_gtk416_css_tokens(css: &str) -> Vec<&'static str> {
    let lower = css.to_ascii_lowercase();
    FORBIDDEN_GTK416_CSS_TOKENS
        .into_iter()
        .filter(|needle| lower.contains(needle))
        .collect()
}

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
        if !hex.is_ascii() {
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

/// Flatten `var(--*)`, `:root { ... }` blocks, and `color-mix(in oklab, ...)` into static GTK 4.12 CSS.
pub fn flatten_gtk4_css(css: &str, tokens: &[(&str, String)]) -> Result<String, CssFlattenError> {
    let without_root = strip_root_blocks(css)?;
    let substituted = substitute_css_vars(&without_root, tokens)?;
    resolve_all_color_mixes(&substituted)
}

/// Convenience wrapper flattening a NiriDesk stylesheet using [`niridesk_css_tokens`] for `theme`.
pub fn flatten_niridesk_css(raw_css: &str, theme: &ResolvedTheme) -> String {
    let tokens = niridesk_css_tokens(theme);
    match flatten_gtk4_css(raw_css, &tokens) {
        Ok(out) => {
            debug_assert!(
                find_gtk416_css_tokens(&out).is_empty(),
                "flattened GTK 4.12 CSS still contained GTK 4.16+ tokens: {:?}",
                find_gtk416_css_tokens(&out)
            );
            out
        }
        Err(err) => {
            debug_assert!(false, "internal NiriDesk CSS flatten error: {err}");
            raw_css.to_string()
        }
    }
}

fn strip_root_blocks(css: &str) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = rest.find(":root") {
        out.push_str(&rest[..pos]);
        let after_root = &rest[pos + ":root".len()..];
        let Some(brace_open) = after_root.find('{') else {
            return Err(CssFlattenError::UnterminatedExpression(":root block"));
        };
        let Some(brace_close) = after_root[brace_open + 1..].find('}') else {
            return Err(CssFlattenError::UnterminatedExpression(":root block"));
        };
        let next_start = brace_open + 1 + brace_close + 1;
        rest = after_root[next_start..].trim_start_matches(['\r', '\n']);
    }
    out.push_str(rest);
    Ok(out)
}

fn substitute_css_vars(css: &str, tokens: &[(&str, String)]) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = rest.find("var(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "var(".len()..];
        let Some(end) = find_matching_paren(after) else {
            return Err(CssFlattenError::UnterminatedExpression("var(...)"));
        };
        let inner = after[..end].trim();
        let (name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner, None),
        };
        if let Some((_, value)) = tokens.iter().find(|(k, _)| *k == name) {
            out.push_str(value);
        } else if let Some(fb) = fallback {
            out.push_str(fb);
        } else {
            return Err(CssFlattenError::UnknownToken(name.to_string()));
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn resolve_all_color_mixes(css: &str) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = rest.find("color-mix(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "color-mix(".len()..];
        let Some(close_idx) = find_matching_paren(after) else {
            return Err(CssFlattenError::UnterminatedExpression("color-mix(...)"));
        };
        let expr = &after[..close_idx];
        let evaluated = evaluate_color_mix(expr)?;
        out.push_str(&evaluated);
        rest = &after[close_idx + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(s[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(s[start..].trim());
    parts
}

fn evaluate_color_mix(expr: &str) -> Result<String, CssFlattenError> {
    let args = split_top_level_commas(expr);
    if args.len() != 3 {
        return Err(CssFlattenError::InvalidColorMix(expr.to_string()));
    }
    let space = args[0].split_whitespace().collect::<Vec<_>>().join(" ");
    if !space.eq_ignore_ascii_case("in oklab") {
        return Err(CssFlattenError::InvalidColorMix(expr.to_string()));
    }

    let (c1, p1_opt) = parse_color_mix_component(args[1])
        .ok_or_else(|| CssFlattenError::InvalidColorMix(expr.to_string()))?;
    let (c2, p2_opt) = parse_color_mix_component(args[2])
        .ok_or_else(|| CssFlattenError::InvalidColorMix(expr.to_string()))?;

    let (w1, w2) = match (p1_opt, p2_opt) {
        (Some(p1), Some(p2)) => (p1, p2),
        (Some(p1), None) => (p1, (1.0 - p1).max(0.0)),
        (None, Some(p2)) => ((1.0 - p2).max(0.0), p2),
        (None, None) => (0.5, 0.5),
    };
    Ok(mix_oklab_premul(c1, c2, w1, w2))
}

fn parse_color_mix_component(part: &str) -> Option<((Rgb, f64), Option<f64>)> {
    let trimmed = part.trim();
    if let Some(color) = parse_css_color(trimmed) {
        return Some((color, None));
    }
    // Check trailing percentage: `<color> <pct>%`
    let last_ws = trimmed.rfind(char::is_whitespace)?;
    let (head, tail) = (trimmed[..last_ws].trim(), trimmed[last_ws..].trim());
    if let Some(pct_str) = tail.strip_suffix('%') {
        let pct: f64 = pct_str.trim().parse().ok()?;
        if !pct.is_finite() {
            return None;
        }
        let color = parse_css_color(head)?;
        return Some((color, Some((pct / 100.0).clamp(0.0, 1.0))));
    }
    // Also support leading percentage: `<pct>% <color>`
    let first_ws = trimmed.find(char::is_whitespace)?;
    let (lead, rest) = (trimmed[..first_ws].trim(), trimmed[first_ws..].trim());
    let pct: f64 = lead.strip_suffix('%')?.trim().parse().ok()?;
    if !pct.is_finite() {
        return None;
    }
    let color = parse_css_color(rest)?;
    Some((color, Some((pct / 100.0).clamp(0.0, 1.0))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premul_oklab_mix_with_transparent_preserves_rgb_and_scales_alpha() {
        let red = Rgb::from_hex("#e05252").unwrap();
        let mixed = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.46, 0.54);
        assert_eq!(mixed, "rgba(224, 82, 82, 0.460)");

        let zero = mix_oklab_premul((red, 1.0), (Rgb::BLACK, 0.0), 0.0, 1.0);
        assert_eq!(zero, "rgba(0, 0, 0, 0.000)");
    }

    #[test]
    fn premul_oklab_mix_with_translucent_border_and_black_matches_spec() {
        let danger = (Rgb::from_hex("#e05252").unwrap(), 1.0);
        let border = parse_css_color("rgba(255, 255, 255, 0.16)").unwrap();
        let mixed = mix_oklab_premul(danger, border, 0.48, 0.52);
        assert!(mixed.starts_with("rgba("), "expected translucent rgba(), got {mixed}");
        let (rgb, a) = parse_css_color(&mixed).unwrap();
        // Combined alpha = 1.0 * 0.48 + 0.16 * 0.52 = 0.5632
        assert!((a - 0.563).abs() < 0.01, "unexpected alpha {a}");
        assert!(rgb.r > rgb.g && rgb.r > rgb.b, "should remain distinctly red: {rgb}");

        let accent = (Rgb::from_hex("#39c5bb").unwrap(), 1.0);
        let shaded = mix_oklab_premul(accent, (Rgb::BLACK, 1.0), 0.82, 0.18);
        assert!(shaded.starts_with('#'), "opaque mix must emit #rrggbb: {shaded}");
        assert_eq!(shaded, accent.0.mix(Rgb::BLACK, 0.18).to_hex());
    }

    #[test]
    fn flatten_resolves_vars_nested_rgba_color_mix_and_strips_root() {
        let tokens = vec![
            ("--nd-accent", "#39c5bb".to_string()),
            ("--nd-border-strong", "rgba(255, 255, 255, 0.16)".to_string()),
        ];
        let input = r#"
:root {
  --nd-accent: #39c5bb;
}
.card {
  border-color: color-mix(in oklab, var(--nd-accent) 48%, var(--nd-border-strong));
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent), inset 0 1px 0 var(--nd-accent);
}
"#;
        let out = flatten_gtk4_css(input, &tokens).expect("flatten succeeds");
        assert!(find_gtk416_css_tokens(&out).is_empty(), "residual tokens: {out}");
        assert!(out.contains("rgba(57, 197, 187, 0.220)"));
        assert!(out.contains("inset 0 1px 0 #39c5bb;"));
    }

    #[test]
    fn flatten_rejects_unknown_token_fail_closed() {
        let err = flatten_gtk4_css(".x { color: var(--nd-does-not-exist); }", &[]).unwrap_err();
        assert_eq!(
            err,
            CssFlattenError::UnknownToken("--nd-does-not-exist".to_string())
        );
    }

    #[test]
    fn parse_css_color_rejects_non_ascii_hex_without_panicking() {
        assert_eq!(parse_css_color("#中"), None);
        assert_eq!(parse_css_color("#你好ab"), None);
    }

    #[test]
    fn substitute_css_vars_handles_nested_parentheses_in_fallback() {
        let out = flatten_gtk4_css(".x { color: var(--missing, rgba(0, 0, 0, 0.5)); }", &[])
            .expect("balanced fallback parses");
        assert_eq!(out, ".x { color: rgba(0, 0, 0, 0.5); }");
    }

    #[test]
    fn format_css_color_sanitizes_nan_and_infinities() {
        let accent = Rgb::hex("#39c5bb");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(format_css_color(accent, bad), "rgba(0, 0, 0, 0.000)");
        }
        assert_eq!(format_css_color(accent, 1.0), "#39c5bb");
        assert_eq!(format_css_color(accent, 0.5), "rgba(57, 197, 187, 0.500)");
    }

    #[test]
    fn mix_oklab_premul_sanitizes_non_finite_weights_and_alphas() {
        let red = Rgb::hex("#e05252");
        let blue = Rgb::hex("#3b82f6");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            // Non-finite weights collapse to 0.0; both non-finite yields transparent black.
            assert_eq!(
                mix_oklab_premul((red, 1.0), (blue, 1.0), bad, bad),
                "rgba(0, 0, 0, 0.000)"
            );
            // Non-finite w1 contributes 0.0 while finite w2=0.5 scales alpha cleanly.
            assert_eq!(
                mix_oklab_premul((red, 1.0), (blue, 1.0), bad, 0.5),
                "rgba(59, 130, 246, 0.500)"
            );
            // Non-finite c1 alpha collapses to 0.0 without leaking NaN/inf.
            let out_a1 = mix_oklab_premul((red, bad), (blue, 1.0), 0.5, 0.5);
            assert_eq!(out_a1, "rgba(59, 130, 246, 0.500)");
            let out_a2 = mix_oklab_premul((red, 1.0), (blue, bad), 0.5, 0.5);
            assert_eq!(out_a2, "rgba(224, 82, 82, 0.500)");
            // Both alphas non-finite collapses cleanly to transparent black.
            assert_eq!(
                mix_oklab_premul((red, bad), (blue, bad), 0.5, 0.5),
                "rgba(0, 0, 0, 0.000)"
            );
        }
    }

    #[test]
    fn parsers_reject_non_finite_floats() {
        assert_eq!(parse_css_color("rgba(255, 0, 0, NaN)"), None);
        assert_eq!(parse_css_color("rgba(NaN, 0, 0, 1)"), None);
        assert_eq!(parse_css_color("rgba(inf, 0, 0, 0.5)"), None);
        assert_eq!(parse_css_color("rgba(100%, 0%, 0%, inf%)"), None);
        assert_eq!(parse_color_mix_component("#ff0000 NaN%"), None);
        assert_eq!(parse_color_mix_component("inf% #0000ff"), None);
        assert_eq!(parse_color_mix_component("#ff0000 -inf%"), None);
    }
}
