//! Unit tests for `crate::state` calendar math, `SecretBytes` redaction, and theme resolution.
//!
//! - **What this file owns**: Verbatim tests migrated from the former `state.rs` monolith.
//! - **Explicitly does NOT touch**: Pure logic only; never initializes GTK or touches host files.

use niridesk_design::{
    CornerProfile, EyeCareMode, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, find_preset,
};
use niridesk_sys::UserDesktopState;

use super::*;

#[test]
fn calendar_grid_day_stepping_and_archetype_cycle_are_exact() {
    assert_eq!(iso_weekday(2026, 12, 7), 1);
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2026, 2), 28);
    assert_eq!(step_calendar_day(2026, 12, 1, -1), (2026, 11, 30));
    assert_eq!(step_calendar_day(2026, 12, 31, 1), (2027, 1, 1));

    let grid = build_month_calendar_grid(2026, 12);
    assert_eq!(grid.len(), 42);
    let in_month_count = grid.iter().filter(|c| c.in_current_month).count();
    assert_eq!(in_month_count, 31);

    let p1 = next_archetype_preset_id(CornerProfile::ArchitecturalCrisp);
    let prof1 = find_preset(p1).unwrap().corner_profile;
    assert_eq!(prof1, CornerProfile::SoftTactile);

    let p2 = next_archetype_preset_id(prof1);
    let prof2 = find_preset(p2).unwrap().corner_profile;
    assert_eq!(prof2, CornerProfile::TechnicalChamfer);

    let p3 = next_archetype_preset_id(prof2);
    let prof3 = find_preset(p3).unwrap().corner_profile;
    assert_eq!(prof3, CornerProfile::ArchitecturalCrisp);
}

#[test]
fn secret_bytes_redacts_debug_output_and_extracts_cleanly() {
    let secret = SecretBytes::new(b"hunter2-super-secret".to_vec());
    let dbg_str = format!("{secret:?}");
    assert!(!dbg_str.contains("hunter2"));
    assert!(dbg_str.contains("REDACTED"));
    assert!(dbg_str.contains("20 bytes"));

    let cmd = BackendCommand::AuthenticatePolkit {
        username: "niridesk".to_string(),
        cookie: "cookie-1".to_string(),
        password: secret.clone(),
    };
    let cmd_dbg = format!("{cmd:?}");
    assert!(!cmd_dbg.contains("hunter2"));
    assert!(cmd_dbg.contains("REDACTED"));

    let extracted = secret.into_vec();
    assert_eq!(extracted, b"hunter2-super-secret");
}

#[test]
fn resolve_initial_theme_preserves_corner_profile_font_scale_and_icon_theme() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "niridesk_architectural".to_string();
    user_state.appearance.color_mode = "dark".to_string();
    user_state.appearance.eye_care = "standard".to_string();
    user_state.appearance.corner_profile = Some("soft_tactile".to_string());
    user_state.appearance.font_scale = 1.15;
    user_state.appearance.reduced_motion = true;
    user_state.appearance.icon_theme = Some("Tela-dark".to_string());
    user_state.appearance.opacity = 0.95;
    user_state.appearance.custom_opacity = Some(false);

    let resolved = resolve_initial_theme(&user_state);
    assert_eq!(resolved.preset_id, "niridesk_architectural");
    assert_eq!(resolved.corner_profile, CornerProfile::SoftTactile);
    assert!((resolved.font_scale - 1.15).abs() < 1e-4);
    assert!(resolved.reduced_motion);
    assert_eq!(resolved.opacity_override, None);
    assert_eq!(resolved.effective_icon_theme(), "Tela-dark");
}

#[test]
fn resolve_initial_theme_ignores_legacy_opaque_default_without_flag() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "niridesk_architectural".to_string();
    user_state.appearance.opacity = 1.0;
    user_state.appearance.custom_opacity = None;
    assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

    // Legacy non-default opacity without `custom_opacity` is preserved.
    user_state.appearance.opacity = 0.84;
    assert_eq!(
        resolve_initial_theme(&user_state).opacity_override,
        Some(0.84)
    );

    // Explicit `custom_opacity: Some(false)` overrides even a non-default opacity.
    user_state.appearance.custom_opacity = Some(false);
    assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

    // Explicit `custom_opacity: Some(true)` honors `1.0`.
    user_state.appearance.opacity = 1.0;
    user_state.appearance.custom_opacity = Some(true);
    assert_eq!(
        resolve_initial_theme(&user_state).opacity_override,
        Some(1.0)
    );
}

#[test]
fn dynamic_tuning_clamps_bounds_changes_palette_and_preserves_metadata() {
    assert_eq!(clamp_hue_nudge_deg(None), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(f32::NAN)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(90.0)), MAX_HUE_NUDGE_DEG);
    assert_eq!(clamp_hue_nudge_deg(Some(-90.0)), MIN_HUE_NUDGE_DEG);
    assert_eq!(clamp_chroma_scale(None), 1.0);
    assert_eq!(clamp_chroma_scale(Some(f32::INFINITY)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(3.0)), MAX_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(0.1)), MIN_CHROMA_SCALE);

    let mut base = UserDesktopState::default();
    base.appearance.dynamic_palette_active = true;
    base.appearance.wallpaper_seed = Some("#39c5bb".to_string());
    base.appearance.dynamic_variant = Some("tonal_spot".to_string());
    base.appearance.eye_care = "night_warm".to_string();
    base.appearance.reduced_motion = true;
    base.appearance.opacity = 0.88;
    base.appearance.custom_opacity = Some(true);
    base.appearance.font_scale = 1.15;

    let untuned = resolve_initial_theme(&base);

    let mut tuned = base.clone();
    tuned.appearance.hue_nudge_deg = Some(24.0);
    tuned.appearance.chroma_scale = Some(1.25);
    let resolved_tuned = resolve_initial_theme(&tuned);

    assert_ne!(
        resolved_tuned.roles.accent, untuned.roles.accent,
        "hue_nudge_deg + chroma_scale must change solved accent color"
    );
    assert_eq!(resolved_tuned.eye_care, EyeCareMode::NightWarm);
    assert!(resolved_tuned.reduced_motion);
    assert_eq!(resolved_tuned.opacity_override, Some(0.88));
    assert!((resolved_tuned.font_scale - 1.15).abs() < 1e-4);

    // Extreme out-of-range values clamp identically to MAX bounds.
    let mut max_tuned = base.clone();
    max_tuned.appearance.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG as f32);
    max_tuned.appearance.chroma_scale = Some(MAX_CHROMA_SCALE as f32);
    let mut over_tuned = base;
    over_tuned.appearance.hue_nudge_deg = Some(999.0);
    over_tuned.appearance.chroma_scale = Some(9.0);
    assert_eq!(
        resolve_initial_theme(&over_tuned).roles.accent,
        resolve_initial_theme(&max_tuned).roles.accent
    );
}
