//! 16-color WCAG AAA terminal ANSI palette derivation from resolved semantic color roles.
//!
//! ## What This Module Owns
//! - `AnsiPalette`, `AnsiSeed`, and `AnsiPalette::derive`.
//!
//! ## What This Module Does NOT Own
//! - Core sRGB/OKLab math (`rgb.rs`, `color_space.rs`) or terminal config writers (`writers/`).
//! - Dynamic wallpaper corridor ANSI synthesis (`color_field::solver::contrast`).
//!
//! ## Invariants
//! - Chromatic normal and bright slots enforce `>= WCAG_AAA_NORMAL` (`7.0:1`) against `seed.bg`.
//! - `bright_black` enforces `>= 4.6:1` (and light-mode `normal_white` `>= WCAG_AA_NORMAL`) so
//!   comments and muted terminal glyphs stay readable without washing out foreground hierarchy.

use serde::{Deserialize, Serialize};

use super::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};

/// 16-color terminal ANSI palette with WCAG AAA >= 7:1 contrast on terminal `background`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsiPalette {
    pub normal_black: Rgb,
    pub normal_red: Rgb,
    pub normal_green: Rgb,
    pub normal_yellow: Rgb,
    pub normal_blue: Rgb,
    pub normal_magenta: Rgb,
    pub normal_cyan: Rgb,
    pub normal_white: Rgb,
    pub bright_black: Rgb,
    pub bright_red: Rgb,
    pub bright_green: Rgb,
    pub bright_yellow: Rgb,
    pub bright_blue: Rgb,
    pub bright_magenta: Rgb,
    pub bright_cyan: Rgb,
    pub bright_white: Rgb,
}

/// Input color roles used to synthesize a 16-color WCAG AAA terminal ANSI palette.
#[derive(Debug, Clone, Copy)]
pub struct AnsiSeed {
    pub bg: Rgb,
    pub surface_raised: Rgb,
    pub ink: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub secondary: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub dark_mode: bool,
}

impl AnsiPalette {
    pub fn derive(seed: AnsiSeed) -> Self {
        let AnsiSeed {
            bg,
            surface_raised,
            ink,
            muted,
            accent,
            secondary,
            success,
            warning,
            error,
            dark_mode,
        } = seed;
        let pole = if dark_mode { Rgb::WHITE } else { Rgb::BLACK };
        let aaa = |seed: Rgb| seed.enforce_contrast(pole, bg, WCAG_AAA_NORMAL);

        let base_blue = if dark_mode {
            Rgb::hex("#6eb5ff").mix(accent, 0.25)
        } else {
            Rgb::hex("#1d4ed8").mix(accent, 0.20)
        };
        let base_cyan = if dark_mode {
            Rgb::hex("#4de2dc").mix(accent, 0.35)
        } else {
            Rgb::hex("#0e7490").mix(accent, 0.25)
        };
        let base_magenta = if dark_mode {
            Rgb::hex("#e88cff").mix(secondary, 0.35)
        } else {
            Rgb::hex("#9333ea").mix(secondary, 0.25)
        };

        let normal_red = aaa(error);
        let normal_green = aaa(success);
        let normal_yellow = aaa(warning);
        let normal_blue = aaa(base_blue);
        let normal_magenta = aaa(base_magenta);
        let normal_cyan = aaa(base_cyan);

        let boost = |c: Rgb| aaa(c.mix(pole, 0.18));

        Self {
            normal_black: if dark_mode { surface_raised } else { ink },
            normal_red,
            normal_green,
            normal_yellow,
            normal_blue,
            normal_magenta,
            normal_cyan,
            normal_white: if dark_mode {
                ink
            } else {
                muted.enforce_contrast(pole, bg, WCAG_AA_NORMAL)
            },
            bright_black: muted.enforce_contrast(pole, bg, 4.6),
            bright_red: boost(normal_red),
            bright_green: boost(normal_green),
            bright_yellow: boost(normal_yellow),
            bright_blue: boost(normal_blue),
            bright_magenta: boost(normal_magenta),
            bright_cyan: boost(normal_cyan),
            bright_white: if dark_mode { Rgb::WHITE } else { Rgb::BLACK },
        }
    }
}
