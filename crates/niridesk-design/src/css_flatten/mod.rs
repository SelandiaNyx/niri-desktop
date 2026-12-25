//! Pure-Rust GTK 4.12 static CSS flattener (`var(--*)`, `:root`, and CSS Color 4 premultiplied
//! OKLab `color-mix(in oklab, ...)`).
//!
//! ## What This Module Owns
//! - [`FORBIDDEN_GTK416_CSS_TOKENS`], [`CssFlattenError`], and static regression detector
//!   [`find_gtk416_css_tokens`] used by unit tests and Studio self-test.
//! - Re-exporting concrete CSS Color 4 parsing/formatting and premultiplied OKLab mixing from
//!   `color` and template flattening entrypoints from `flatten`.
//! - Cohesive submodules:
//!   - `color`: CSS Color 4 token parsing, finite-unit clamping, formatting, and `mix_oklab_premul`.
//!   - `color_mix`: balanced-paren scanning and `color-mix(in oklab, ...)` evaluation/replacement.
//!   - `flatten`: `:root` block stripping, `var(--*)` substitution, and top-level flatteners.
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

mod color;
mod color_mix;
mod flatten;

#[cfg(test)]
mod tests;

pub use color::{format_css_color, mix_oklab_premul, parse_css_color};
pub use flatten::{flatten_gtk4_css, flatten_niridesk_css};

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
