//! Balanced-parenthesis scanning and `color-mix(in oklab, ...)` expression evaluation.
//!
//! ## What This Module Owns
//! - Replacing every `color-mix(...)` occurrence in a substituted CSS string with a static color.
//! - Finding matching closing parentheses (shared with `flatten::substitute_css_vars`) and
//!   splitting top-level comma-separated arguments without breaking nested `rgba(...)` calls.
//! - Parsing `<color>`, `<color> <pct>%`, and `<pct>% <color>` components.
//!
//! ## What This Module Does NOT Own
//! - Low-level color token parsing or OKLab math (`color.rs`).
//! - `:root` stripping or `var(--*)` substitution (`flatten.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - Unterminated `color-mix(...)` calls, non-`in oklab` color spaces, and malformed/non-finite
//!   percentage components fail closed with [`CssFlattenError`].

use crate::contrast::Rgb;

use super::CssFlattenError;
use super::color::{mix_oklab_premul, parse_css_color};

/// Find the first byte offset of an ASCII lowercase needle in `haystack` (case-insensitive).
///
/// Only ASCII bytes are compared, so every returned offset lies on a valid UTF-8 char boundary.
pub(super) fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

pub(super) fn resolve_all_color_mixes(css: &str) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = find_ascii_ci(rest, "color-mix(") {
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

pub(super) fn find_matching_paren(s: &str) -> Option<usize> {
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

pub(super) fn parse_color_mix_component(part: &str) -> Option<((Rgb, f64), Option<f64>)> {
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
