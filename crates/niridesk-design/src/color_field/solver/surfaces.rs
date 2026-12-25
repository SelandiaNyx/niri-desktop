//! Perceptually monotonic 6-tier elevation surface ladder and glass opacity clamping.
//!
//! ## Scope & Invariants
//! - Builds `surface_sunken < background < surface_low < surface_card < surface_high < surface_highest`
//!   in OKLCH, applies `EyeCareMode` tinting, and enforces strict ascending relative luminance
//!   even under strong warm tinting (`NightWarm`).
//! - Sanitizes user `opacity_override` values (ignoring non-finite inputs) and computes the
//!   worst-case composited glass card backing for downstream WCAG/APCA ink checks.

use super::contrast::apply_eye_care_rgb;
use crate::color_field::variants::DynamicThemeRequest;
use crate::contrast::Rgb;
use crate::tokens::{ElevationTokens, MAX_OPACITY_OVERRIDE, MIN_OPACITY_OVERRIDE};

/// Resolved 6-tier opaque surface ladder, adjusted glass elevation tokens, and worst-case
/// translucent glass backing used to verify ink legibility.
pub(super) struct ElevationLadder {
    pub surface_sunken: Rgb,
    pub background: Rgb,
    pub surface_low: Rgb,
    pub surface_card: Rgb,
    pub surface_high: Rgb,
    pub surface_highest: Rgb,
    pub elevation: ElevationTokens,
    pub sanitized_opacity: Option<f32>,
    pub worst_glass_card: Rgb,
}

impl ElevationLadder {
    /// Return all 6 opaque elevation tiers together with the worst-case glass card backing.
    pub(super) const fn all_opaque_and_glass(&self) -> [Rgb; 7] {
        [
            self.surface_sunken,
            self.background,
            self.surface_low,
            self.surface_card,
            self.surface_high,
            self.surface_highest,
            self.worst_glass_card,
        ]
    }
}

/// Construct the strictly ascending 6-tier surface ladder and apply sanitized opacity overrides.
pub(super) fn build_elevation_ladder(
    req: &DynamicThemeRequest,
    base_hue: f64,
    surf_c: f64,
    base_elevation: ElevationTokens,
) -> ElevationLadder {
    let dark = req.mode.is_dark();

    // 6-tier perceptually monotonic elevation ladder (`sunken < bg < low < card < high < highest`).
    let raw_tiers = if dark {
        [
            Rgb::from_oklch(0.145, surf_c * 0.90, base_hue),
            Rgb::from_oklch(0.178, surf_c, base_hue),
            Rgb::from_oklch(0.205, surf_c * 1.05, base_hue),
            Rgb::from_oklch(0.232, surf_c * 1.10, base_hue),
            Rgb::from_oklch(0.272, surf_c * 1.12, base_hue),
            Rgb::from_oklch(0.315, surf_c * 1.08, base_hue),
        ]
    } else {
        [
            Rgb::from_oklch(0.870, surf_c * 1.10, base_hue),
            Rgb::from_oklch(0.904, surf_c * 1.00, base_hue),
            Rgb::from_oklch(0.928, surf_c * 0.90, base_hue),
            Rgb::from_oklch(0.952, surf_c * 0.78, base_hue),
            Rgb::from_oklch(0.974, surf_c * 0.55, base_hue),
            Rgb::from_oklch(0.992, surf_c * 0.25, base_hue),
        ]
    };

    let mut tiers = raw_tiers.map(|c| apply_eye_care_rgb(c, req.mode, req.eye_care));
    // Guarantee strict ascending luminance across all 6 tiers even under NightWarm eye-care tinting.
    for i in 1..tiers.len() {
        let prev_l = tiers[i - 1].relative_luminance();
        let mut cur = tiers[i];
        let mut guard = 0;
        while cur.relative_luminance() <= prev_l + 0.004 && guard < 12 {
            cur = cur.mix(Rgb::WHITE, 0.14);
            guard += 1;
        }
        tiers[i] = cur;
    }
    let [
        surface_sunken,
        background,
        surface_low,
        surface_card,
        surface_high,
        surface_highest,
    ] = tiers;

    let mut elevation = base_elevation;
    let sanitized_opacity = req
        .opacity_override
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
    if let Some(op) = sanitized_opacity {
        let deck_delta = (base_elevation.deck_opacity - base_elevation.rail_opacity).max(0.0);
        let studio_delta = (base_elevation.studio_opacity - base_elevation.rail_opacity).max(0.0);
        let osd_delta = (base_elevation.osd_opacity - base_elevation.rail_opacity).max(0.0);
        elevation.rail_opacity = op;
        elevation.deck_opacity =
            (op + deck_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.studio_opacity =
            (op + studio_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.osd_opacity = (op + osd_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        elevation.terminal_opacity = op;
    }

    let worst_wallpaper = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let worst_glass_card =
        surface_card.composite_over_srgb(f64::from(elevation.rail_opacity), worst_wallpaper);

    ElevationLadder {
        surface_sunken,
        background,
        surface_low,
        surface_card,
        surface_high,
        surface_highest,
        elevation,
        sanitized_opacity,
        worst_glass_card,
    }
}
