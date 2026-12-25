//! Focused unit tests for `apps_and_store::state_store`.
//!
//! - **What this file owns**: Isolated temp-dir / in-memory SQLite tests covering schema defaults,
//!   partial/corrupt JSON degradation, `resolved_static_backdrop` precedence, `PerfMode` and
//!   `GpuLaunchMode` fallback parsing, and idempotent `notification_history.json` migration.
//! - **Explicitly does NOT own**: Live host `~/.local/state/niridesk` read-only checks
//!   (`apps_and_store/tests/scanner_and_state.rs`).

use std::fs;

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
    assert!(perf.auto_dynamic && perf.gaming_vrr && perf.gaming_low_latency_audio);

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

    // Neither file exists on disk, non-empty fallback -> returns fallback PathBuf.
    let missing_primary = tmp.path().join("missing-primary.png");
    let raw_fb_only = MigratedWallpaperState {
        selection: WallpaperSelection {
            path: missing_primary.to_string_lossy().into_owned(),
            mode: "live".into(),
            fallback: Some(missing_fb.to_string_lossy().into_owned()),
        },
        ..Default::default()
    };
    assert_eq!(raw_fb_only.resolved_static_backdrop(), Some(missing_fb));

    // Empty selection -> None.
    assert_eq!(MigratedWallpaperState::default().resolved_static_backdrop(), None);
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
            "notes.desktop": {"mode": "auto"}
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
fn load_and_migrate_legacy_state_handles_corrupt_history_and_records_zero_sentinel() {
    let tmp = TempTestDir::new("niridesk-state-migrate-corrupt");
    let store = StateStore::open_in_memory().expect("open in-memory store");
    fs::write(tmp.path().join("notification_history.json"), "not-json").unwrap();

    let (_state, imported) =
        load_and_migrate_legacy_state(tmp.path(), &store).expect("corrupt migration");
    assert_eq!(imported, 0);
    assert_eq!(
        store.get_meta(LEGACY_NOTIF_MIGRATION_KEY).unwrap().as_deref(),
        Some("0")
    );
}
