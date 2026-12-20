//! Public APCA `0.0.98G-4g` perceptual lightness contrast helper (`apca_lc`, `apca_abs_lc`).
//!
//! ## What This Module Owns
//! - Pure-Rust sRGB-to-luminance (`2.4` power curve) and polarity-aware APCA `0.0.98G-4g`
//!   lightness contrast calculation (`Lc` in roughly `-108.0..=+106.0`, positive for dark text on
//!   light background [BoW], negative for light text on dark background [WoB]), including the
//!   near-black soft clamp (`Y < 0.022`).
//!
//! ## What This Module Does NOT Own
//! - Authoritative WCAG 2.1 compliance gates (`contrast.rs` `WCAG_AAA_NORMAL = 7.0` remains the
//!   authoritative compliance threshold across all presets and dynamic themes).
//! - Dynamic color quantization or palette solving (`color_field/`).
//!
//! ## Compliance & Safety Boundaries
//! - Used strictly as an internal perceptual legibility aid and informational readout alongside
//!   WCAG 2.1 AAA ratios; never relaxes a WCAG 2.1 AAA/AA requirement.

use crate::contrast::Rgb;

/// Strong body-text perceptual reference magnitude (`|Lc| >= 90`).
pub const APCA_STRONG_BODY_LC: f64 = 90.0;

/// Standard body-text perceptual reference magnitude (`|Lc| >= 75`).
pub const APCA_BODY_MIN_LC: f64 = 75.0;

/// Subtle / muted / UI-accent perceptual reference magnitude (`|Lc| >= 60`).
pub const APCA_SUBTLE_MIN_LC: f64 = 60.0;

// Public APCA-W3 0.0.98G-4g constants.
const MAIN_TRC: f64 = 2.4;
const S_RCO: f64 = 0.212_672_9;
const S_GCO: f64 = 0.715_152_2;
const S_BCO: f64 = 0.072_175_0;

const BLK_THRS: f64 = 0.022;
const BLK_CLMP: f64 = 1.414;

const NORM_BG: f64 = 0.56;
const NORM_TXT: f64 = 0.57;
const REV_BG: f64 = 0.62;
const REV_TXT: f64 = 0.65;

const SCALE_BOW: f64 = 1.14;
const SCALE_WOB: f64 = 1.14;
const LO_BOW_OFFSET: f64 = 0.027;
const LO_WOB_OFFSET: f64 = 0.027;
const LO_CLIP: f64 = 0.1;
const DELTA_Y_MIN: f64 = 0.0005;

fn apca_luminance(rgb: Rgb) -> f64 {
    let r = (f64::from(rgb.r) / 255.0).powf(MAIN_TRC);
    let g = (f64::from(rgb.g) / 255.0).powf(MAIN_TRC);
    let b = (f64::from(rgb.b) / 255.0).powf(MAIN_TRC);
    let y = S_RCO * r + S_GCO * g + S_BCO * b;
    if y < BLK_THRS {
        y + (BLK_THRS - y).powf(BLK_CLMP)
    } else {
        y
    }
}

/// Compute polarity-aware APCA `0.0.98G-4g` lightness contrast `Lc` for `text` over `bg`.
///
/// Positive values represent dark text on a lighter background (BoW); negative values represent
/// light text on a darker background (WoB).
pub fn apca_lc(text: Rgb, bg: Rgb) -> f64 {
    let y_txt = apca_luminance(text);
    let y_bg = apca_luminance(bg);

    if (y_bg - y_txt).abs() < DELTA_Y_MIN {
        return 0.0;
    }

    if y_bg > y_txt {
        // Dark text on light background (BoW).
        let sapc = (y_bg.powf(NORM_BG) - y_txt.powf(NORM_TXT)) * SCALE_BOW;
        if sapc < LO_CLIP {
            0.0
        } else {
            (sapc - LO_BOW_OFFSET) * 100.0
        }
    } else {
        // Light text on dark background (WoB).
        let sapc = (y_bg.powf(REV_BG) - y_txt.powf(REV_TXT)) * SCALE_WOB;
        if sapc > -LO_CLIP {
            0.0
        } else {
            (sapc + LO_WOB_OFFSET) * 100.0
        }
    }
}

/// Return the unsigned perceptual contrast magnitude `|Lc|` (`0.0..=~108.0`).
pub fn apca_abs_lc(text: Rgb, bg: Rgb) -> f64 {
    apca_lc(text, bg).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apca_reference_polarity_and_bounds() {
        let bow = apca_lc(Rgb::BLACK, Rgb::WHITE);
        let wob = apca_lc(Rgb::WHITE, Rgb::BLACK);
        assert!((104.0..=107.0).contains(&bow), "unexpected BoW Lc={bow}");
        assert!((-109.0..=-106.0).contains(&wob), "unexpected WoB Lc={wob}");
        assert_eq!(apca_lc(Rgb::hex("#445566"), Rgb::hex("#445566")), 0.0);

        // Near-black pair triggers soft-clamp without NaN or inversion.
        let near_blk = apca_lc(Rgb::hex("#050505"), Rgb::hex("#080808"));
        assert!(near_blk.is_finite());
        assert_eq!(near_blk, 0.0);
    }

    #[test]
    fn apca_distinguishes_polarity_for_mid_gray_text() {
        let mid = Rgb::hex("#888888");
        let on_black = apca_abs_lc(mid, Rgb::BLACK);
        let on_white = apca_abs_lc(mid, Rgb::WHITE);
        assert!(on_black > 30.0 && on_white > 50.0);
        assert!((on_black - on_white).abs() > 10.0);
    }
}
