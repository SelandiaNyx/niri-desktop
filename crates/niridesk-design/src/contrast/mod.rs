//! WCAG 2.x luminance, contrast enforcement, OKLab/OKLCH color mixing, and 16-color ANSI derivation.
//!
//! ## Submodules
//! - `mod.rs`: Public contrast thresholds (`WCAG_AAA_NORMAL` 7.0:1, `WCAG_AA_NORMAL` 4.5:1,
//!   `WCAG_UI_COMPONENT` 3.0:1), `ColorParseError`, `Rgb` value type, and thin re-exports.
//! - `rgb.rs`: Hex parsing/formatting, `Display`, IEC 61966-2-1 transfer/luminance math,
//!   WCAG 2.x contrast ratio, and binary-search contrast enforcement.
//! - `color_space.rs`: Perceptual OKLab/OKLCH conversions, constant-hue gamut reduction,
//!   `ΔE_oklab`, OKLab mixing, and alpha compositing.
//! - `ansi.rs`: `AnsiPalette`, `AnsiSeed`, and 16-color terminal ANSI palette synthesis.
//! - `tests.rs`: Unit tests covering OKLab mixing, NaN/Inf guards, monotonicity, and alpha clamping.
//!
//! ## What This Module Does NOT Own
//! - Curated presets (`presets/`), role resolution (`tokens/`), APCA lightness contrast (`apca.rs`),
//!   or cross-app file I/O (`writers/`).
//!
//! ## Invariants
//! - Pure, side-effect-free math; zero `unsafe` and zero `.unwrap()`/`.expect()` in production paths.
//! - Invalid hex inputs return `ColorParseError::InvalidHex`, `Rgb::mix` treats `NaN` weights as
//!   `0.0`, and non-finite alpha inputs sanitize to `0.0`.

mod ansi;
mod color_space;
mod rgb;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use self::ansi::{AnsiPalette, AnsiSeed};

/// WCAG 2.1 Level AAA contrast threshold for normal body text (7.0:1).
pub const WCAG_AAA_NORMAL: f64 = 7.0;

/// WCAG 2.1 Level AA normal / Level AAA large text threshold (4.5:1).
pub const WCAG_AA_NORMAL: f64 = 4.5;

/// WCAG 2.1 non-text UI component / active border threshold (3.0:1).
pub const WCAG_UI_COMPONENT: f64 = 3.0;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ColorParseError {
    #[error("invalid hex color '{0}' (expected #RRGGBB)")]
    InvalidHex(String),
}

/// Exact 24-bit sRGB color with IEC 61966-2-1 relative luminance and WCAG contrast math.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}
