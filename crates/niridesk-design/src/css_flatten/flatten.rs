//! Top-level GTK 4.12 CSS template flattening (`:root` stripping and `var(--*)` substitution).
//!
//! ## What This Module Owns
//! - [`flatten_gtk4_css`]: strips `:root { ... }` blocks, substitutes `var(--*)` tokens (supporting
//!   balanced-paren fallbacks), and dispatches `color-mix(...)` evaluation to `color_mix`.
//! - [`flatten_niridesk_css`]: convenience wrapper binding [`niridesk_css_tokens`] for a
//!   [`ResolvedTheme`].
//!
//! ## What This Module Does NOT Own
//! - Color token parsing or premultiplied OKLab math (`color.rs`).
//! - `color-mix(...)` parsing and replacement (`color_mix.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - [`flatten_gtk4_css`] fails closed with [`CssFlattenError`] on unterminated `:root` blocks,
//!   unterminated `var(...)` expressions, or unknown tokens without a fallback.
//! - [`flatten_niridesk_css`] asserts no residual GTK 4.16+ tokens in debug builds and falls back
//!   to returning `raw_css` rather than panicking in release builds.

use crate::gtk_css::niridesk_css_tokens;
use crate::tokens::{ResolvedTheme, is_bidi_format_char};

use super::CssFlattenError;
use super::color_mix::{find_ascii_ci, find_matching_paren, resolve_all_color_mixes};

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
                super::find_gtk416_css_tokens(&out).is_empty(),
                "flattened GTK 4.12 CSS still contained GTK 4.16+ tokens: {:?}",
                super::find_gtk416_css_tokens(&out)
            );
            out
        }
        Err(err) => {
            debug_assert!(false, "internal NiriDesk CSS flatten error: {err}");
            raw_css.to_string()
        }
    }
}

fn is_css_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ch == '-'
        || ch == '_'
        || (!ch.is_ascii()
            && !ch.is_whitespace()
            && !ch.is_control()
            && !is_bidi_format_char(ch))
}

fn strip_root_blocks(css: &str) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while !rest.is_empty() {
        let next_comment = rest.find("/*");
        let next_root = find_ascii_ci(rest, ":root");
        match (next_comment, next_root) {
            // Preserve `/* ... */` comments verbatim so `:root` inside a comment is never stripped.
            (Some(c_pos), Some(r_pos)) if c_pos < r_pos => {
                let after_open = &rest[c_pos + 2..];
                if let Some(close_rel) = after_open.find("*/") {
                    let end = c_pos + 2 + close_rel + 2;
                    out.push_str(&rest[..end]);
                    rest = &rest[end..];
                } else {
                    out.push_str(rest);
                    return Ok(out);
                }
            }
            (_, Some(pos)) => {
                let after_root = &rest[pos + ":root".len()..];
                if after_root.chars().next().is_some_and(is_css_ident_char) {
                    out.push_str(&rest[..pos + ":root".len()]);
                    rest = after_root;
                    continue;
                }
                out.push_str(&rest[..pos]);
                let Some(brace_open) = after_root.find('{') else {
                    return Err(CssFlattenError::UnterminatedExpression(":root block"));
                };
                let Some(brace_close) = after_root[brace_open + 1..].find('}') else {
                    return Err(CssFlattenError::UnterminatedExpression(":root block"));
                };
                let next_start = brace_open + 1 + brace_close + 1;
                rest = after_root[next_start..].trim_start_matches(['\r', '\n']);
            }
            _ => {
                out.push_str(rest);
                break;
            }
        }
    }
    Ok(out)
}

fn substitute_css_vars(css: &str, tokens: &[(&str, String)]) -> Result<String, CssFlattenError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = find_ascii_ci(rest, "var(") {
        if rest[..pos]
            .chars()
            .next_back()
            .is_some_and(is_css_ident_char)
        {
            let end_kw = pos + "var(".len();
            out.push_str(&rest[..end_kw]);
            rest = &rest[end_kw..];
            continue;
        }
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
