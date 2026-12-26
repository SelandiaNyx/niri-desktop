//! Unit tests for `crate::state` calendar math, theme resolution, `ShellModel`, and `events`:
//!
//! - **What this file owns**: Display-free verification of `time_calendar`, `theme_catalog`,
//!   `model`, and `events` redaction/purity/boundary invariants.
//! - **Explicitly does NOT touch**: Pure logic only; never initializes GTK or touches host files.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, Rgb, default_preset, find_preset,
    format_dynamic_preset_id, validate_single_language_copy,
};
use niridesk_ipc::{OsdPayload, PerfMode, UiLocale};
use niridesk_sys::apps_and_store::state_store::WallpaperPlaylistItem;
use niridesk_sys::{NotificationRule, NotificationRuleAction, StateStore, UserDesktopState};

use super::*;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk_state_test_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

#[test]
fn time_calendar_leap_years_and_invalid_month_boundaries() {
    assert_eq!(days_in_month(1900, 2), 28);
    assert_eq!(days_in_month(2000, 2), 29);
    assert_eq!(days_in_month(2100, 2), 28);
    assert_eq!(days_in_month(2400, 2), 29);
    assert_eq!(days_in_month(0, 2), 29);
    assert_eq!(days_in_month(-400, 2), 29);
    assert_eq!(days_in_month(-100, 2), 28);

    let sum_2026: u16 = (1..=12).map(|m| u16::from(days_in_month(2026, m))).sum();
    let sum_2024: u16 = (1..=12).map(|m| u16::from(days_in_month(2024, m))).sum();
    assert_eq!(sum_2026, 365);
    assert_eq!(sum_2024, 366);

    for invalid_m in [0, -1, 13, i32::MIN, i32::MAX] {
        assert_eq!(days_in_month(2026, invalid_m), 30);
    }

    assert_eq!(iso_weekday(1970, 1, 1), 4);
    assert_eq!(iso_weekday(2000, 2, 29), 2);
    assert_eq!(iso_weekday(2024, 2, 29), 4);
    assert_eq!(iso_weekday(2026, 12, 1), 2);
    assert_eq!(iso_weekday(2026, 12, 13), 7);
    assert_eq!(iso_weekday(2026, 0, 1), iso_weekday(2026, 1, 1));
    assert_eq!(iso_weekday(2026, -5, 1), iso_weekday(2026, 1, 1));
    assert_eq!(iso_weekday(2026, 13, 1), iso_weekday(2026, 12, 1));
    assert_eq!(iso_weekday(2026, 99, 1), iso_weekday(2026, 12, 1));
}

#[test]
fn time_calendar_step_year_month_and_day_cross_boundaries_and_clamp() {
    assert_eq!(step_year_month(2026, 1, -1), (2025, 12));
    assert_eq!(step_year_month(2026, 12, 1), (2027, 1));
    assert_eq!(step_year_month(2026, 6, 0), (2026, 6));
    assert_eq!(step_year_month(2026, 6, 18), (2027, 12));
    assert_eq!(step_year_month(2026, 6, -18), (2024, 12));
    assert_eq!(step_year_month(1, 1, -1), (0, 12));
    assert_eq!(step_year_month(0, 1, -1), (-1, 12));
    assert_eq!(step_year_month(-1, 12, 1), (0, 1));

    assert_eq!(step_calendar_day(2024, 2, 28, 1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2024, 2, 29, 1), (2024, 3, 1));
    assert_eq!(step_calendar_day(2024, 3, 1, -1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2026, 2, 28, 1), (2026, 3, 1));
    assert_eq!(step_calendar_day(2026, 3, 1, -1), (2026, 2, 28));
    assert_eq!(step_calendar_day(2026, 1, 1, -1), (2025, 12, 31));
    assert_eq!(step_calendar_day(2026, 12, 31, 1), (2027, 1, 1));
    assert_eq!(step_calendar_day(2026, 2, 0, 0), (2026, 2, 1));
    assert_eq!(step_calendar_day(2026, 2, 255, 0), (2026, 2, 28));
    assert_eq!(step_calendar_day(2024, 2, 255, 0), (2024, 2, 29));
    assert_eq!(step_calendar_day(2026, 12, 1, -1000), (2026, 11, 1));
    assert_eq!(step_calendar_day(2026, 12, 31, 1000), (2027, 1, 31));
}

#[test]
fn time_calendar_grid_invariants_across_feb_and_year_transitions() {
    let dec_2026 = build_month_calendar_grid(2026, 12);
    assert_eq!(
        dec_2026[0],
        CalendarCell {
            year: 2026,
            month: 11,
            day: 30,
            in_current_month: false,
        }
    );
    assert_eq!(
        dec_2026[1],
        CalendarCell {
            year: 2026,
            month: 12,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        dec_2026[31],
        CalendarCell {
            year: 2026,
            month: 12,
            day: 31,
            in_current_month: true,
        }
    );
    assert_eq!(
        dec_2026[41],
        CalendarCell {
            year: 2027,
            month: 1,
            day: 10,
            in_current_month: false,
        }
    );

    let feb_2026 = build_month_calendar_grid(2026, 2);
    assert_eq!(feb_2026.iter().filter(|c| c.in_current_month).count(), 28);
    assert_eq!(
        feb_2026[0],
        CalendarCell {
            year: 2026,
            month: 1,
            day: 26,
            in_current_month: false,
        }
    );
    assert_eq!(
        feb_2026[6],
        CalendarCell {
            year: 2026,
            month: 2,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        feb_2026[41],
        CalendarCell {
            year: 2026,
            month: 3,
            day: 8,
            in_current_month: false,
        }
    );

    let feb_2024 = build_month_calendar_grid(2024, 2);
    assert_eq!(feb_2024.iter().filter(|c| c.in_current_month).count(), 29);
    assert_eq!(feb_2024[3].day, 1);
    assert!(feb_2024[3].in_current_month);
    assert_eq!(feb_2024[31].day, 29);
    assert!(feb_2024[31].in_current_month);

    let feb_2027 = build_month_calendar_grid(2027, 2);
    assert_eq!(
        feb_2027[0],
        CalendarCell {
            year: 2027,
            month: 2,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        feb_2027[28],
        CalendarCell {
            year: 2027,
            month: 3,
            day: 1,
            in_current_month: false,
        }
    );
    assert_eq!(
        feb_2027[41],
        CalendarCell {
            year: 2027,
            month: 3,
            day: 14,
            in_current_month: false,
        }
    );

    for (y, m) in [(2026, 12), (2026, 2), (2024, 2), (2027, 2)] {
        let grid = build_month_calendar_grid(y, m);
        for pair in grid.windows(2) {
            let expected = step_calendar_day(pair[0].year, pair[0].month, pair[0].day, 1);
            assert_eq!((pair[1].year, pair[1].month, pair[1].day), expected);
        }
    }
}

#[test]
fn time_calendar_format_bytes_and_labels_copy_purity_and_epoch_bounds() {
    assert_eq!(format_bytes_human(0), "0B");
    assert_eq!(format_bytes_human(1), "1B");
    assert_eq!(format_bytes_human(1023), "1023B");
    assert_eq!(format_bytes_human(1024), "1.0KiB");
    assert_eq!(format_bytes_human(1536), "1.5KiB");
    assert_eq!(format_bytes_human(1024 * 1024 - 1), "1024.0KiB");
    assert_eq!(format_bytes_human(1024 * 1024), "1.00MiB");
    assert_eq!(format_bytes_human(1024 * 1024 + 512 * 1024), "1.50MiB");
    assert_eq!(format_bytes_human(2 * 1024 * 1024), "2.00MiB");

    let expected_zh = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    let expected_en = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    for idx in 1..=7 {
        let zh = weekday_zh_short(idx);
        let en = weekday_en_short(idx);
        assert_eq!(zh, expected_zh[(idx - 1) as usize]);
        assert_eq!(en, expected_en[(idx - 1) as usize]);
        assert_eq!(weekday_short(idx, UiLocale::ZhCn), zh);
        assert_eq!(weekday_short(idx, UiLocale::EnUs), en);
        assert!(validate_single_language_copy(UiLocale::ZhCn, zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, en).is_ok());
    }
    for out_of_range in [0, -1, 8, i32::MIN, i32::MAX] {
        assert_eq!(weekday_zh_short(out_of_range), "周日");
        assert_eq!(weekday_en_short(out_of_range), "Sun");
    }

    let expected_months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    for m in 1..=12 {
        let label = month_en_short(m);
        assert_eq!(label, expected_months[(m - 1) as usize]);
        assert!(validate_single_language_copy(UiLocale::EnUs, label).is_ok());
    }
    for out_of_range in [0, -1, 13, i32::MIN, i32::MAX] {
        assert_eq!(month_en_short(out_of_range), "Dec");
    }

    assert!(now_epoch_ms() > 0);
    let (_y, m, d, dow, hour, minute) = local_clock_parts();
    assert!((1..=12).contains(&m));
    assert!((1..=31).contains(&d));
    assert!((1..=7).contains(&dow));
    assert!((0..=23).contains(&hour));
    assert!((0..=59).contains(&minute));

    let Some(hhmm) = format_unix_hhmm(0) else {
        panic!("epoch 0 must format as HH:MM");
    };
    let Some((hh, mm)) = hhmm.split_once(':') else {
        panic!("expected HH:MM delimiter in {hhmm:?}");
    };
    assert_eq!(hh.len(), 2);
    assert_eq!(mm.len(), 2);
    let Ok(h_val) = hh.parse::<u8>() else {
        panic!("hour must parse as u8: {hh:?}");
    };
    let Ok(m_val) = mm.parse::<u8>() else {
        panic!("minute must parse as u8: {mm:?}");
    };
    assert!(h_val <= 23);
    assert!(m_val <= 59);
}

#[test]
fn theme_catalog_tuning_clamps_non_finite_and_negative_extremes() {
    assert_eq!(clamp_hue_nudge_deg(Some(f32::INFINITY)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(f32::NEG_INFINITY)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(-0.0)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(-1000.0)), MIN_HUE_NUDGE_DEG);
    assert_eq!(clamp_hue_nudge_deg(Some(1000.0)), MAX_HUE_NUDGE_DEG);
    assert_eq!(clamp_chroma_scale(Some(f32::NAN)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(f32::NEG_INFINITY)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(0.0)), MIN_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(-5.0)), MIN_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(100.0)), MAX_CHROMA_SCALE);

    let req_nan = DynamicThemeRequest {
        seed: Rgb::hex("#39c5bb"),
        variant: DynamicVariant::TonalSpot,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::ArchitecturalCrisp,
        reduced_motion: true,
        opacity_override: Some(f32::NAN),
        font_scale: Some(f32::NAN),
        optical_frost_ring: true,
    };
    let (dark_nan, light_nan) = resolve_dynamic_theme_pair_with_tuning(&req_nan, Some(15.0), Some(1.1));
    assert_eq!(dark_nan.opacity_override, None);
    assert_eq!(light_nan.opacity_override, None);
    assert!((dark_nan.font_scale - 1.0).abs() < 1e-4);
    assert!((light_nan.font_scale - 1.0).abs() < 1e-4);
    let base_preset = default_preset();
    let expected_base_px = (base_preset.typography.base_size_px * 10.0).round() / 10.0;
    assert!((dark_nan.base_size_px - expected_base_px).abs() < 1e-4);

    let req_clamped = DynamicThemeRequest {
        opacity_override: Some(0.1),
        font_scale: Some(5.0),
        ..req_nan
    };
    let (dark_clamped, _) =
        resolve_dynamic_theme_pair_with_tuning(&req_clamped, Some(-999.0), Some(-2.0));
    assert_eq!(dark_clamped.opacity_override, Some(MIN_OPACITY_OVERRIDE));
    assert!((dark_clamped.font_scale - MAX_FONT_SCALE).abs() < 1e-4);
    assert!(dark_clamped.reduced_motion);
    let expected_max_px =
        ((base_preset.typography.base_size_px * MAX_FONT_SCALE) * 10.0).round() / 10.0;
    assert!((dark_clamped.base_size_px - expected_max_px).abs() < 1e-4);

    let req_over_opacity = DynamicThemeRequest {
        opacity_override: Some(2.0),
        font_scale: Some(0.2),
        ..req_nan
    };
    let (dark_over, _) = resolve_dynamic_theme_pair_with_tuning(
        &req_over_opacity,
        Some(MIN_HUE_NUDGE_DEG as f32),
        Some(MIN_CHROMA_SCALE as f32),
    );
    assert_eq!(dark_over.opacity_override, Some(MAX_OPACITY_OVERRIDE));
    assert!((dark_over.font_scale - MIN_FONT_SCALE).abs() < 1e-4);
    assert_eq!(dark_clamped.roles.accent, dark_over.roles.accent);
}

#[test]
fn theme_catalog_appearance_fallbacks_and_raster_filter() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "nonexistent_preset_id".to_string();
    user_state.appearance.eye_care = "unknown_mode".to_string();
    user_state.appearance.font_scale = f32::NAN;
    user_state.appearance.font = "   ".to_string();
    user_state.appearance.mono_font = "JetBrainsMono Nerd Font".to_string();
    user_state.appearance.mono_size = 11.5;

    let (dark_fb, light_fb) = resolve_theme_pair_from_appearance(&user_state.appearance);
    assert_eq!(dark_fb.preset_id, default_preset().id);
    assert_eq!(light_fb.preset_id, default_preset().id);
    assert_eq!(dark_fb.eye_care, EyeCareMode::Comfort);
    assert!((dark_fb.font_scale - 1.0).abs() < 1e-4);
    assert_eq!(dark_fb.ui_sans_family, default_preset().typography.ui_sans_family);

    // Dynamic preset ID without `dynamic_palette_active` still triggers dynamic resolution.
    let dyn_id = format_dynamic_preset_id(DynamicVariant::TonalSpot, Rgb::hex("#ff5500"));
    user_state.appearance.dynamic_palette_active = false;
    user_state.appearance.preset = dyn_id;
    user_state.appearance.wallpaper_seed = Some("not-a-hex".to_string());
    user_state.appearance.dynamic_seeds = vec!["#00aaff".to_string()];
    user_state.appearance.font = "Inter".to_string();
    user_state.appearance.mono_font = "Fira Code".to_string();
    user_state.appearance.mono_size = 13.0;
    let (dyn_dark, dyn_light) = resolve_theme_pair_from_appearance(&user_state.appearance);
    assert_eq!(dyn_dark.ui_sans_family, "Inter");
    assert_eq!(dyn_dark.mono_family, "Fira Code");
    assert!((dyn_dark.mono_size_pt - 13.0).abs() < 1e-4);
    assert_eq!(dyn_light.ui_sans_family, "Inter");
    assert_ne!(dyn_dark.mode, dyn_light.mode);

    let temp = TempDirGuard::new("raster_filter");
    let png_path = temp.0.join("wall.png");
    let jpg_upper = temp.0.join("wall.JPG");
    let webp_mixed = temp.0.join("wall.WebP");
    let txt_path = temp.0.join("notes.txt");
    let svg_path = temp.0.join("icon.svg");
    let gif_path = temp.0.join("anim.gif");
    let no_ext = temp.0.join("wallpaper");
    let sub_dir = temp.0.join("subdir.png");
    for p in [&png_path, &jpg_upper, &webp_mixed, &txt_path, &svg_path, &gif_path, &no_ext] {
        assert!(std::fs::write(p, b"stub").is_ok());
    }
    assert!(std::fs::create_dir_all(&sub_dir).is_ok());

    assert!(is_supported_raster_image(&png_path));
    assert!(is_supported_raster_image(&jpg_upper));
    assert!(is_supported_raster_image(&webp_mixed));
    assert!(!is_supported_raster_image(&txt_path));
    assert!(!is_supported_raster_image(&svg_path));
    assert!(!is_supported_raster_image(&gif_path));
    assert!(!is_supported_raster_image(&no_ext));
    assert!(!is_supported_raster_image(&sub_dir));
    assert!(!is_supported_raster_image(&temp.0.join("missing.png")));

    let mut wp_state = UserDesktopState::default();
    wp_state.wallpaper.selection.path = png_path.display().to_string();
    wp_state.wallpaper.playlist.items = vec![
        WallpaperPlaylistItem {
            path: png_path.display().to_string(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: String::new(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: txt_path.display().to_string(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: jpg_upper.display().to_string(),
            mode: "static".to_string(),
        },
    ];
    let catalog = discover_wallpaper_catalog(&wp_state);
    assert_eq!(catalog.iter().filter(|p| *p == &png_path).count(), 1);
    assert_eq!(catalog.iter().filter(|p| *p == &jpg_upper).count(), 1);
    assert!(!catalog.contains(&txt_path));
}

#[test]
fn shell_model_ephemeral_init_clamps_night_light_and_formats_osd() {
    let Ok(store_low) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut low_state = UserDesktopState::default();
    low_state.night_light.enabled = true;
    low_state.night_light.kelvin = 100;
    low_state.language.ui_language = "en_US".to_string();
    low_state.appearance.audio_overamp = true;
    low_state.performance.mode = "gaming".to_string();
    low_state.performance.auto_dynamic = true;

    let mut model = ShellModel::new(true, store_low, low_state);
    assert!(model.ephemeral);
    assert!(model.night_light_enabled);
    assert_eq!(model.night_light_kelvin, 2500);
    assert_eq!(model.locale(), UiLocale::EnUs);
    assert!(!model.is_zh());
    assert!(model.audio.overamp_enabled);
    assert!(model.snapshot.clock_sync_system_tz);
    assert_eq!(model.snapshot.clock_timezone, None);
    assert_eq!(model.snapshot.perf_mode, PerfMode::Gaming);
    assert_eq!(model.omni_data_gen, 1);
    assert_eq!(model.next_notif_external_id, 1);

    model.refresh_uptime();
    let first_uptime = model.snapshot.uptime_ms;
    model.refresh_uptime();
    assert!(model.snapshot.uptime_ms >= first_uptime);

    assert!(matches!(
        model.format_osds_for_perf(),
        OsdPayload::PerformanceMode {
            mode: PerfMode::Gaming,
            auto_enabled: true,
        }
    ));

    let Ok(store_high) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut high_state = UserDesktopState::default();
    high_state.night_light.kelvin = 9999;
    let high_model = ShellModel::new(true, store_high, high_state);
    assert_eq!(high_model.night_light_kelvin, 6500);
    assert!(high_model.is_zh());
}

#[test]
fn shell_model_reload_notification_rules_skips_corrupt_json_rows() {
    let Ok(store) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut model = ShellModel::new(true, store, UserDesktopState::default());

    let valid_rule = NotificationRule {
        id: "rule-valid".to_string(),
        name: "Silence chat".to_string(),
        enabled: true,
        app_name_regex: Some("chat".to_string()),
        summary_regex: None,
        body_regex: None,
        category_regex: None,
        desktop_entry_regex: None,
        urgency_regex: None,
        action: NotificationRuleAction::MuteToDrawer,
    };
    let Ok(valid_json) = serde_json::to_string(&valid_rule) else {
        panic!("serialize valid NotificationRule failed");
    };
    let rows = vec![
        ("rule-valid".to_string(), valid_json),
        ("rule-corrupt".to_string(), "{not-json".to_string()),
    ];
    assert!(model.store.save_notification_rule_rows(&rows).is_ok());

    model.reload_notification_rules();
    let loaded = model.notif_rules.rules();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "rule-valid");
}

#[test]
fn secret_bytes_handles_binary_payload_and_quick_deck_section_variants() {
    let payload = vec![0x00, 0xFF, 0xFE, 0x01, 0x80];
    let secret = SecretBytes::new(payload.clone());
    assert_eq!(secret.len(), 5);
    assert!(!secret.is_empty());
    let dbg_str = format!("{secret:?}");
    assert_eq!(dbg_str, "SecretBytes([REDACTED; 5 bytes])");
    assert_eq!(secret.into_vec(), payload);

    let sections = [
        QuickDeckSection::None,
        QuickDeckSection::Audio,
        QuickDeckSection::Wifi,
        QuickDeckSection::Bluetooth,
    ];
    for (i, a) in sections.iter().enumerate() {
        assert_eq!(a, a);
        for (j, b) in sections.iter().enumerate() {
            if i != j {
                assert_ne!(a, b);
            }
        }
    }
}
