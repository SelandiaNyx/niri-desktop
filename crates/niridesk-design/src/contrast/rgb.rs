//! sRGB hex serialization, IEC 61966-2-1 transfer/luminance math, and WCAG contrast enforcement.
//!
//! ## What This Module Owns
//! - Runtime (`from_hex`) and compile-time (`hex`) `#RRGGBB` parsing, CSS/CSV formatting, and `Display`.
//! - IEC 61966-2-1 sRGB transfer helpers (`channel_to_linear`, `linear_to_channel`) shared with
//!   `color_space.rs`, plus `relative_luminance`, `contrast_ratio`, `enforce_contrast`, and
//!   `ideal_on_color`.
//!
//! ## What This Module Does NOT Own
//! - OKLab/OKLCH conversions or alpha compositing (`color_space.rs`), ANSI synthesis (`ansi.rs`),
//!   or APCA `0.0.98G-4g` lightness contrast (`crate::apca`).
//!
//! ## Invariants
//! - Non-finite alpha values in `to_hex_alpha` and `to_rgba_css` sanitize to `0.0` and clamp to
//!   `0.0..=1.0`.
//! - `from_hex` never panics; only the `const fn hex` literal constructor asserts valid 6-digit hex.

use std::fmt;

use super::{ColorParseError, Rgb, WCAG_AAA_NORMAL};

impl Rgb {
    /// Parse `#RRGGBB` or `RRGGBB`.
    pub fn from_hex(hex: &str) -> Result<Self, ColorParseError> {
        let raw = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        // Require ASCII hex digits up front: `u8::from_str_radix` accepts a leading `+` (e.g. `"+1+2+3"`).
        if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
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
        let safe_alpha = if alpha.is_finite() { alpha } else { 0.0 };
        let a = (safe_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, a)
    }

    pub fn to_rgba_css(self, alpha: f32) -> String {
        let safe_alpha = if alpha.is_finite() { alpha } else { 0.0 };
        let clamped = safe_alpha.clamp(0.0, 1.0);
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

/// IEC 61966-2-1 sRGB channel decode to linear light in `0.0..=1.0`.
pub(super) fn channel_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// IEC 61966-2-1 linear light encode to clamped 8-bit sRGB channel.
pub(super) fn linear_to_channel(linear: f64) -> u8 {
    if linear.is_nan() {
        return 0;
    }
    let c = linear.clamp(0.0, 1.0);
    let srgb = if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}
