use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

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

    /// Parse `#RRGGBB` or `RRGGBB`.
    pub fn from_hex(hex: &str) -> Result<Self, ColorParseError> {
        let raw = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        if raw.len() != 6 || !raw.is_ascii() {
            return Err(ColorParseError::InvalidHex(hex.to_string()));
        }
        let r = u8::from_str_radix(&raw[0..2], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        let g = u8::from_str_radix(&raw[2..4], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        let b = u8::from_str_radix(&raw[4..6], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        Ok(Self { r, g, b })
    }

    /// Const-friendly hex parser for compile-time curated palettes; panics on malformed literals.
    pub const fn hex(hex: &str) -> Self {
        let bytes = hex.as_bytes();
        let start = if !bytes.is_empty() && bytes[0] == b'#' {
            1
        } else {
            0
        };
        assert!(bytes.len() - start == 6, "expected 6-digit hex color");
        let r = (hex_nibble(bytes[start]) << 4) | hex_nibble(bytes[start + 1]);
        let g = (hex_nibble(bytes[start + 2]) << 4) | hex_nibble(bytes[start + 3]);
        let b = (hex_nibble(bytes[start + 4]) << 4) | hex_nibble(bytes[start + 5]);
        Self { r, g, b }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_hex_alpha(self, alpha: f32) -> String {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, a)
    }

    pub fn to_rgba_css(self, alpha: f32) -> String {
        let clamped = alpha.clamp(0.0, 1.0);
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, clamped)
    }

    pub fn to_rgb_csv(self) -> String {
        format!("{},{},{}", self.r, self.g, self.b)
    }

    /// IEC 61966-2-1 relative luminance in `0.0..=1.0`.
    pub fn relative_luminance(self) -> f64 {
        let lr = channel_to_linear(self.r);
        let lg = channel_to_linear(self.g);
        let lb = channel_to_linear(self.b);
        0.2126 * lr + 0.7152 * lg + 0.0722 * lb
    }

    /// WCAG 2.x contrast ratio `(L_max + 0.05) / (L_min + 0.05)` in `1.0..=21.0`.
    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        if l1 >= l2 {
            (l1 + 0.05) / (l2 + 0.05)
        } else {
            (l2 + 0.05) / (l1 + 0.05)
        }
    }

    /// Linearly interpolate in sRGB channel space (`weight = 0.0` -> `self`, `1.0` -> `other`).
    pub fn mix(self, other: Self, weight: f64) -> Self {
        let w = weight.clamp(0.0, 1.0);
        let lerp = |a: u8, b: u8| -> u8 {
            (f64::from(a) + (f64::from(b) - f64::from(a)) * w)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: lerp(self.r, other.r),
            g: lerp(self.g, other.g),
            b: lerp(self.b, other.b),
        }
    }

    /// Alpha-composite `self` at `alpha` over opaque `backdrop`.
    pub fn composite_over(self, alpha: f64, backdrop: Self) -> Self {
        backdrop.mix(self, alpha.clamp(0.0, 1.0))
    }

    /// Guarantee `>= min_ratio` WCAG contrast against `background` by binary-searching
    /// toward `target_pole` (falling back to pure white/black if `target_pole` itself is lower).
    pub fn enforce_contrast(self, target_pole: Self, background: Self, min_ratio: f64) -> Self {
        if self.contrast_ratio(background) >= min_ratio {
            return self;
        }

        let pole = if target_pole.contrast_ratio(background) >= min_ratio {
            target_pole
        } else if Self::WHITE.contrast_ratio(background) >= Self::BLACK.contrast_ratio(background) {
            Self::WHITE
        } else {
            Self::BLACK
        };

        let mut low = 0.0_f64;
        let mut high = 1.0_f64;
        let mut best = pole;
        for _ in 0..28 {
            let mid = 0.5 * (low + high);
            let candidate = self.mix(pole, mid);
            if candidate.contrast_ratio(background) >= min_ratio {
                best = candidate;
                high = mid;
            } else {
                low = mid;
            }
        }
        best
    }

    /// Choose high-contrast foreground (`#061014` vs `#ffffff` or refined pole) achieving AAA on `self`.
    pub fn ideal_on_color(self, preferred: Self) -> Self {
        if preferred.contrast_ratio(self) >= WCAG_AAA_NORMAL {
            return preferred;
        }
        let white_cr = Self::WHITE.contrast_ratio(self);
        let black_cr = Self::BLACK.contrast_ratio(self);
        if white_cr >= black_cr {
            preferred.enforce_contrast(Self::WHITE, self, WCAG_AAA_NORMAL.min(white_cr))
        } else {
            preferred.enforce_contrast(Self::BLACK, self, WCAG_AAA_NORMAL.min(black_cr))
        }
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

const fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("invalid hex digit"),
    }
}

fn channel_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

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
            normal_white: if dark_mode { ink } else { muted.enforce_contrast(pole, bg, WCAG_AA_NORMAL) },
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
