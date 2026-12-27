//! Unit tests for `desktop_modes` presets, snapshot round-trips, diff planner, state sync, and RGB CLI discovery.
//!
//! - **Owns**: Happy-path and contract tests for profiles, planner diffs, state file sync, and RGB arg mapping.
//! - **Does NOT own**: Live `niridesk-shell` IPC or hardware HID access.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use niridesk_ipc::{DaemonRequest, PerfMode, RailStyle, ShellStateSnapshot, UiLocale};

use super::sample_shell;
use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::desktop_modes::planner_io::{read_json_default_bounded, sync_state_files_for_target};
use crate::desktop_modes::*;
use crate::fs_safe::private_runtime_or_temp_dir;

#[test]
fn profile_slugs_round_trip_and_expose_valid_metadata() {
    for mode in DesktopModeProfile::ALL {
        assert_eq!(DesktopModeProfile::from_slug(mode.as_slug()), Some(mode));
        assert!(!mode.icon_name().is_empty());
        assert!(!mode.icon_fallback().is_empty());
        for loc in UiLocale::ALL {
            assert!(!mode.title(loc).trim().is_empty());
            assert!(!mode.description(loc).trim().is_empty());
        }
    }
    assert_eq!(DesktopModeProfile::from_slug("focus"), Some(DesktopModeProfile::Focus));
    assert_eq!(DesktopModeProfile::from_slug("BATTERY"), Some(DesktopModeProfile::Eco));
    assert_eq!(DesktopModeProfile::from_slug("unknown-mode"), None);
}

#[test]
fn snapshot_round_trip_enforces_0600_and_restore_target() {
    let dir = private_runtime_or_temp_dir("desktop-modes-rt").unwrap();
    let path = dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    let _ = fs::remove_file(&path);

    let shell = sample_shell();
    let nl = MigratedNightLightState {
        enabled: false,
        kelvin: 3800,
        schedule: false,
        start_hour: 21,
        end_hour: 7,
    };
    let snap = DesktopModeSnapshot::from_runtime(
        DesktopModeProfile::Gaming,
        &shell,
        &nl,
        Some("balanced".into()),
    );
    save_desktop_mode_snapshot_to(&path, &snap).unwrap();

    let meta = fs::symlink_metadata(&path).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);

    let loaded = load_desktop_mode_snapshot_from(&path).expect("snapshot should reload");
    assert_eq!(loaded, snap);

    let restore = loaded.to_restore_target();
    assert_eq!(restore.dnd_enabled, Some(false));
    assert_eq!(restore.night_light_enabled, Some(false));
    assert_eq!(restore.night_light_kelvin, Some(3800));
    assert_eq!(restore.idle_inhibit, Some(false));
    assert_eq!(restore.rail_visible, Some(true));
    assert_eq!(restore.rail_style, Some(RailStyle::FloatingIslands));
    assert_eq!(restore.rail_show_telemetry, Some(true));
    assert_eq!(restore.perf_mode, Some(PerfMode::Balanced));
    assert_eq!(restore.perf_auto, Some(true));

    clear_desktop_mode_snapshot_at(&path).unwrap();
    assert!(load_desktop_mode_snapshot_from(&path).is_none());
    // Clearing an already-absent snapshot is an idempotent no-op.
    clear_desktop_mode_snapshot_at(&path).unwrap();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn planner_diffs_toggle_rpcs_precisely_for_gaming_and_restore() {
    let current = sample_shell();
    let reqs = plan_desktop_mode_requests(
        &current,
        Some(true),
        &DesktopModeProfile::Gaming.target_state(),
    );
    assert_eq!(
        reqs,
        vec![
            DaemonRequest::DoNotDisturbToggle,
            DaemonRequest::IdleToggle,
            DaemonRequest::BarToggle,
            DaemonRequest::SetNightLight {
                enabled: false,
                kelvin: None,
            },
            DaemonRequest::PerfSet {
                mode: PerfMode::Gaming,
                auto_enabled: Some(false),
            },
        ]
    );

    // Running the same planner when the shell already matches Gaming produces 0 requests!
    let gaming_now = ShellStateSnapshot {
        dnd_enabled: true,
        idle_inhibited: true,
        rail_visible: false,
        perf_mode: PerfMode::Gaming,
        perf_auto: false,
        ..current.clone()
    };
    assert!(
        plan_desktop_mode_requests(
            &gaming_now,
            Some(false),
            &DesktopModeProfile::Gaming.target_state(),
        )
        .is_empty()
    );

    // Restoring from snapshot emits the exact inverse transitions back to baseline.
    let snap = DesktopModeSnapshot::from_runtime(
        DesktopModeProfile::Gaming,
        &current,
        &MigratedNightLightState {
            enabled: true,
            kelvin: 4100,
            ..MigratedNightLightState::default()
        },
        None,
    );
    let restore_reqs =
        plan_desktop_mode_requests(&gaming_now, Some(false), &snap.to_restore_target());
    assert_eq!(
        restore_reqs,
        vec![
            DaemonRequest::DoNotDisturbToggle,
            DaemonRequest::IdleToggle,
            DaemonRequest::BarToggle,
            DaemonRequest::SetNightLight {
                enabled: true,
                kelvin: Some(4100),
            },
            DaemonRequest::PerfSet {
                mode: PerfMode::Balanced,
                auto_enabled: Some(true),
            },
        ]
    );
}

#[test]
fn planner_for_focus_presentation_and_eco_respects_optional_fields() {
    let base = ShellStateSnapshot {
        dnd_enabled: true,
        idle_inhibited: false,
        rail_visible: true,
        rail_style: RailStyle::FloatingIslands,
        rail_show_telemetry: true,
        perf_mode: PerfMode::Balanced,
        perf_auto: false,
        ..ShellStateSnapshot::default()
    };

    // Focus: DND already on, perf already Balanced/manual -> only hides telemetry & turns on Night Light.
    let focus_reqs = plan_desktop_mode_requests(
        &base,
        Some(false),
        &DesktopModeProfile::Focus.target_state(),
    );
    assert_eq!(
        focus_reqs,
        vec![
            DaemonRequest::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(false),
            },
            DaemonRequest::SetNightLight {
                enabled: true,
                kelvin: Some(u32::from(DEFAULT_MODE_WARM_KELVIN)),
            },
        ]
    );

    // Eco: leaves DND and Rail untouched, switches perf to Eco and turns on warm Night Light.
    let eco_reqs = plan_desktop_mode_requests(
        &base,
        Some(false),
        &DesktopModeProfile::Eco.target_state(),
    );
    assert_eq!(
        eco_reqs,
        vec![
            DaemonRequest::SetNightLight {
                enabled: true,
                kelvin: Some(u32::from(DEFAULT_MODE_WARM_KELVIN)),
            },
            DaemonRequest::PerfSet {
                mode: PerfMode::Eco,
                auto_enabled: Some(false),
            },
        ]
    );

    // Presentation: turns on IdleInhibit, hides telemetry, turns off Night Light.
    let pres_reqs = plan_desktop_mode_requests(
        &base,
        Some(true),
        &DesktopModeProfile::Presentation.target_state(),
    );
    assert_eq!(
        pres_reqs,
        vec![
            DaemonRequest::IdleToggle,
            DaemonRequest::SetRailStyle {
                style: RailStyle::FloatingIslands,
                show_telemetry: Some(false),
            },
            DaemonRequest::SetNightLight {
                enabled: false,
                kelvin: None,
            },
        ]
    );
}

#[test]
fn snapshot_deserialize_defaults_missing_optional_fields() {
    let minimal = r#"{
        "active_mode": "focus",
        "dnd_enabled": true,
        "night_light_enabled": false,
        "idle_inhibit": false,
        "rail_visible": true
    }"#;
    let parsed: DesktopModeSnapshot = serde_json::from_str(minimal).unwrap();
    assert_eq!(parsed.version, DESKTOP_MODE_SNAPSHOT_VERSION);
    assert_eq!(parsed.active_mode, DesktopModeProfile::Focus);
    assert_eq!(parsed.night_light_kelvin, DEFAULT_MODE_WARM_KELVIN);
    assert_eq!(parsed.rail_style, RailStyle::FloatingIslands);
    assert!(parsed.rail_show_telemetry);
    assert_eq!(parsed.perf_mode, PerfMode::Balanced);
    assert!(parsed.perf_auto);
    assert!(parsed.power_profile.is_none());
}

#[test]
fn sync_state_files_updates_night_light_and_performance_atomically() {
    let dir = private_runtime_or_temp_dir("desktop-modes-sync").unwrap();
    let mut warnings = Vec::new();
    sync_state_files_for_target(
        &dir,
        &DesktopModeProfile::Eco.target_state(),
        &mut warnings,
    );
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    let nl: MigratedNightLightState =
        read_json_default_bounded(&dir.join("night-light.json"));
    let perf: MigratedPerformanceState =
        read_json_default_bounded(&dir.join("performance.json"));
    assert!(nl.enabled);
    assert_eq!(nl.kelvin, DEFAULT_MODE_WARM_KELVIN);
    assert_eq!(perf.mode, "eco");
    assert_eq!(perf.work_mode, "eco");
    assert!(!perf.auto_dynamic);

    // Gaming must preserve previous `work_mode` ("eco").
    sync_state_files_for_target(
        &dir,
        &DesktopModeProfile::Gaming.target_state(),
        &mut warnings,
    );
    let perf2: MigratedPerformanceState =
        read_json_default_bounded(&dir.join("performance.json"));
    assert_eq!(perf2.mode, "gaming");
    assert_eq!(perf2.work_mode, "eco");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rgb_args_map_all_desktop_modes_and_undo_to_valid_cli_args() {
    assert_eq!(
        rgb_args_for_desktop_mode("focus"),
        Some(["rgb", "mode", "focus"].as_slice())
    );
    assert_eq!(
        rgb_args_for_desktop_mode("GAMING"),
        Some(["rgb", "mode", "gaming"].as_slice())
    );
    assert_eq!(
        rgb_args_for_desktop_mode(" presentation "),
        Some(["rgb", "mode", "presentation"].as_slice())
    );
    assert_eq!(
        rgb_args_for_desktop_mode("Eco"),
        Some(["rgb", "mode", "eco"].as_slice())
    );
    assert_eq!(
        rgb_args_for_desktop_mode("undo"),
        Some(["rgb", "sync-theme"].as_slice())
    );
    assert_eq!(
        rgb_args_for_desktop_mode("restore"),
        Some(["rgb", "sync-theme"].as_slice())
    );
    assert_eq!(rgb_args_for_desktop_mode("unknown"), None);
    assert_eq!(rgb_args_for_desktop_mode(""), None);
}

#[test]
fn find_rgb_binary_prefers_exe_sibling_then_local_bin_then_path_and_skips_non_exec() {
    let dir = private_runtime_or_temp_dir("desktop-modes-rgb-find").unwrap();
    let exe_dir = dir.join("exe");
    let home_dir = dir.join("home");
    let local_bin = home_dir.join(".local/bin");
    let path_dir = dir.join("bin");
    fs::create_dir_all(&exe_dir).unwrap();
    fs::create_dir_all(&local_bin).unwrap();
    fs::create_dir_all(&path_dir).unwrap();

    let mk_file = |p: &Path, mode: u32| {
        fs::write(p, b"#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(p).unwrap().permissions();
        perms.set_mode(mode);
        fs::set_permissions(p, perms).unwrap();
    };

    // Non-executable candidate in exe_dir must be ignored.
    let exe_bin = exe_dir.join("niridesk-rgb");
    mk_file(&exe_bin, 0o644);
    assert_eq!(
        find_rgb_binary_in(
            Some(&exe_dir),
            Some(&home_dir),
            Some(OsStr::new("/nonexistent")),
        ),
        None
    );

    // PATH candidate is discovered when exe sibling and ~/.local/bin are absent/non-exec.
    let path_bin = path_dir.join("niridesk-rgb");
    mk_file(&path_bin, 0o755);
    assert_eq!(
        find_rgb_binary_in(
            Some(&exe_dir),
            Some(&home_dir),
            Some(path_dir.as_os_str()),
        ),
        Some(path_bin.clone())
    );

    // ~/.local/bin takes precedence over PATH.
    let local_rgb = local_bin.join("niridesk-rgb");
    mk_file(&local_rgb, 0o755);
    assert_eq!(
        find_rgb_binary_in(
            Some(&exe_dir),
            Some(&home_dir),
            Some(path_dir.as_os_str()),
        ),
        Some(local_rgb)
    );

    // Executable sibling of current exe takes highest precedence.
    mk_file(&exe_bin, 0o755);
    assert_eq!(
        find_rgb_binary_in(
            Some(&exe_dir),
            Some(&home_dir),
            Some(path_dir.as_os_str()),
        ),
        Some(exe_bin)
    );

    // Relative PATH entries are rejected for safety.
    assert_eq!(
        find_rgb_binary_in(None, None, Some(OsStr::new("relative/bin:/nonexistent"))),
        None
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rgb_args_match_zero_sudo_niridesk_rgb_cli_contract() {
    for action in ["focus", "gaming", "presentation", "eco", "undo", "restore"] {
        let args = rgb_args_for_desktop_mode(action).expect("mapped action");
        assert_eq!(args[0], "rgb");
        assert!(!args.contains(&"sudo"));
        assert!(!args.contains(&"sh"));
        assert!(!args.contains(&"-c"));
        if matches!(action, "undo" | "restore") {
            assert_eq!(args.len(), 2);
            assert_eq!(args[1], "sync-theme");
        } else {
            assert_eq!(args.len(), 3);
            assert_eq!(args[1], "mode");
            assert_eq!(args[2], action);
        }
    }
}
