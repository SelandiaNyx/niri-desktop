//! Constant-hue OKLCH WCAG AAA + APCA theme solver, ANSI corridor harmonizer, and
//! dual-polarity theme synthesis.
//!
//! ## Submodules
//! - [`contrast`]: Constant-hue OKLCH contrast binary search, `±12°` ANSI corridor
//!   harmonization, eye-care warm tinting, and 16-color ANSI palette derivation.
//! - [`surfaces`]: Strictly ascending 6-tier elevation ladder, eye-care tinting,
//!   elevation opacity clamping, and worst-case glass surface computation.
//! - [`synthesize`]: Full dynamic [`ResolvedTheme`] assembly across inks, accents,
//!   semantic statuses, hairlines, ANSI slots, and typography scaling.

mod contrast;
mod surfaces;
mod synthesize;

#[cfg(test)]
mod tests;

use super::variants::{
    DynamicThemeRequest, DynamicVariant, MAX_CHROMA_SCALE, MIN_CHROMA_SCALE, nudge_and_scale_seed,
};
use crate::contrast::Rgb;
use crate::tokens::{ColorMode, CornerProfile, EyeCareMode, ResolvedTheme};

/// Synthesize a complete, contrast-verified dynamic [`ResolvedTheme`] from a wallpaper seed color.
pub fn resolve_dynamic_theme(req: &DynamicThemeRequest) -> ResolvedTheme {
    synthesize::resolve_dynamic_theme_inner(req, 1.0)
}

/// Solve a dynamic theme with fine OKLCH hue nudge (`-30.0..=30.0`) and chroma multiplier
/// (`0.50..=1.35`) while strictly preserving the WCAG 2.1 AAA `>= 7.0:1` primary ink invariant.
#[allow(clippy::too_many_arguments)]
pub fn solve_dynamic_theme_tuned(
    seed: Rgb,
    variant: DynamicVariant,
    mode: ColorMode,
    eye_care: EyeCareMode,
    corner: CornerProfile,
    hue_nudge_deg: f64,
    chroma_scale: f64,
    optical_frost_ring: bool,
) -> ResolvedTheme {
    let safe_scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };
    let tuned_seed = nudge_and_scale_seed(seed, hue_nudge_deg, safe_scale);
    let req = DynamicThemeRequest {
        seed: tuned_seed,
        variant,
        mode,
        eye_care,
        corner_profile: corner,
        reduced_motion: false,
        opacity_override: None,
        font_scale: None,
        optical_frost_ring,
    };
    synthesize::resolve_dynamic_theme_inner(&req, safe_scale)
}

/// Resolve BOTH `(dark_theme, light_theme)` from the same [`DynamicThemeRequest`] so dual-polarity
/// cross-app writers (`write_cross_app_themes_pair`) never fall back to a static preset.
pub fn resolve_dynamic_theme_pair(req: &DynamicThemeRequest) -> (ResolvedTheme, ResolvedTheme) {
    let mut dark_req = *req;
    dark_req.mode = ColorMode::Dark;
    let mut light_req = *req;
    light_req.mode = ColorMode::Light;
    (
        resolve_dynamic_theme(&dark_req),
        resolve_dynamic_theme(&light_req),
    )
}
