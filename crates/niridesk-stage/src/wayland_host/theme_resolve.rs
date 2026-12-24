//! Theme resolution helper for `niridesk-stage` IPC `StageRequest::SetTheme` payloads.
//!
//! Supports static presets, dynamic OKLCH seed hex overrides, and `"dynamic:<variant>:<#hex>"`
//! preset IDs while sanitizing non-finite hue/chroma slider inputs.

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, ResolvedTheme, Rgb,
    find_preset, parse_dynamic_preset_id, resolve_dynamic_theme,
};

/// Resolve a `StageRequest::SetTheme` payload against static presets or dynamic OKLCH seeds.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_stage_theme_request(
    preset_id: &str,
    dark: bool,
    eye_care: Option<&str>,
    corner_profile: Option<&str>,
    reduced_motion: bool,
    opacity_override: Option<f32>,
    optical_frost_ring: bool,
    dynamic_seed_hex: Option<&str>,
    dynamic_variant: Option<&str>,
    hue_nudge_deg: f32,
    chroma_scale: f32,
) -> Result<ResolvedTheme, String> {
    let mode = if dark {
        ColorMode::Dark
    } else {
        ColorMode::Light
    };
    let parsed_eye = match eye_care {
        Some(raw) => EyeCareMode::from_slug(raw)
            .ok_or_else(|| format!("invalid eye_care mode '{raw}'"))?,
        None => EyeCareMode::Comfort,
    };
    let parsed_corner = match corner_profile {
        Some(raw) => Some(
            CornerProfile::from_slug(raw)
                .ok_or_else(|| format!("invalid corner_profile '{raw}'"))?,
        ),
        None => None,
    };
    let parsed_variant = match dynamic_variant {
        Some(raw) => Some(
            DynamicVariant::from_slug(raw)
                .ok_or_else(|| format!("invalid dynamic_variant '{raw}'"))?,
        ),
        None => None,
    };
    let safe_nudge = if hue_nudge_deg.is_finite() {
        f64::from(hue_nudge_deg)
    } else {
        0.0
    };
    let safe_chroma = if chroma_scale.is_finite() {
        f64::from(chroma_scale)
    } else {
        1.0
    };
    let tuned = safe_nudge.abs() >= 1e-6 || (safe_chroma - 1.0).abs() >= 1e-6;

    if let Some(seed_hex) = dynamic_seed_hex {
        let seed = Rgb::from_hex(seed_hex)
            .map_err(|err| format!("invalid dynamic_seed_hex '{seed_hex}': {err}"))?;
        let variant = parsed_variant.unwrap_or(DynamicVariant::TonalSpot);
        let corner = parsed_corner.unwrap_or(CornerProfile::SoftTactile);
        if tuned {
            let mut t = niridesk_design::color_field::solve_dynamic_theme_tuned(
                seed,
                variant,
                mode,
                parsed_eye,
                corner,
                safe_nudge,
                safe_chroma,
                optical_frost_ring,
            );
            t.reduced_motion = reduced_motion;
            t.opacity_override = opacity_override;
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override,
            font_scale: None,
            optical_frost_ring,
        };
        return Ok(resolve_dynamic_theme(&req));
    }

    if let Some((variant, seed)) = parse_dynamic_preset_id(preset_id) {
        let eff_variant = parsed_variant.unwrap_or(variant);
        let corner = parsed_corner.unwrap_or(CornerProfile::SoftTactile);
        if tuned {
            let mut t = niridesk_design::color_field::solve_dynamic_theme_tuned(
                seed,
                eff_variant,
                mode,
                parsed_eye,
                corner,
                safe_nudge,
                safe_chroma,
                optical_frost_ring,
            );
            t.reduced_motion = reduced_motion;
            t.opacity_override = opacity_override;
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant: eff_variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override,
            font_scale: None,
            optical_frost_ring,
        };
        return Ok(resolve_dynamic_theme(&req));
    }

    let preset =
        find_preset(preset_id).ok_or_else(|| format!("unknown theme preset '{preset_id}'"))?;
    let mut theme = preset.resolve_with_overrides(
        mode,
        parsed_eye,
        reduced_motion,
        opacity_override,
        None,
    );
    if let Some(cp) = parsed_corner {
        theme = theme.with_corner_profile(cp);
    }
    theme = theme.with_optical_frost_ring(optical_frost_ring);
    Ok(theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_static_preset_dynamic_seed_dynamic_id_and_sanitizes_non_finite_sliders() {
        let static_t = resolve_stage_theme_request(
            "niridesk_architectural",
            true,
            None,
            None,
            false,
            None,
            true,
            None,
            None,
            0.0,
            1.0,
        )
        .expect("static preset should resolve");
        assert_eq!(static_t.preset_id, "niridesk_architectural");

        let seed_t = resolve_stage_theme_request(
            "ignored",
            true,
            Some("comfort"),
            Some("soft_tactile"),
            true,
            Some(0.85),
            false,
            Some("#39c5bb"),
            Some("tonal_spot"),
            f32::NAN,
            f32::INFINITY,
        )
        .expect("dynamic seed with non-finite sliders should sanitize cleanly");
        assert!(seed_t.reduced_motion);
        assert_eq!(seed_t.opacity_override, Some(0.85));

        let dyn_id_t = resolve_stage_theme_request(
            "dynamic:tonal_spot:#39c5bb",
            false,
            None,
            None,
            false,
            None,
            true,
            None,
            None,
            12.0,
            1.1,
        )
        .expect("dynamic preset ID with tuning should resolve");
        assert_eq!(dyn_id_t.mode, ColorMode::Light);

        assert!(
            resolve_stage_theme_request(
                "nonexistent_preset",
                true,
                None,
                None,
                false,
                None,
                false,
                None,
                None,
                0.0,
                1.0
            )
            .is_err()
        );
        assert!(
            resolve_stage_theme_request(
                "niridesk_architectural",
                true,
                Some("bad_eye_care"),
                None,
                false,
                None,
                false,
                None,
                None,
                0.0,
                1.0
            )
            .is_err()
        );
        assert!(
            resolve_stage_theme_request(
                "niridesk_architectural",
                true,
                None,
                Some("bad_corner"),
                false,
                None,
                false,
                None,
                None,
                0.0,
                1.0
            )
            .is_err()
        );
        assert!(
            resolve_stage_theme_request(
                "niridesk_architectural",
                true,
                None,
                None,
                false,
                None,
                false,
                None,
                Some("bad_variant"),
                0.0,
                1.0
            )
            .is_err()
        );
    }
}
