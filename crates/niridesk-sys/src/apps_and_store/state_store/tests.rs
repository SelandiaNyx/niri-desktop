//! Focused unit tests for `apps_and_store::state_store`.
//!
//! - **What this file owns**: Isolated temp-dir / in-memory SQLite tests covering schema defaults,
//!   partial/corrupt/wrong-type/symlink/oversized JSON degradation, `resolved_static_backdrop`
//!   precedence, `PerfMode` and `GpuLaunchMode` fallback parsing, numeric/timestamp overflow
//!   boundaries, Bidi(17)/controls(65)/Unicode-ws(18) round-trips, and idempotent
//!   `notification_history.json` migration.
//! - **Explicitly does NOT own**: Live host `~/.local/state/niridesk` read-only checks
//!   (`apps_and_store/tests/scanner_and_state.rs`).

use std::fs;
use std::os::unix::fs::symlink;

use niridesk_ipc::{DockEdge, PerfMode, RailStyle};

use crate::apps_and_store::GpuLaunchMode;
use crate::apps_and_store::tests::TempTestDir;
use crate::db::StateStore;

use super::loader::LEGACY_NOTIF_MIGRATION_KEY;
use super::{
    MigratedAppearanceState, MigratedLanguageState, MigratedNightLightState,
    MigratedPerformanceState, MigratedPowerState, MigratedWallpaperState, WallpaperAudioPrefs,
    WallpaperSelection, load_and_migrate_legacy_state, load_user_desktop_state_from,
};

/// 17 Unicode Bidi/invisible formatting characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// 18 Unicode whitespace characters.
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2009}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{3000}',
];

fn all_control_chars() -> String {
    let mut s = String::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        s.push(b as char);
    }
    s.push(0x7Fu8 as char);
    for b in 0x80u8..=0x9Fu8 {
        s.push(char::from_u32(u32::from(b)).unwrap());
    }
    assert_eq!(s.chars().count(), 65);
    s
}

#[test]
fn typed_defaults_and_mode_helpers_match_expected_baselines() {
    let lang = MigratedLanguageState::default();
    assert_eq!(lang.ui_language, "zh_CN");
    assert_eq!(lang.session_locale, "");

    let appearance = MigratedAppearanceState::default();
    assert_eq!(appearance.preset, "niridesk_architectural");
    assert_eq!(appearance.color_mode, "dark");
    assert!(appearance.is_dark());
    assert_eq!(appearance.rail_edge, DockEdge::Left);
    assert_eq!(appearance.rail_style, RailStyle::FloatingIslands);
    assert!(appearance.rail_show_telemetry);
    assert!(appearance.wallpaper_colors);

    let light = MigratedAppearanceState {
        color_mode: "LIGHT".into(),
        ..Default::default()
    };
    assert!(!light.is_dark());

    let audio = WallpaperAudioPrefs::default();
    assert!(!audio.muted);
    assert_eq!(audio.volume, 100);

    let perf = MigratedPerformanceState::default();
    assert_eq!(perf.resolved_perf_mode(), PerfMode::Balanced);
    assert_eq!(perf.resolved_work_mode(), PerfMode::Balanced);
    assert!(!perf.auto_dynamic && perf.gaming_vrr && !perf.gaming_low_latency_audio);

    let custom_perf = MigratedPerformanceState {
        mode: "gaming".into(),
        work_mode: "unknown-future-mode".into(),
        ..Default::default()
    };
    assert_eq!(custom_perf.resolved_perf_mode(), PerfMode::Gaming);
    assert_eq!(custom_perf.resolved_work_mode(), PerfMode::Balanced);

    let power = MigratedPowerState::default();
    assert_eq!(power.lock_minutes, 10);
    assert_eq!(power.screen_minutes, 15);
    assert_eq!(power.suspend_minutes, 30);

    let night = MigratedNightLightState::default();
    assert!(!night.enabled);
    assert_eq!(night.kelvin, 4200);
    assert!(!night.schedule);
    assert_eq!(night.start_hour, 21);
    assert_eq!(night.end_hour, 7);
}

#[test]
fn appearance_is_dark_and_full_serde_roundtrip_boundaries() {
    for mode in ["light", "LIGHT", "LiGhT", " light ", "\tlight\n"] {
        let s = MigratedAppearanceState {
            color_mode: mode.into(),
            ..Default::default()
        };
        assert!(!s.is_dark(), "expected {mode:?} to be light");
    }
    for mode in ["dark", "", "   ", "system"] {
        let s = MigratedAppearanceState {
            color_mode: mode.into(),
            ..Default::default()
        };
        assert!(s.is_dark(), "expected {mode:?} to evaluate as dark");
    }

    let full = MigratedAppearanceState {
        preset: "custom_preset".into(),
        color_mode: "light".into(),
        eye_care: "warm".into(),
        corner_profile: Some("sharp".into()),
        reduced_motion: true,
        font: "Inter".into(),
        font_size: 15.5,
        font_scale: 1.25,
        mono_font: "Fira Code".into(),
        mono_size: 12.0,
        icon_theme: Some("Papirus".into()),
        audio_overamp: true,
        opacity: 0.82,
        wallpaper_colors: false,
        wallpaper_seed: Some("#336699".into()),
        dynamic_palette_active: true,
        dynamic_variant: Some("tonal_spot".into()),
        dynamic_seeds: vec!["#112233".into(), "#445566".into()],
        optical_frost_ring: Some(false),
        hue_nudge_deg: Some(-12.5),
        chroma_scale: Some(1.15),
        rail_edge: DockEdge::Bottom,
        rail_style: RailStyle::UnifiedSpine,
        rail_show_telemetry: false,
        custom_opacity: Some(true),
        stage_ui_residence: "ultra_light".into(),
        ui_gtk_renderer: "ngl_only".into(),
    };
    let json = serde_json::to_string(&full).unwrap();
    let roundtrip: MigratedAppearanceState = serde_json::from_str(&json).unwrap();
    assert_eq!(roundtrip, full);

    // Unknown future keys are ignored and explicit JSON null clears Option<T> fields.
    let forward: MigratedAppearanceState = serde_json::from_str(
        r#"{"corner_profile": null, "icon_theme": null, "future_unknown_flag": 123}"#,
    )
    .unwrap();
    assert_eq!(forward.corner_profile, None);
    assert_eq!(forward.icon_theme, None);
    assert_eq!(forward.preset, "niridesk_architectural");
}

#[test]
fn resolved_static_backdrop_prefers_existing_fallback_then_path_then_raw_fallback() {
    let tmp = TempTestDir::new("niridesk-state-backdrop");
    let primary = tmp.path().join("primary.png");
    let fallback = tmp.path().join("fallback.png");
    fs::write(&primary, b"primary").unwrap();
    fs::write(&fallback, b"fallback").unwrap();

    // Both exist -> fallback wins.
    let both = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: primary.to_string_lossy().into_owned(),
            mode: "live".into(),
            fallback: Some(fallback.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(both.resolved_static_backdrop(), Some(fallback));

    // Missing fallback file, existing primary -> primary wins.
    let missing_fb = tmp.path().join("missing-fb.png");
    let primary_only = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: primary.to_string_lossy().into_owned(),
            mode: "static".into(),
            fallback: Some(missing_fb.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(primary_only.resolved_static_backdrop(), Some(primary));

    // Neither file exists on disk -> returns None (only real files qualify).
    let missing_primary = tmp.path().join("missing-primary.png");
    let raw_fb_only = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: missing_primary.to_string_lossy().into_owned(),
            mode: "live".into(),
            fallback: Some(missing_fb.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(raw_fb_only.resolved_static_backdrop(), None);

    // Empty selection -> None.
    assert_eq!(MigratedWallpaperState::default().resolved_static_backdrop(), None);
}

#[test]
fn resolved_static_backdrop_handles_empty_fallback_directories_and_unicode_paths() {
    let tmp = TempTestDir::new("niridesk-state-backdrop-edge");
    let dir_path = tmp.path().join("subdir");
    fs::create_dir_all(&dir_path).unwrap();
    let unicode_file = tmp.path().join("壁纸 space & name.png");
    fs::write(&unicode_file, b"img").unwrap();

    // Empty fallback string is ignored in favor of existing primary path.
    let empty_fb_with_primary = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: unicode_file.to_string_lossy().into_owned(),
            mode: "static".into(),
            fallback: Some(String::new()),
        },
        ..Default::default()
    };
    assert_eq!(
        empty_fb_with_primary.resolved_static_backdrop(),
        Some(unicode_file.clone())
    );

    // Empty fallback string with empty path yields None.
    let empty_both = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: String::new(),
            mode: "static".into(),
            fallback: Some(String::new()),
        },
        ..Default::default()
    };
    assert_eq!(empty_both.resolved_static_backdrop(), None);

    // Directory as fallback fails `is_file()`, so existing primary wins.
    let dir_fb_with_primary = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: unicode_file.to_string_lossy().into_owned(),
            mode: "live".into(),
            fallback: Some(dir_path.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(dir_fb_with_primary.resolved_static_backdrop(), Some(unicode_file));

    // Directory as primary with no fallback returns None.
    let dir_primary_only = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: dir_path.to_string_lossy().into_owned(),
            mode: "static".into(),
            fallback: None,
        },
        ..Default::default()
    };
    assert_eq!(dir_primary_only.resolved_static_backdrop(), None);

    // Directory and whitespace-only fallbacks are rejected when primary does not exist.
    let dir_fb_no_primary = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: tmp.path().join("absent.png").to_string_lossy().into_owned(),
            mode: "live".into(),
            fallback: Some(dir_path.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(dir_fb_no_primary.resolved_static_backdrop(), None);
    let ws_fb_no_primary = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: "   ".into(),
            mode: "live".into(),
            fallback: Some(" \t\n ".into()),
        },
        ..Default::default()
    };
    assert_eq!(ws_fb_no_primary.resolved_static_backdrop(), None);
}

#[test]
fn performance_power_and_night_light_slugs_and_numeric_boundaries() {
    let cases = [
        ("eco", PerfMode::Eco),
        ("power-saver", PerfMode::Eco),
        ("powersaver", PerfMode::Eco),
        ("  ECO  ", PerfMode::Eco),
        ("balanced", PerfMode::Balanced),
        ("bal", PerfMode::Balanced),
        ("performance", PerfMode::Performance),
        ("perf", PerfMode::Performance),
        ("gaming", PerfMode::Gaming),
        ("game", PerfMode::Gaming),
        ("", PerfMode::Balanced),
        ("unknown\u{202E}", PerfMode::Balanced),
    ];
    for (slug, expected) in cases {
        let p = MigratedPerformanceState {
            mode: slug.into(),
            work_mode: slug.into(),
            ..Default::default()
        };
        assert_eq!(p.resolved_perf_mode(), expected, "mode={slug:?}");
        assert_eq!(p.resolved_work_mode(), expected, "work_mode={slug:?}");
    }

    let tmp = TempTestDir::new("niridesk-state-num-bounds");
    fs::write(
        tmp.path().join("power.json"),
        format!(
            r#"{{"lock_minutes": 0, "screen_minutes": {}, "suspend_minutes": {}}}"#,
            u32::MAX,
            u32::MAX
        ),
    )
    .unwrap();
    fs::write(
        tmp.path().join("night-light.json"),
        format!(
            r#"{{"enabled": true, "kelvin": {}, "schedule": true, "start_hour": 23, "end_hour": 0}}"#,
            u16::MAX
        ),
    )
    .unwrap();

    let loaded = load_user_desktop_state_from(tmp.path());
    assert_eq!(loaded.power.lock_minutes, 0);
    assert_eq!(loaded.power.screen_minutes, u32::MAX);
    assert_eq!(loaded.power.suspend_minutes, u32::MAX);
    assert!(loaded.night_light.enabled);
    assert_eq!(loaded.night_light.kelvin, u16::MAX);
    assert_eq!(loaded.night_light.start_hour, 23);
    assert_eq!(loaded.night_light.end_hour, 0);
}

#[test]
fn load_user_desktop_state_degrades_missing_and_corrupt_json_without_mutating_files() {
    let tmp = TempTestDir::new("niridesk-state-load");

    // Empty directory yields exact defaults and creates zero files.
    let empty_state = load_user_desktop_state_from(tmp.path());
    assert_eq!(empty_state.language, MigratedLanguageState::default());
    assert_eq!(empty_state.appearance, MigratedAppearanceState::default());
    assert_eq!(empty_state.wallpaper, MigratedWallpaperState::default());
    assert_eq!(empty_state.performance, MigratedPerformanceState::default());
    assert_eq!(empty_state.power, MigratedPowerState::default());
    assert_eq!(empty_state.night_light, MigratedNightLightState::default());
    assert!(empty_state.gpu_app_prefs.is_empty());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

    // Corrupt JSON degrades cleanly without overwriting or deleting the file.
    let corrupt_path = tmp.path().join("appearance.json");
    let raw_corrupt = "{not valid json";
    fs::write(&corrupt_path, raw_corrupt).unwrap();

    // Partial valid JSON keeps explicit values and fills typed defaults for omitted fields.
    fs::write(tmp.path().join("power.json"), r#"{"lock_minutes": 42}"#).unwrap();
    fs::write(
        tmp.path().join("gpu_app_prefs.json"),
        r#"{
            "steam.desktop": {"mode": "dgpu"},
            "browser.desktop": {"mode": "integrated"},
            "notes.desktop": {"mode": "auto"},
            "mystery.desktop": {"mode": "warp-drive"}
        }"#,
    )
    .unwrap();

    let loaded = load_user_desktop_state_from(tmp.path());
    assert_eq!(loaded.appearance, MigratedAppearanceState::default());
    assert_eq!(fs::read_to_string(&corrupt_path).unwrap(), raw_corrupt);
    assert_eq!(loaded.power.lock_minutes, 42);
    assert_eq!(loaded.power.screen_minutes, 15);
    assert_eq!(loaded.power.suspend_minutes, 30);
    assert_eq!(loaded.gpu_app_prefs.get("steam.desktop"), Some(&GpuLaunchMode::Dgpu));
    assert_eq!(loaded.gpu_app_prefs.get("browser.desktop"), Some(&GpuLaunchMode::Igpu));
    assert_eq!(loaded.gpu_app_prefs.get("notes.desktop"), Some(&GpuLaunchMode::Auto));
    assert_eq!(loaded.gpu_app_prefs.get("mystery.desktop"), Some(&GpuLaunchMode::Auto));
}

#[test]
fn load_user_desktop_state_degrades_wrong_root_types_symlinks_and_oversized_json() {
    let tmp = TempTestDir::new("niridesk-state-strict");

    // Symlink pointing at a valid JSON file must be refused by `no_follow = true`.
    let real_target = tmp.path().join("real-appearance.json");
    fs::write(&real_target, r#"{"preset": "should-not-load"}"#).unwrap();
    symlink(&real_target, tmp.path().join("appearance.json")).unwrap();

    // Wrong JSON root types degrade cleanly to defaults.
    // NOTE: serde derives accept positional JSON arrays for structs, so `[1, 2, 3]` would hydrate
    // MigratedPowerState { lock_minutes: 1, screen_minutes: 2, suspend_minutes: 3 } instead of
    // defaulting; use incompatible types here and verify the positional quirk separately.
    fs::write(tmp.path().join("language.json"), r#""not-an-object""#).unwrap();
    fs::write(tmp.path().join("power.json"), r#"["bad", "type", "array"]"#).unwrap();
    fs::write(tmp.path().join("night-light.json"), r#"null"#).unwrap();
    fs::write(tmp.path().join("wallpaper.json"), r#"42"#).unwrap();
    fs::write(tmp.path().join("gpu_app_prefs.json"), r#"[]"#).unwrap();

    // Oversized JSON (> 4 MiB limit in read_json_or_default) degrades cleanly to default.
    let mut oversized = String::from(r#"{"mode": ""#);
    oversized.push_str(&"a".repeat(4 * 1024 * 1024 + 16));
    oversized.push_str(r#""}"#);
    fs::write(tmp.path().join("performance.json"), oversized).unwrap();

    let loaded = load_user_desktop_state_from(tmp.path());
    assert_eq!(loaded.appearance, MigratedAppearanceState::default());
    assert_eq!(loaded.language, MigratedLanguageState::default());
    assert_eq!(loaded.power, MigratedPowerState::default());
    assert_eq!(loaded.night_light, MigratedNightLightState::default());
    assert_eq!(loaded.wallpaper, MigratedWallpaperState::default());
    assert_eq!(loaded.performance, MigratedPerformanceState::default());
    assert!(loaded.gpu_app_prefs.is_empty());
}

#[test]
fn load_and_migrate_legacy_state_imports_once_and_sets_sentinel() {
    let tmp = TempTestDir::new("niridesk-state-migrate");
    let store = StateStore::open_in_memory().expect("open in-memory store");

    fs::write(
        tmp.path().join("notification_history.json"),
        r#"[
            {
                "id": 2,
                "app_name": "AppTwo",
                "icon": "icon-2",
                "summary": "Newest",
                "body": "Second body",
                "category": "system",
                "urgency": 2,
                "timestamp": 200.5
            },
            {
                "id": 1,
                "app_name": "AppOne",
                "icon": "icon-1",
                "summary": "OlderZeroTs",
                "body": "First body",
                "category": "general",
                "urgency": 0,
                "timestamp": -5.0
            }
        ]"#,
    )
    .unwrap();

    let (_state, imported) =
        load_and_migrate_legacy_state(tmp.path(), &store).expect("first migration");
    assert_eq!(imported, 2);
    assert_eq!(
        store.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("2")
    );

    let rows = store.list_notifications(10, false).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].summary, "Newest");
    assert_eq!(rows[0].external_id, Some(2));
    assert_eq!(rows[0].timestamp_ms, 200_500);
    assert!(rows[0].read);
    assert_eq!(rows[1].summary, "OlderZeroTs");
    assert_eq!(rows[1].timestamp_ms, 0);
    assert!(rows[1].read);

    // Second invocation must be strictly idempotent even with the JSON file still on disk.
    let (_state2, imported_again) =
        load_and_migrate_legacy_state(tmp.path(), &store).expect("second migration");
    assert_eq!(imported_again, 0);
    assert_eq!(store.list_notifications(10, false).unwrap().len(), 2);
}

#[test]
fn load_and_migrate_legacy_state_handles_corrupt_missing_empty_sentinel_and_symlink() {
    // Corrupt JSON -> 0 imported, sentinel "0".
    let tmp_corrupt = TempTestDir::new("niridesk-state-migrate-corrupt");
    let store_corrupt = StateStore::open_in_memory().unwrap();
    fs::write(tmp_corrupt.path().join("notification_history.json"), "not-json").unwrap();
    let (_, imported) = load_and_migrate_legacy_state(tmp_corrupt.path(), &store_corrupt).unwrap();
    assert_eq!(imported, 0);
    assert_eq!(
        store_corrupt.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("0")
    );

    // Missing file -> 0 imported, sentinel "0".
    let tmp_missing = TempTestDir::new("niridesk-state-migrate-missing");
    let store_missing = StateStore::open_in_memory().unwrap();
    let (_, imported) = load_and_migrate_legacy_state(tmp_missing.path(), &store_missing).unwrap();
    assert_eq!(imported, 0);
    assert_eq!(
        store_missing.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("0")
    );

    // Empty array -> 0 imported, sentinel "0".
    let tmp_empty = TempTestDir::new("niridesk-state-migrate-empty");
    let store_empty = StateStore::open_in_memory().unwrap();
    fs::write(tmp_empty.path().join("notification_history.json"), "[]").unwrap();
    let (_, imported) = load_and_migrate_legacy_state(tmp_empty.path(), &store_empty).unwrap();
    assert_eq!(imported, 0);
    assert_eq!(
        store_empty.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("0")
    );

    // Pre-existing sentinel skips valid file completely.
    let tmp_skip = TempTestDir::new("niridesk-state-migrate-skip");
    let store_skip = StateStore::open_in_memory().unwrap();
    store_skip.set_meta(LEGACY_NOTIF_MIGRATION_KEY, "99").unwrap();
    fs::write(
        tmp_skip.path().join("notification_history.json"),
        r#"[{"summary": "must-skip"}]"#,
    )
    .unwrap();
    let (_, imported) = load_and_migrate_legacy_state(tmp_skip.path(), &store_skip).unwrap();
    assert_eq!(imported, 0);
    assert!(store_skip.list_notifications(10, false).unwrap().is_empty());

    // Symlink notification_history.json must be refused (`no_follow = true`).
    let tmp_sym = TempTestDir::new("niridesk-state-migrate-sym");
    let store_sym = StateStore::open_in_memory().unwrap();
    let real = tmp_sym.path().join("real-history.json");
    fs::write(&real, r#"[{"summary": "symlink-escape"}]"#).unwrap();
    symlink(&real, tmp_sym.path().join("notification_history.json")).unwrap();
    let (_, imported) = load_and_migrate_legacy_state(tmp_sym.path(), &store_sym).unwrap();
    assert_eq!(imported, 0);
    assert!(store_sym.list_notifications(10, false).unwrap().is_empty());
    assert_eq!(
        store_sym.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("0")
    );
}

#[test]
fn load_and_migrate_legacy_state_timestamp_boundaries_and_overflow() {
    let tmp = TempTestDir::new("niridesk-state-migrate-ts");
    let store = StateStore::open_in_memory().unwrap();
    fs::write(
        tmp.path().join("notification_history.json"),
        r#"[
            {"summary": "huge", "urgency": 255, "timestamp": 1e20},
            {"summary": "subms", "timestamp": 0.0001},
            {"summary": "zero", "timestamp": 0.0},
            {"summary": "negzero", "timestamp": -0.0},
            {"summary": "negbig", "timestamp": -1e12}
        ]"#,
    )
    .unwrap();

    let (_, imported) = load_and_migrate_legacy_state(tmp.path(), &store).unwrap();
    assert_eq!(imported, 5);
    let rows = store.list_notifications(10, false).unwrap();
    let huge = rows.iter().find(|r| r.summary == "huge").unwrap();
    // NOTE: `(item.timestamp * 1000.0) as i64` saturates valid huge JSON floats (e.g. 1e20) to
    // i64::MAX without clamping to a plausible epoch range.
    assert_eq!(huge.timestamp_ms, i64::MAX);
    assert_eq!(huge.external_id, None);
    for label in ["subms", "zero", "negzero", "negbig"] {
        let row = rows.iter().find(|r| r.summary == label).unwrap();
        assert_eq!(row.timestamp_ms, 0, "unexpected ts for {label}");
    }
}

#[test]
fn state_store_preserves_json_and_sanitizes_migrated_bidi_controls_and_unicode_ws() {
    assert_eq!(BIDI_CHARS.len(), 17);
    assert_eq!(UNICODE_WS_CHARS.len(), 18);

    let mut payload = String::new();
    payload.extend(BIDI_CHARS);
    payload.push_str(&all_control_chars());
    payload.extend(UNICODE_WS_CHARS);

    let tmp = TempTestDir::new("niridesk-state-unicode");
    let store = StateStore::open_in_memory().unwrap();

    let lang = MigratedLanguageState {
        ui_language: payload.clone(),
        session_locale: payload.clone(),
    };
    fs::write(tmp.path().join("language.json"), serde_json::to_vec(&lang).unwrap()).unwrap();

    let gpu_prefs = serde_json::json!({
        payload.clone(): { "mode": "dgpu" }
    });
    fs::write(
        tmp.path().join("gpu_app_prefs.json"),
        serde_json::to_vec(&gpu_prefs).unwrap(),
    )
    .unwrap();

    let notif = serde_json::json!([{
        "id": 7,
        "app_name": payload,
        "icon": payload,
        "summary": payload,
        "body": payload,
        "category": payload,
        "urgency": 1,
        "timestamp": 12.5
    }]);
    fs::write(
        tmp.path().join("notification_history.json"),
        serde_json::to_vec(&notif).unwrap(),
    )
    .unwrap();

    let (state, imported) = load_and_migrate_legacy_state(tmp.path(), &store).unwrap();
    assert_eq!(state.language, lang);
    assert_eq!(state.gpu_app_prefs.get(&payload), Some(&GpuLaunchMode::Dgpu));
    assert_eq!(imported, 1);

    let rows = store.list_notifications(10, false).unwrap();
    assert_eq!(rows.len(), 1);
    // StateStore::insert_notification sanitizes single-line and multiline fields, stripping all
    // 17 Bidi chars, 65 control chars, and 18 Unicode whitespace chars down to empty strings.
    assert_eq!(rows[0].app_name, "");
    assert_eq!(rows[0].summary, "");
    assert_eq!(rows[0].body, "");
    assert_eq!(rows[0].category, "");
    assert_eq!(rows[0].app_icon, "");
}
