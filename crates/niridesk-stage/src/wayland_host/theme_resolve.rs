//! Theme resolution helper for `niridesk-stage` IPC `StageRequest::SetTheme` payloads.
//!
//! Supports static presets, dynamic OKLCH seed hex overrides, and `"dynamic:<variant>:<#hex>"`
//! preset IDs while sanitizing non-finite slider/opacity inputs and untrusted error tokens.

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode,
    MAX_OPACITY_OVERRIDE, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb, find_preset,
    parse_dynamic_preset_id, resolve_dynamic_theme,
};

/// Maximum Unicode scalar values echoed from untrusted IPC tokens inside error strings.
const MAX_ERROR_TOKEN_CHARS: usize = 64;

/// Sanitize an untrusted IPC string token before echoing it in a response/log error message.
///
/// Strips C0/C1 controls and the canonical 17 Unicode Bidi/BOM/ZWSP format characters, collapsing
/// control whitespace (`\r`, `\n`, `\t`, `\u{0085}`) to ASCII spaces and capping length at
/// [`MAX_ERROR_TOKEN_CHARS`].
pub(super) fn sanitize_error_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_TOKEN_CHARS.saturating_mul(4)));
    let mut count = 0usize;
    let mut pending_space = false;
    for c in raw.chars() {
        let is_bidi = matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        );
        if is_bidi {
            continue;
        }
        if matches!(c, '\r' | '\n' | '\t' | '\u{0085}') || c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        if pending_space {
            if count + 1 >= MAX_ERROR_TOKEN_CHARS {
                out.push('…');
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count + 1 >= MAX_ERROR_TOKEN_CHARS {
            out.push('…');
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Apply `reduced_motion` and a pre-sanitized `opacity_override` to a tuned dynamic theme,
/// preserving positive elevation opacity offsets across glass tiers (matching `niridesk-design`).
fn apply_tuned_overrides(
    theme: &mut ResolvedTheme,
    reduced_motion: bool,
    safe_opacity: Option<f32>,
) {
    theme.reduced_motion = reduced_motion;
    theme.opacity_override = safe_opacity;
    if let Some(op) = safe_opacity {
        let base = theme.elevation;
        let deck_delta = (base.deck_opacity - base.rail_opacity).max(0.0);
        let studio_delta = (base.studio_opacity - base.rail_opacity).max(0.0);
        let osd_delta = (base.osd_opacity - base.rail_opacity).max(0.0);
        theme.elevation.rail_opacity = op;
        theme.elevation.deck_opacity =
            (op + deck_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        theme.elevation.studio_opacity =
            (op + studio_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        theme.elevation.osd_opacity =
            (op + osd_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
        theme.elevation.terminal_opacity = op;
    }
}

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
            .ok_or_else(|| format!("invalid eye_care mode '{}'", sanitize_error_token(raw)))?,
        None => EyeCareMode::Comfort,
    };
    let parsed_corner = match corner_profile {
        Some(raw) => Some(CornerProfile::from_slug(raw).ok_or_else(|| {
            format!("invalid corner_profile '{}'", sanitize_error_token(raw))
        })?),
        None => None,
    };
    let parsed_variant = match dynamic_variant {
        Some(raw) => Some(DynamicVariant::from_slug(raw).ok_or_else(|| {
            format!("invalid dynamic_variant '{}'", sanitize_error_token(raw))
        })?),
        None => None,
    };
    let safe_opacity = opacity_override
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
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
        let seed = Rgb::from_hex(seed_hex).map_err(|err| {
            format!(
                "invalid dynamic_seed_hex '{}': {err}",
                sanitize_error_token(seed_hex)
            )
        })?;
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
            apply_tuned_overrides(&mut t, reduced_motion, safe_opacity);
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override: safe_opacity,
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
            apply_tuned_overrides(&mut t, reduced_motion, safe_opacity);
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant: eff_variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override: safe_opacity,
            font_scale: None,
            optical_frost_ring,
        };
        return Ok(resolve_dynamic_theme(&req));
    }

    let preset = find_preset(preset_id)
        .ok_or_else(|| format!("unknown theme preset '{}'", sanitize_error_token(preset_id)))?;
    let mut theme =
        preset.resolve_with_overrides(mode, parsed_eye, reduced_motion, safe_opacity, None);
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

    #[test]
    fn sanitizes_non_finite_and_out_of_range_opacity_override_on_all_paths() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let static_t = resolve_stage_theme_request(
                "niridesk_architectural",
                true,
                None,
                None,
                false,
                Some(bad),
                false,
                None,
                None,
                0.0,
                1.0,
            )
            .expect("static preset should drop non-finite opacity");
            assert_eq!(static_t.opacity_override, None);

            let tuned_seed = resolve_stage_theme_request(
                "ignored",
                true,
                None,
                None,
                false,
                Some(bad),
                false,
                Some("#39c5bb"),
                None,
                8.0,
                1.1,
            )
            .expect("tuned dynamic seed should drop non-finite opacity");
            assert_eq!(tuned_seed.opacity_override, None);

            let tuned_id = resolve_stage_theme_request(
                "dynamic:tonal_spot:#39c5bb",
                false,
                None,
                None,
                false,
                Some(bad),
                false,
                None,
                None,
                -8.0,
                0.9,
            )
            .expect("tuned dynamic id should drop non-finite opacity");
            assert_eq!(tuned_id.opacity_override, None);
        }

        let low = resolve_stage_theme_request(
            "ignored",
            true,
            None,
            None,
            false,
            Some(0.1),
            false,
            Some("#39c5bb"),
            None,
            10.0,
            1.1,
        )
        .expect("low opacity should clamp");
        assert_eq!(low.opacity_override, Some(MIN_OPACITY_OVERRIDE));
        assert_eq!(low.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
        assert_eq!(low.elevation.terminal_opacity, MIN_OPACITY_OVERRIDE);

        let high = resolve_stage_theme_request(
            "dynamic:tonal_spot:#39c5bb",
            true,
            None,
            None,
            false,
            Some(2.0),
            false,
            None,
            None,
            10.0,
            1.1,
        )
        .expect("high opacity should clamp");
        assert_eq!(high.opacity_override, Some(MAX_OPACITY_OVERRIDE));
        assert_eq!(high.elevation.rail_opacity, MAX_OPACITY_OVERRIDE);
        assert_eq!(high.elevation.studio_opacity, MAX_OPACITY_OVERRIDE);

        let err = resolve_stage_theme_request(
            "bad\u{202E}\u{0007}\nid",
            true,
            None,
            None,
            false,
            None,
            false,
            None,
            None,
            0.0,
            1.0,
        )
        .unwrap_err();
        assert!(!err.contains('\u{202E}'));
        assert!(!err.contains('\u{0007}'));
        assert!(err.contains("bad id"));
    }
}
