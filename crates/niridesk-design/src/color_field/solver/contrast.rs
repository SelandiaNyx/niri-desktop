//! Constant-hue OKLCH contrast solver, eye-care warm tinting, and ANSI corridor harmonizer.
//!
//! ## Scope & Invariants
//! - [`solve_oklch_contrast`] preserves the requested hue while binary-searching lightness
//!   (and tapering chroma in 10% steps only if necessary) to satisfy WCAG + APCA targets
//!   against every supplied surface, falling back to `pole` only when no chromatic color can.
//! - [`derive_corridor_ansi_slot`] locks all 6 chromatic ANSI slots strictly within `±12°`
//!   of their canonical semantic hues while enforcing WCAG AAA `>= 7.0:1`.
//! - Pure math only; does not construct theme metadata or elevation ladders.

use crate::apca::apca_abs_lc;
use crate::contrast::{AnsiPalette, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::tokens::{ColorMode, EyeCareMode};

/// Solve a constant-hue OKLCH foreground color achieving `>= min_wcag` against every surface in
/// `surfaces` (and pushing gently toward `target_apca` when reachable), falling back cleanly to
/// `pole` only if the chromatic hue cannot physically satisfy the threshold.
pub(super) fn solve_oklch_contrast(
    base_l: f64,
    base_c: f64,
    hue_deg: f64,
    surfaces: &[Rgb],
    dark_mode: bool,
    min_wcag: f64,
    target_apca: f64,
) -> Rgb {
    let pole = if dark_mode { Rgb::WHITE } else { Rgb::BLACK };
    let meets_wcag = |rgb: Rgb| surfaces.iter().all(|&s| rgb.contrast_ratio(s) >= min_wcag);
    let meets_both = |rgb: Rgb| {
        meets_wcag(rgb)
            && surfaces
                .iter()
                .all(|&s| apca_abs_lc(rgb, s) >= target_apca)
    };

    let safe_base_l = if base_l.is_finite() {
        base_l
    } else if dark_mode {
        0.75
    } else {
        0.35
    };
    let safe_base_c = if base_c.is_finite() {
        base_c.max(0.0)
    } else {
        0.0
    };
    let safe_hue_deg = if hue_deg.is_finite() { hue_deg } else { 0.0 };

    let initial = Rgb::from_oklch(safe_base_l, safe_base_c, safe_hue_deg);
    if meets_both(initial) {
        return initial;
    }

    // Try constant-hue lightness binary search first, tapering chroma in 10% steps if needed.
    for step in 0..=8 {
        let c = safe_base_c * (1.0 - f64::from(step) * 0.11).max(0.0);
        let candidate_search = |strict_apca: bool| -> Option<Rgb> {
            let check = |rgb: Rgb| {
                if strict_apca {
                    meets_both(rgb)
                } else {
                    meets_wcag(rgb)
                }
            };
            let extreme_l = if dark_mode { 0.995 } else { 0.005 };
            if !check(Rgb::from_oklch(extreme_l, c, safe_hue_deg)) {
                return None;
            }
            let (mut lo, mut hi) = if dark_mode {
                (safe_base_l.clamp(0.05, 0.99), 0.995)
            } else {
                (0.005, safe_base_l.clamp(0.01, 0.95))
            };
            let mut best = Rgb::from_oklch(extreme_l, c, safe_hue_deg);
            for _ in 0..16 {
                let mid = (lo + hi) * 0.5;
                let probe = Rgb::from_oklch(mid, c, safe_hue_deg);
                if check(probe) {
                    best = probe;
                    if dark_mode {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                } else if dark_mode {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            Some(best)
        };

        if let Some(rgb) = candidate_search(true) {
            return rgb;
        }
        if let Some(rgb) = candidate_search(false) {
            return rgb;
        }
    }

    let mut fallback = initial;
    for &s in surfaces {
        fallback = fallback.enforce_contrast(pole, s, min_wcag);
    }
    fallback
}

/// Harmonize a canonical semantic ANSI hue (`red`/`green`/`yellow`/`blue`/`magenta`/`cyan`)
/// 18% toward the wallpaper seed in OKLab while strictly locking hue within `±12°` of its
/// canonical corridor and guaranteeing WCAG AAA `>= 7.0:1` on `bg` & `surface_high`.
pub(super) fn derive_corridor_ansi_slot(
    canonical_hue_deg: f64,
    seed: Rgb,
    dark_mode: bool,
    bg: Rgb,
    surface_high: Rgb,
    monochrome: bool,
) -> Rgb {
    if monochrome {
        return solve_oklch_contrast(
            if dark_mode { 0.80 } else { 0.34 },
            0.0,
            canonical_hue_deg,
            &[bg, surface_high],
            dark_mode,
            WCAG_AAA_NORMAL,
            75.0,
        );
    }
    let base_l = if dark_mode { 0.74 } else { 0.42 };
    let base_c = if dark_mode { 0.145 } else { 0.155 };
    let canonical = Rgb::from_oklch(base_l, base_c, canonical_hue_deg);
    let harmonized = canonical.mix(seed, 0.18);
    let (hl, hc, hh) = harmonized.to_oklch();

    // Clamp hue drift to strictly `<= ±12°` around canonical corridor.
    let safe_canonical_hue = if canonical_hue_deg.is_finite() {
        canonical_hue_deg
    } else {
        0.0
    };
    let mut delta = (hh - safe_canonical_hue).rem_euclid(360.0);
    if delta > 180.0 {
        delta -= 360.0;
    }
    let safe_delta = if delta.is_finite() {
        delta.clamp(-12.0, 12.0)
    } else {
        0.0
    };
    let locked_h = (safe_canonical_hue + safe_delta).rem_euclid(360.0);
    let locked_c = if hc.is_finite() {
        hc.clamp(0.09, 0.18)
    } else {
        0.09
    };
    let locked_l = if hl.is_finite() {
        hl.clamp(0.20, 0.88)
    } else {
        base_l
    };
    solve_oklch_contrast(
        locked_l,
        locked_c,
        locked_h,
        &[bg, surface_high],
        dark_mode,
        WCAG_AAA_NORMAL,
        75.0,
    )
}

/// Apply subtle mode-aware warm tinting for `EyeCareMode::Comfort` and `EyeCareMode::NightWarm`.
pub(super) fn apply_eye_care_rgb(rgb: Rgb, mode: ColorMode, eye_care: EyeCareMode) -> Rgb {
    match eye_care {
        EyeCareMode::Standard => rgb,
        EyeCareMode::Comfort => {
            let warm = if mode.is_dark() {
                Rgb::hex("#f0dec0")
            } else {
                Rgb::hex("#f7ecd6")
            };
            rgb.mix(warm, if mode.is_dark() { 0.04 } else { 0.05 })
        }
        EyeCareMode::NightWarm => {
            let warm = if mode.is_dark() {
                Rgb::hex("#e8b878")
            } else {
                Rgb::hex("#f3ddb4")
            };
            rgb.mix(warm, if mode.is_dark() { 0.10 } else { 0.11 })
        }
    }
}

/// Inputs required to build the ANSI 16-color terminal palette with protected hue corridors.
pub(super) struct AnsiPaletteInputs {
    pub seed: Rgb,
    pub dark: bool,
    pub ink_pole: Rgb,
    pub surface_sunken: Rgb,
    pub background: Rgb,
    pub surface_high: Rgb,
    pub ink: Rgb,
    pub ink_secondary: Rgb,
    pub ink_muted: Rgb,
    pub monochrome: bool,
}

/// Synthesize the 16-color ANSI palette with the 6 chromatic slots locked within `±12°`
/// canonical corridors and guaranteed WCAG AAA contrast on `background` and `surface_high`.
pub(super) fn derive_ansi_palette(inputs: &AnsiPaletteInputs) -> AnsiPalette {
    let AnsiPaletteInputs {
        seed,
        dark,
        ink_pole,
        surface_sunken,
        background,
        surface_high,
        ink,
        ink_secondary,
        ink_muted,
        monochrome,
    } = *inputs;

    let ansi_red =
        derive_corridor_ansi_slot(27.0, seed, dark, background, surface_high, monochrome);
    let ansi_green =
        derive_corridor_ansi_slot(145.0, seed, dark, background, surface_high, monochrome);
    let ansi_yellow =
        derive_corridor_ansi_slot(92.0, seed, dark, background, surface_high, monochrome);
    let ansi_blue =
        derive_corridor_ansi_slot(258.0, seed, dark, background, surface_high, monochrome);
    let ansi_magenta =
        derive_corridor_ansi_slot(328.0, seed, dark, background, surface_high, monochrome);
    let ansi_cyan =
        derive_corridor_ansi_slot(200.0, seed, dark, background, surface_high, monochrome);

    let brighten = |c: Rgb| {
        c.mix(ink_pole, if dark { 0.16 } else { 0.14 })
            .enforce_contrast(ink_pole, background, WCAG_AAA_NORMAL)
    };
    AnsiPalette {
        normal_black: if dark { surface_sunken } else { ink },
        normal_red: ansi_red,
        normal_green: ansi_green,
        normal_yellow: ansi_yellow,
        normal_blue: ansi_blue,
        normal_magenta: ansi_magenta,
        normal_cyan: ansi_cyan,
        normal_white: if dark { ink } else { background },
        bright_black: ink_muted.enforce_contrast(ink_pole, background, WCAG_AA_NORMAL),
        bright_red: brighten(ansi_red),
        bright_green: brighten(ansi_green),
        bright_yellow: brighten(ansi_yellow),
        bright_blue: brighten(ansi_blue),
        bright_magenta: brighten(ansi_magenta),
        bright_cyan: brighten(ansi_cyan),
        bright_white: if dark {
            Rgb::WHITE
        } else {
            ink_secondary.enforce_contrast(Rgb::BLACK, background, WCAG_AAA_NORMAL)
        },
    }
}
