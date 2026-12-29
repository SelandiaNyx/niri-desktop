//! Unit tests for `theme_engine` (`CssCacheKey`, `ThemeUpdateParams`, disk font sync, and
//! `DayNightSchedulerState` fixed-clock/solar/midnight/latch/disk-guard invariants).
//!
//! - **What this file owns**: Pure-logic and RAII temp-dir unit tests requiring zero GTK display,
//!   zero `env::set_var`, and zero hardcoded host paths.
//! - **Explicitly does NOT touch**: Live `GtkCssProvider` display swaps or host `~/.config/`.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{ColorMode, CornerProfile, DayNightSchedule, EyeCareMode, default_preset};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::AppearanceConfigFile;

use super::solar_scheduler::{DayNightSchedulerState, current_local_minute_and_doy};
use super::types::{
    CssCacheKey, MAX_DYNAMIC_CSS_CACHE_ENTRIES, ThemeUpdateParams,
    resolve_font_overrides_from_appearance, sync_appearance_fonts_from_disk,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory keyed by PID and monotonic `AtomicU64` sequence.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-theme-engine-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn hash_of<T: Hash>(value: &T) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// Canonical 17 Unicode Bidi/invisible format code points.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-ASCII Unicode `White_Space` code points (18 chars excluding ASCII/control whitespace).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 Unicode control characters (`U+0000..=001F`, `U+007F`, `U+0080..=009F`).
fn all_controls_65() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    out.extend('\u{0000}'..='\u{001F}');
    out.push('\u{007F}');
    out.extend('\u{0080}'..='\u{009F}');
    assert_eq!(out.len(), 65);
    out
}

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
    let k_base = CssCacheKey::from_theme(&base);

    // Equal themes produce identical keys and hashes.
    let k_same = CssCacheKey::from_theme(&base.clone());
    assert_eq!(k_base, k_same);
    assert_eq!(hash_of(&k_base), hash_of(&k_same));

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
    let alt_mode = preset.resolve_with_overrides(
        ColorMode::Light,
        EyeCareMode::Comfort,
        false,
        Some(0.9),
        Some(1.0),
    );
    let alt_rm = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Comfort,
        true,
        Some(0.9),
        Some(1.0),
    );
    let alt_opacity = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::Comfort,
        false,
        Some(0.75),
        Some(1.0),
    );
    let mut alt_frost = base.clone();
    alt_frost.optical_frost_ring = !base.optical_frost_ring;
    let mut alt_preset = base.clone();
    alt_preset.preset_id.push_str("-alt");
    let mut alt_ui_font = base.clone();
    alt_ui_font.ui_sans_family = "IBM Plex Sans".to_string();
    let mut alt_cjk_font = base.clone();
    alt_cjk_font.cjk_fallback_family = "Source Han Sans".to_string();
    let mut alt_display_font = base.clone();
    alt_display_font.display_family = "Inter".to_string();
    let mut alt_mono_font = base.clone();
    alt_mono_font.mono_family = "FiraCode Nerd Font".to_string();

    for (label, theme) in [
        ("eye_care", alt_eye),
        ("font_scale", alt_scale),
        ("corner_profile", alt_corner),
        ("color_mode", alt_mode),
        ("reduced_motion", alt_rm),
        ("opacity", alt_opacity),
        ("optical_frost_ring", alt_frost),
        ("preset_id", alt_preset),
        ("ui_sans_family", alt_ui_font),
        ("cjk_fallback_family", alt_cjk_font),
        ("display_family", alt_display_font),
        ("mono_family", alt_mono_font),
    ] {
        assert_ne!(
            k_base,
            CssCacheKey::from_theme(&theme),
            "CssCacheKey must differentiate {label}"
        );
    }

    // Role palette changes alter `roles_hash`.
    let mut alt_accent = base.clone();
    alt_accent.roles.accent = base.roles.secondary;
    assert_ne!(k_base.roles_hash, CssCacheKey::from_theme(&alt_accent).roles_hash);

    // Bounded LRU cache holds at least 2 entries (active + incoming invariant).
    const { assert!(MAX_DYNAMIC_CSS_CACHE_ENTRIES >= 2) };
}

#[test]
fn css_cache_key_handles_float_boundaries_and_opacity_zero_note() {
    let preset = default_preset();
    let base = preset.resolve_with_overrides(ColorMode::Dark, EyeCareMode::Standard, false, None, Some(1.0));

    // Non-finite font scales normalize deterministically to 1000 (1.0x).
    for non_finite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut t = base.clone();
        t.font_scale = non_finite;
        assert_eq!(CssCacheKey::from_theme(&t).font_scale_bits, 1000);
    }

    // Finite font scales clamp to [0.0, 10.0] and quantize to thousandths.
    let mut low = base.clone();
    low.font_scale = -2.5;
    assert_eq!(CssCacheKey::from_theme(&low).font_scale_bits, 0);

    let mut high = base.clone();
    high.font_scale = 999.0;
    assert_eq!(CssCacheKey::from_theme(&high).font_scale_bits, 10_000);

    let mut r1 = base.clone();
    r1.font_scale = 1.0001;
    let mut r2 = base.clone();
    r2.font_scale = 1.0004;
    assert_eq!(
        CssCacheKey::from_theme(&r1).font_scale_bits,
        CssCacheKey::from_theme(&r2).font_scale_bits
    );

    // `opacity_bits` uses `Option<u32>` so `None`, `Some(0.0)`, and `Some(-0.0)` never collide.
    let mut op_zero = base.clone();
    op_zero.opacity_override = Some(0.0);
    let k_none = CssCacheKey::from_theme(&base);
    let k_zero = CssCacheKey::from_theme(&op_zero);
    assert_eq!(k_none.opacity_bits, None);
    assert_eq!(k_zero.opacity_bits, Some(0.0_f32.to_bits()));
    assert_ne!(k_none, k_zero);
    let mut op_neg_zero = base;
    op_neg_zero.opacity_override = Some(-0.0);
    let k_neg_zero = CssCacheKey::from_theme(&op_neg_zero);
    assert_eq!(k_neg_zero.opacity_bits, Some(0x8000_0000));
    assert_ne!(k_zero, k_neg_zero);
    assert_ne!(k_none, k_neg_zero);
}

#[test]
fn explicit_empty_reload_predicate_tracks_all_eighteen_fields() {
    assert!(ThemeUpdateParams::default().is_explicit_empty_reload());

    let cases: [(&str, ThemeUpdateParams); 18] = [
        ("preset", ThemeUpdateParams { preset: Some("x".into()), ..Default::default() }),
        ("dark", ThemeUpdateParams { dark: Some(true), ..Default::default() }),
        ("eye_care", ThemeUpdateParams { eye_care: Some("comfort".into()), ..Default::default() }),
        ("corner_profile", ThemeUpdateParams { corner_profile: Some("soft_tactile".into()), ..Default::default() }),
        ("rail_edge", ThemeUpdateParams { rail_edge: Some(DockEdge::Left), ..Default::default() }),
        ("rail_style", ThemeUpdateParams { rail_style: Some(RailStyle::FloatingIslands), ..Default::default() }),
        ("rail_show_telemetry", ThemeUpdateParams { rail_show_telemetry: Some(false), ..Default::default() }),
        ("locale", ThemeUpdateParams { locale: Some(UiLocale::EnUs), ..Default::default() }),
        ("opacity_override", ThemeUpdateParams { opacity_override: Some(0.85), ..Default::default() }),
        ("font_scale", ThemeUpdateParams { font_scale: Some(1.1), ..Default::default() }),
        ("reduced_motion", ThemeUpdateParams { reduced_motion: Some(true), ..Default::default() }),
        ("clear_opacity_override", ThemeUpdateParams { clear_opacity_override: true, ..Default::default() }),
        ("dynamic_palette", ThemeUpdateParams { dynamic_palette: Some(true), ..Default::default() }),
        ("wallpaper_seed", ThemeUpdateParams { wallpaper_seed: Some("#112233".into()), ..Default::default() }),
        ("dynamic_variant", ThemeUpdateParams { dynamic_variant: Some("tonal_spot".into()), ..Default::default() }),
        ("optical_frost_ring", ThemeUpdateParams { optical_frost_ring: Some(false), ..Default::default() }),
        ("hue_nudge_deg", ThemeUpdateParams { hue_nudge_deg: Some(12.0), ..Default::default() }),
        ("chroma_scale", ThemeUpdateParams { chroma_scale: Some(1.2), ..Default::default() }),
    ];

    for (name, params) in cases {
        assert!(
            !params.is_explicit_empty_reload(),
            "ThemeUpdateParams::{name} must make is_explicit_empty_reload() return false"
        );
    }
}

#[test]
fn disk_reload_font_sync_persists_and_handles_unicode_whitespace_and_size_bounds() {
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
    assert_eq!(
        resolve_font_overrides_from_appearance(&appearance),
        (
            Some("IBM Plex Sans".to_string()),
            Some("FiraCode Nerd Font".to_string()),
            Some(13.0),
        )
    );
    assert_eq!(appearance.icon_theme.as_deref(), Some("Tela-dark"));

    // Resetting on disk back to defaults clears overrides on the next incremental toggle too.
    sync_appearance_fonts_from_disk(&mut appearance, &AppearanceConfigFile::default());
    assert_eq!(
        resolve_font_overrides_from_appearance(&appearance),
        (None, None, None)
    );
    assert_eq!(appearance.icon_theme, None);

    // Every one of the 18 non-ASCII Unicode whitespace chars trims to empty -> `None`.
    for ws in UNICODE_WS_18 {
        let s = format!("{ws}{ws}");
        appearance.font = s.clone();
        appearance.mono_font = s;
        assert_eq!(resolve_font_overrides_from_appearance(&appearance), (None, None, None));
    }

    // Default font names padded with ASCII/Unicode whitespace still normalize to `None`.
    appearance.font = "\u{3000} Noto Sans CJK SC \u{00A0}".to_string();
    appearance.mono_font = "\u{2003}JetBrainsMono Nerd Font\u{2002}".to_string();
    assert_eq!(resolve_font_overrides_from_appearance(&appearance), (None, None, None));

    // `mono_size` inclusive range [6.0, 48.0], deadzone |sz - 11.5| <= 0.05, non-finite -> None.
    for (sz, expected) in [
        (f64::NAN, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
        (-1.0, None),
        (0.0, None),
        (5.99, None),
        (6.0, Some(6.0)),
        (11.44, Some(11.44)),
        (11.46, None),
        (11.5, None),
        (11.54, None),
        (11.56, Some(11.56)),
        (32.0, Some(32.0)),
        (48.0, Some(48.0)), (48.01, None),
    ] {
        appearance.mono_size = sz;
        let (_, _, got) = resolve_font_overrides_from_appearance(&appearance);
        assert_eq!(got, expected, "unexpected mono_size override for {sz:?}");
    }

    // C0/DEL/C1 controls and canonical 17 Bidi/invisible format chars are stripped;
    // empty results and sanitized default names normalize to `None`.
    let bidi_str: String = BIDI_17.iter().collect();
    let ctrl_str: String = all_controls_65().into_iter().collect();
    appearance.font = format!("Sans{bidi_str}");
    appearance.mono_font = format!("Mono{ctrl_str}");
    let (ui_ov, mono_ov, _) = resolve_font_overrides_from_appearance(&appearance);
    assert_eq!(ui_ov.as_deref(), Some("Sans"));
    assert_eq!(mono_ov.as_deref(), Some("Mono"));

    appearance.font = bidi_str.clone();
    appearance.mono_font = ctrl_str.clone();
    assert_eq!(resolve_font_overrides_from_appearance(&appearance), (None, None, None));

    appearance.font = format!(" \u{00A0}{bidi_str}Noto Sans CJK SC{ctrl_str}\u{3000} ");
    appearance.mono_font = format!("{ctrl_str}JetBrainsMono Nerd Font{bidi_str}");
    assert_eq!(resolve_font_overrides_from_appearance(&appearance), (None, None, None));

    appearance.font = format!("IBM{bidi_str}\x00Plex");
    appearance.mono_font = format!("Fira\x07{ctrl_str}Code");
    let (ui_mid, mono_mid, _) = resolve_font_overrides_from_appearance(&appearance);
    assert_eq!(ui_mid.as_deref(), Some("IBMPlex"));
    assert_eq!(mono_mid.as_deref(), Some("FiraCode"));
}

#[test]
fn day_night_scheduler_off_mode_never_triggers_and_stays_inactive() {
    let mut sched = DayNightSchedulerState::default();
    assert!(!sched.is_active());
    assert_eq!(sched.evaluate(0, 1, true), None);
    assert_eq!(sched.evaluate(12 * 60, 100, true), None);
    assert_eq!(sched.evaluate(1439, 366, false), None);
    sched.record_manual_polarity_change(12 * 60, 100, true);
    assert_eq!(sched.override_latched_window(), None);
}

#[test]
fn day_night_scheduler_fixed_clock_transitions_boundaries_and_latch() {
    let mut sched = DayNightSchedulerState::default();
    let day_7_to_19 = DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    };
    sched.set_schedule(day_7_to_19);
    assert!(sched.is_active());

    // Exact boundary minutes around sunrise (07:00) and sunset (19:00).
    assert_eq!(sched.evaluate(7 * 60 - 1, 150, false), Some(true));
    assert_eq!(sched.evaluate(7 * 60, 150, true), Some(false));
    assert_eq!(sched.evaluate(19 * 60 - 1, 150, true), Some(false));
    assert_eq!(sched.evaluate(19 * 60, 150, false), Some(true));
    assert_eq!(sched.evaluate(0, 150, false), Some(true));
    assert_eq!(sched.evaluate(1439, 150, false), Some(true));

    // User manually toggles dark at 11:00 inside day window -> latch Day (`ColorMode::Light`).
    sched.record_manual_polarity_change(11 * 60, 150, true);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Light));
    assert_eq!(sched.evaluate(11 * 60 + 1, 150, true), None);
    assert_eq!(sched.evaluate(18 * 60 + 59, 150, true), None);

    // Re-applying the *identical* schedule preserves the manual latch.
    sched.set_schedule(day_7_to_19);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Light));

    // Crossing sunset (19:00) auto-clears the latch and follows Night (`ColorMode::Dark`).
    assert_eq!(sched.evaluate(19 * 60, 150, true), None);
    assert_eq!(sched.override_latched_window(), None);
    assert_eq!(sched.evaluate(19 * 60 + 1, 150, false), Some(true));

    // Manual switch back matching Night clears a Night override latch.
    sched.record_manual_polarity_change(21 * 60, 150, false);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
    assert_eq!(sched.evaluate(22 * 60, 150, false), None);
    sched.record_manual_polarity_change(22 * 60 + 5, 150, true);
    assert_eq!(sched.override_latched_window(), None);

    // Changing schedule (or switching to Off) clears any stale latch immediately.
    sched.record_manual_polarity_change(23 * 60, 150, false);
    assert_eq!(sched.override_latched_window(), Some(ColorMode::Dark));
    sched.set_schedule(DayNightSchedule::FixedClock {
        day_start_min: 6 * 60,
        night_start_min: 20 * 60,
    });
    assert_eq!(sched.override_latched_window(), None);
    sched.record_manual_polarity_change(23 * 60, 150, false);
    sched.set_schedule(DayNightSchedule::Off);
    assert!(!sched.is_active());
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
    assert_eq!(wrap.evaluate(21 * 60 + 59, 200, false), Some(true));
    assert_eq!(wrap.evaluate(22 * 60, 200, true), Some(false));
    assert_eq!(wrap.evaluate(23 * 60, 200, true), Some(false));
    wrap.record_manual_polarity_change(23 * 60 + 30, 200, true);
    // Crossing 00:00 stays inside the same Day window -> latch remains active.
    assert_eq!(wrap.evaluate(0, 201, true), None);
    assert_eq!(wrap.evaluate(5 * 60 + 59, 201, true), None);
    // Boundary at 06:00 flips window to Dark and clears latch.
    assert_eq!(wrap.evaluate(6 * 60, 201, false), Some(true));
    assert_eq!(wrap.override_latched_window(), None);

    // Arctic summer solstice Polar Day (78°N, doy 172): constant Light.
    let mut arctic = DayNightSchedulerState::default();
    arctic.set_schedule(DayNightSchedule::SolarLatitude { latitude_deg: 78.0 });
    assert_eq!(arctic.evaluate(12 * 60, 172, true), Some(false));
    arctic.record_manual_polarity_change(12 * 60 + 5, 172, true);
    assert_eq!(arctic.evaluate(23 * 60, 172, true), None);
    // Arctic winter solstice Polar Night (doy 355): crosses into Dark and clears latch.
    assert_eq!(arctic.evaluate(12 * 60, 355, false), Some(true));
    assert_eq!(arctic.override_latched_window(), None);

    // Antarctic solstice inversion (-78°S): doy 172 is Polar Night, doy 355 is Polar Day.
    let mut antarctic = DayNightSchedulerState::default();
    antarctic.set_schedule(DayNightSchedule::SolarLatitude {
        latitude_deg: -78.0,
    });
    assert_eq!(antarctic.evaluate(12 * 60, 172, false), Some(true));
    assert_eq!(antarctic.evaluate(12 * 60, 355, true), Some(false));

    // Equator (0°): midday is Light, midnight is Dark.
    let mut equator = DayNightSchedulerState::default();
    equator.set_schedule(DayNightSchedule::SolarLatitude { latitude_deg: 0.0 });
    assert_eq!(equator.evaluate(12 * 60, 80, true), Some(false));
    assert_eq!(equator.evaluate(0, 80, false), Some(true));
}

#[test]
fn day_night_scheduler_sync_from_disk_handles_missing_corrupt_dir_symlink_and_oversized() {
    let dir = TempDir::new("solar-sched");
    let path = dir.path().join("day-night-schedule.json");
    let mut sched = DayNightSchedulerState::default();

    // Missing file when already Off -> no change.
    assert!(!sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    // Valid file loads cleanly and unchanged mtime skips reload.
    let fixed = DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    };
    niridesk_design::save_day_night_schedule(&path, &fixed).expect("save valid schedule");
    assert!(sched.sync_from_disk(&path));
    assert_eq!(sched.schedule(), fixed);
    assert!(!sched.sync_from_disk(&path));

    // Corrupt JSON degrades safely to Off.
    fs::write(&path, "{broken").expect("write corrupt");
    sched.file_seen = false;
    assert!(sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    // Oversized file (> 4 KiB) degrades safely to Off even if it starts with valid JSON.
    let mut oversized = String::from("{\"kind\":\"fixed_clock\",\"day_start_min\":420,\"night_start_min\":1140,\"pad\":\"");
    oversized.push_str(&"x".repeat(4096));
    oversized.push_str("\"}");
    fs::write(&path, oversized).expect("write oversized");
    sched.set_schedule(fixed);
    sched.file_seen = false;
    assert!(sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    // Invalid UTF-8 degrades safely to Off.
    fs::write(&path, [0xFF_u8, 0xFE, 0xFD]).expect("write invalid utf8");
    sched.set_schedule(fixed);
    sched.file_seen = false;
    assert!(sched.sync_from_disk(&path));
    assert!(!sched.is_active());

    // Symlink rejected -> degrades safely to Off.
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&path, &link).expect("create symlink");
    sched.set_schedule(fixed);
    assert!(sched.sync_from_disk(&link));
    assert!(!sched.is_active());

    // Directory at schedule path -> non-regular file degrades safely to Off.
    let subdir = dir.path().join("as-dir.json");
    fs::create_dir(&subdir).expect("mkdir");
    sched.set_schedule(fixed);
    assert!(sched.sync_from_disk(&subdir));
    assert!(!sched.is_active());

    // The non-regular-file branch resets both `file_seen = false` and `last_file_mtime = None`,
    // so removing the directory afterwards does not emit a spurious change event.
    assert!(!sched.file_seen);
    let _ = fs::remove_dir(&subdir);
    assert!(!sched.sync_from_disk(&subdir));
    assert!(!sched.is_active());

    // Replacing a previously seen regular file with a directory clears `file_seen` as well.
    let swap_path = dir.path().join("swap.json");
    niridesk_design::save_day_night_schedule(&swap_path, &fixed).expect("save swap schedule");
    assert!(sched.sync_from_disk(&swap_path));
    assert!(sched.file_seen);
    fs::remove_file(&swap_path).expect("remove swap file");
    fs::create_dir(&swap_path).expect("replace with dir");
    assert!(sched.sync_from_disk(&swap_path));
    assert!(!sched.file_seen);
    assert!(!sched.is_active());
    fs::remove_dir(&swap_path).expect("remove swap dir");
    assert!(!sched.sync_from_disk(&swap_path));
}

#[test]
fn current_local_minute_and_doy_stays_within_calendar_bounds() {
    let (minute, doy) = current_local_minute_and_doy();
    assert!(minute < 1440, "minute out of range: {minute}");
    assert!((1..=366).contains(&doy), "doy out of range: {doy}");
}

#[test]
fn cancel_day_night_scheduler_is_idempotent_without_installed_slot() {
    super::solar_scheduler::cancel_day_night_scheduler();
    super::solar_scheduler::cancel_day_night_scheduler();
}
