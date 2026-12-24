//! Unit tests for `theme_engine` (`CssCacheKey`, `ThemeUpdateParams`, disk font sync, and
//! `DayNightSchedulerState` fixed-clock/solar/midnight/latch/disk-guard invariants).

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, CornerProfile, DayNightSchedule, EyeCareMode, default_preset};
use niridesk_sys::AppearanceConfigFile;

use super::solar_scheduler::DayNightSchedulerState;
use super::types::{
    CssCacheKey, ThemeUpdateParams, resolve_font_overrides_from_appearance,
    sync_appearance_fonts_from_disk,
};

#[test]
fn css_cache_key_differentiates_all_visual_overrides() {
    let preset = default_preset();
    let base = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Comfort,
        false,
        Some(0.9),
        Some(1.0),
    );
    let alt_eye = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Standard,
        false,
        Some(0.9),
        Some(1.0),
    );
    let alt_scale = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Comfort,
        false,
        Some(0.9),
        Some(1.15),
    );
    let alt_corner = base
        .clone()
        .with_corner_profile(CornerProfile::TechnicalChamfer);

    let k_base = CssCacheKey::from_theme(&base);
    assert_ne!(k_base, CssCacheKey::from_theme(&alt_eye));
    assert_ne!(k_base, CssCacheKey::from_theme(&alt_scale));
    assert_ne!(k_base, CssCacheKey::from_theme(&alt_corner));
}

#[test]
fn explicit_empty_reload_predicate_tracks_all_fields() {
    assert!(ThemeUpdateParams::default().is_explicit_empty_reload());
    assert!(
        !ThemeUpdateParams {
            reduced_motion: Some(true),
            ..ThemeUpdateParams::default()
        }
        .is_explicit_empty_reload()
    );
    assert!(
        !ThemeUpdateParams {
            clear_opacity_override: true,
            ..ThemeUpdateParams::default()
        }
        .is_explicit_empty_reload()
    );
    assert!(
        !ThemeUpdateParams {
            corner_profile: Some("soft_tactile".to_string()),
            ..ThemeUpdateParams::default()
        }
        .is_explicit_empty_reload()
    );
}

#[test]
fn disk_reload_font_sync_persists_across_subsequent_incremental_toggle() {
    let mut appearance =
        niridesk_sys::apps_and_store::state_store::MigratedAppearanceState::default();
    let disk_cfg = AppearanceConfigFile {
        font: "IBM Plex Sans".to_string(),
        mono_font: "FiraCode Nerd Font".to_string(),
        mono_size: 13.0,
        icon_theme: Some("Tela-dark".to_string()),
        ..AppearanceConfigFile::default()
    };

    sync_appearance_fonts_from_disk(&mut appearance, &disk_cfg);
    let (ui_ov, mono_ov, mono_sz_ov) = resolve_font_overrides_from_appearance(&appearance);
    assert_eq!(ui_ov, Some("IBM Plex Sans"));
    assert_eq!(mono_ov, Some("FiraCode Nerd Font"));
    assert_eq!(mono_sz_ov, Some(13.0));
    assert_eq!(appearance.icon_theme.as_deref(), Some("Tela-dark"));

    // Resetting on disk back to defaults clears overrides on the next incremental toggle too.
    let reset_cfg = AppearanceConfigFile::default();
    sync_appearance_fonts_from_disk(&mut appearance, &reset_cfg);
    let (ui_ov2, mono_ov2, mono_sz_ov2) = resolve_font_overrides_from_appearance(&appearance);
    assert_eq!(ui_ov2, None);
    assert_eq!(mono_ov2, None);
    assert_eq!(mono_sz_ov2, None);
    assert_eq!(appearance.icon_theme, None);
}

#[test]
fn day_night_scheduler_off_mode_never_triggers_and_stays_inactive() {
    let mut sched = DayNightSchedulerState::default();
    assert!(!sched.is_active());
    assert_eq!(sched.evaluate(12 * 60, 100, true), None);
    assert_eq!(sched.evaluate(23 * 60, 100, false), None);
    sched.record_manual_polarity_change(12 * 60, 100, true);
    assert_eq!(sched.override_latched_window(), None);
}

#[test]
fn day_night_scheduler_fixed_clock_transitions_and_manual_override_latch() {
    let mut sched = DayNightSchedulerState::default();
    sched.set_schedule(DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    });
    assert!(sched.is_active());

    // Inside day window while dark -> switch to light (`Some(false)`).
    assert_eq!(sched.evaluate(10 * 60, 150, true), Some(false));
    assert_eq!(sched.evaluate(10 * 60 + 1, 150, false), None);

    // User manually toggles dark at 11:00 inside day window -> latch Day (`ColorMode::Light`).
    sched.record_manual_polarity_change(11 * 60, 150, true);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Light));

    // Repeated ticks inside the same Day window do NOT fight the user.
    assert_eq!(sched.evaluate(11 * 60 + 1, 150, true), None);
    assert_eq!(sched.evaluate(18 * 60 + 59, 150, true), None);

    // Crossing sunset (19:00) auto-clears the latch and follows Night (`ColorMode::Dark`).
    assert_eq!(sched.evaluate(19 * 60, 150, true), None);
    assert_eq!(sched.override_latched_window(), None);
    assert_eq!(sched.evaluate(19 * 60 + 1, 150, false), Some(true));

    // User manually switches back to match Night clears a Night override latch.
    sched.record_manual_polarity_change(21 * 60, 150, false);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
    assert_eq!(sched.evaluate(22 * 60, 150, false), None);
    sched.record_manual_polarity_change(22 * 60 + 5, 150, true);
    assert_eq!(sched.override_latched_window(), None);

    // Changing schedule clears any stale latch immediately.
    sched.record_manual_polarity_change(23 * 60, 150, false);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
    sched.set_schedule(DayNightSchedule::FixedClock {
        day_start_min: 6 * 60,
        night_start_min: 20 * 60,
    });
    assert_eq!(sched.override_latched_window(), None);
}

#[test]
fn day_night_scheduler_handles_midnight_wrap_and_solar_polar_extremes() {
    // Midnight wrap: Light from 22:00..06:00.
    let mut wrap = DayNightSchedulerState::default();
    wrap.set_schedule(DayNightSchedule::FixedClock {
        day_start_min: 22 * 60,
        night_start_min: 6 * 60,
    });
    assert_eq!(wrap.evaluate(23 * 60, 200, true), Some(false));
    wrap.record_manual_polarity_change(23 * 60 + 30, 200, true);
    assert_eq!(wrap.evaluate(60, 201, true), None);
    // Boundary at 06:00 flips window to Dark and clears latch.
    assert_eq!(wrap.evaluate(6 * 60, 201, false), Some(true));
    assert_eq!(wrap.override_latched_window(), None);

    // Polar Day (Arctic summer solstice): constant Light, manual latch respected.
    let mut polar = DayNightSchedulerState::default();
    polar.set_schedule(DayNightSchedule::SolarLatitude { latitude_deg: 78.0 });
    assert_eq!(polar.evaluate(12 * 60, 172, true), Some(false));
    polar.record_manual_polarity_change(12 * 60 + 5, 172, true);
    assert_eq!(polar.evaluate(23 * 60, 172, true), None);
    // Polar Night (Arctic winter solstice) crosses into Dark window and clears latch.
    assert_eq!(polar.evaluate(12 * 60, 355, false), Some(true));
    assert_eq!(polar.override_latched_window(), None);
}

#[test]
fn day_night_scheduler_sync_from_disk_handles_missing_corrupt_symlink_and_mtime() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-solar-sched-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = dir.join("day-night-schedule.json");
    let mut sched = DayNightSchedulerState::default();
    assert!(!sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    let fixed = DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    };
    niridesk_design::save_day_night_schedule(&path, &fixed).unwrap();
    assert!(sched.sync_from_disk(&path));
    assert_eq!(sched.schedule(), fixed);
    // Unchanged mtime skips reload.
    assert!(!sched.sync_from_disk(&path));

    // Corrupt file degrades safely to Off.
    fs::write(&path, "{broken").unwrap();
    sched.file_seen = false;
    assert!(sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    // Symlink rejected -> degrades safely to Off.
    let link = dir.join("link.json");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(!sched.sync_from_disk(&link));
    assert!(!sched.is_active());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancel_day_night_scheduler_is_idempotent_without_installed_slot() {
    super::solar_scheduler::cancel_day_night_scheduler();
    super::solar_scheduler::cancel_day_night_scheduler();
}
