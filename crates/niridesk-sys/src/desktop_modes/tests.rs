//! Unit tests for `desktop_modes` profiles, Undo snapshots, diff planner, state sync, and RGB runner.
//!
//! - **What this file owns**: Offline deterministic unit tests exercising temp directories and mock
//!   shell scripts (zero host state mutation).
//! - **Explicitly does NOT own**: Live `niridesk-shell` IPC or hardware HID access.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, PerfMode, RailStyle, ShellStateSnapshot, UiLocale};

use super::planner_io::{
    MAX_SNAPSHOT_FILE_BYTES, read_json_default_bounded, sync_state_files_for_target,
};
use super::rgb_sync::{RGB_SYNC_TIMEOUT, run_rgb_cli_bounded, sync_rgb_for_desktop_mode_in};
use super::*;
use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::fs_safe::private_runtime_or_temp_dir;

fn sample_shell() -> ShellStateSnapshot {
    ShellStateSnapshot {
        dnd_enabled: false,
        idle_inhibited: false,
        rail_visible: true,
        rail_style: RailStyle::FloatingIslands,
        rail_show_telemetry: true,
        perf_mode: PerfMode::Balanced,
        perf_auto: true,
        ..ShellStateSnapshot::default()
    }
}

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
fn snapshot_rejects_symlinks_corrupt_json_wrong_version_and_oversized_files() {
    let dir = private_runtime_or_temp_dir("desktop-modes-sec").unwrap();
    let real = dir.join("real.json");
    let link = dir.join("link.json");
    let corrupt = dir.join("corrupt.json");
    let old_ver = dir.join("old-ver.json");
    let huge = dir.join("huge.json");
    let _ = fs::remove_file(&link);

    let snap = DesktopModeSnapshot::from_runtime(
        DesktopModeProfile::Focus,
        &sample_shell(),
        &MigratedNightLightState::default(),
        None,
    );
    save_desktop_mode_snapshot_to(&real, &snap).unwrap();
    symlink(&real, &link).unwrap();

    // Both read, write, and clear must refuse symlink targets.
    assert!(load_desktop_mode_snapshot_from(&link).is_none());
    assert_eq!(
        save_desktop_mode_snapshot_to(&link, &snap).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        clear_desktop_mode_snapshot_at(&link).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );

    // Corrupt JSON gracefully degrades to None.
    fs::write(&corrupt, b"{not valid json").unwrap();
    assert!(load_desktop_mode_snapshot_from(&corrupt).is_none());

    // Unsupported schema version degrades to None.
    let mut wrong = snap;
    wrong.version = 99;
    fs::write(&old_ver, serde_json::to_vec(&wrong).unwrap()).unwrap();
    assert!(load_desktop_mode_snapshot_from(&old_ver).is_none());

    // Oversized file (> 64 KiB) degrades to None.
    fs::write(&huge, vec![b' '; (MAX_SNAPSHOT_FILE_BYTES + 128) as usize]).unwrap();
    assert!(load_desktop_mode_snapshot_from(&huge).is_none());

    // Missing file degrades to None.
    assert!(load_desktop_mode_snapshot_from(&dir.join("missing.json")).is_none());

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
fn chained_mode_switch_preserves_original_baseline_snapshot() {
    let baseline_shell = ShellStateSnapshot {
        dnd_enabled: false,
        idle_inhibited: false,
        rail_visible: true,
        rail_show_telemetry: true,
        perf_mode: PerfMode::Balanced,
        perf_auto: true,
        ..ShellStateSnapshot::default()
    };
    let baseline_nl = MigratedNightLightState {
        enabled: false,
        kelvin: 4500,
        ..MigratedNightLightState::default()
    };

    let after_focus = DesktopModeSnapshot::next_for_mode(
        None,
        DesktopModeProfile::Focus,
        &baseline_shell,
        &baseline_nl,
        Some("balanced".into()),
    );
    assert_eq!(after_focus.active_mode, DesktopModeProfile::Focus);
    assert!(!after_focus.dnd_enabled);
    assert!(!after_focus.night_light_enabled);

    // Now user switches directly from Focus -> Gaming while Focus state is active.
    let focus_shell = ShellStateSnapshot {
        dnd_enabled: true,
        rail_show_telemetry: false,
        ..baseline_shell
    };
    let focus_nl = MigratedNightLightState {
        enabled: true,
        kelvin: 4200,
        ..baseline_nl
    };
    let after_gaming = DesktopModeSnapshot::next_for_mode(
        Some(after_focus),
        DesktopModeProfile::Gaming,
        &focus_shell,
        &focus_nl,
        Some("performance".into()),
    );
    assert_eq!(after_gaming.active_mode, DesktopModeProfile::Gaming);
    // Must preserve original pre-Focus baseline (not Focus's mutated toggles).
    assert!(!after_gaming.dnd_enabled);
    assert!(!after_gaming.night_light_enabled);
    assert_eq!(after_gaming.night_light_kelvin, 4500);
    assert!(after_gaming.rail_show_telemetry);
    assert_eq!(after_gaming.power_profile.as_deref(), Some("balanced"));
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
fn rgb_sync_silently_skips_when_binary_missing_or_path_nonexistent() {
    assert_eq!(
        sync_rgb_for_desktop_mode_in(
            None,
            None,
            Some(OsStr::new("/nonexistent")),
            "gaming",
            RGB_SYNC_TIMEOUT,
        ),
        Ok(())
    );
    assert_eq!(
        sync_rgb_for_desktop_mode_in(
            None,
            None,
            Some(OsStr::new("/nonexistent")),
            "undo",
            RGB_SYNC_TIMEOUT,
        ),
        Ok(())
    );
    assert_eq!(
        sync_rgb_for_desktop_mode_in(
            None,
            None,
            Some(OsStr::new("/nonexistent")),
            "not-a-mode",
            RGB_SYNC_TIMEOUT,
        ),
        Ok(())
    );
}

#[test]
fn rgb_cli_runner_enforces_env_clear_and_kills_hanging_process_group() {
    let dir = private_runtime_or_temp_dir("desktop-modes-rgb-run").unwrap();
    let ok_bin = dir.join("niridesk-rgb-ok");
    let fail_bin = dir.join("niridesk-rgb-fail");
    let slow_bin = dir.join("niridesk-rgb-slow");
    let leak_check_bin = dir.join("niridesk-rgb-env");
    let env_dump = dir.join("captured_env.txt");

    let mk_script = |p: &Path, body: &str| {
        fs::write(p, body).unwrap();
        let mut perms = fs::metadata(p).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(p, perms).unwrap();
    };

    mk_script(&ok_bin, "#!/bin/sh\nexit 0\n");
    mk_script(&fail_bin, "#!/bin/sh\nexit 2\n");
    mk_script(&slow_bin, "#!/bin/sh\nsleep 5\n");
    // Inspect raw `/proc/self/environ` because bash-as-`/bin/sh` synthesizes an internal
    // default `$PATH` even when `execve` passes an empty `PATH`.
    mk_script(
        &leak_check_bin,
        &format!(
            "#!/bin/sh\n/usr/bin/tr '\\0' '\\n' < /proc/self/environ > '{}'\n",
            env_dump.display()
        ),
    );

    assert!(run_rgb_cli_bounded(&ok_bin, &["rgb", "mode", "focus"], Duration::from_secs(1)).is_ok());
    assert!(run_rgb_cli_bounded(&fail_bin, &["rgb", "mode", "focus"], Duration::from_secs(1)).is_err());
    assert!(
        run_rgb_cli_bounded(&leak_check_bin, &["rgb", "sync-theme"], Duration::from_secs(1)).is_ok(),
        "env dump helper should succeed"
    );
    let captured_env = fs::read_to_string(&env_dump).unwrap();
    assert!(
        !captured_env
            .lines()
            .any(|line| line.starts_with("PATH=") || line.starts_with("LD_PRELOAD=")),
        "env_clear() must strip PATH and LD_PRELOAD from execve envp, got: {captured_env:?}"
    );

    let started = Instant::now();
    let timed_out = run_rgb_cli_bounded(&slow_bin, &["rgb", "mode", "gaming"], Duration::from_millis(120));
    assert!(timed_out.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout must terminate hanging process group promptly"
    );

    // Even when the target exits non-zero or hangs, the fault-isolated wrapper still returns Ok(()).
    let wrapper_dir = dir.join("wrap");
    fs::create_dir_all(&wrapper_dir).unwrap();
    mk_script(&wrapper_dir.join("niridesk-rgb"), "#!/bin/sh\nexit 3\n");
    assert_eq!(
        sync_rgb_for_desktop_mode_in(
            Some(&wrapper_dir),
            None,
            Some(OsStr::new("/nonexistent")),
            "eco",
            Duration::from_secs(1),
        ),
        Ok(())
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

#[test]
fn find_rgb_binary_skips_directories_named_niridesk_rgb() {
    let dir = private_runtime_or_temp_dir("desktop-modes-rgb-dir").unwrap();
    let fake_exe_dir = dir.join("exe");
    let fake_dir_bin = fake_exe_dir.join("niridesk-rgb");
    fs::create_dir_all(&fake_dir_bin).unwrap();
    // Directories carry mode 0o755 (executable/searchable bit) but must NOT be treated as binaries.
    assert_eq!(
        find_rgb_binary_in(
            Some(&fake_exe_dir),
            None,
            Some(OsStr::new("/nonexistent")),
        ),
        None
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn snapshot_sanitizes_power_profile_and_clamps_kelvin_on_capture_and_load() {
    let dir = private_runtime_or_temp_dir("desktop-modes-ppd-sec").unwrap();
    let snap_path = dir.join("tampered.json");
    let nl = MigratedNightLightState {
        enabled: true,
        kelvin: 9999,
        ..MigratedNightLightState::default()
    };
    let bidi_profile = "balanced\u{202E}\r\n\0";
    let captured = DesktopModeSnapshot::from_runtime(
        DesktopModeProfile::Focus,
        &sample_shell(),
        &nl,
        Some(bidi_profile.into()),
    );
    assert_eq!(captured.night_light_kelvin, 6500);
    assert_eq!(captured.power_profile, None);

    let tampered = format!(
        r#"{{
            "version": {DESKTOP_MODE_SNAPSHOT_VERSION},
            "active_mode": "focus",
            "dnd_enabled": false,
            "night_light_enabled": true,
            "night_light_kelvin": 100,
            "idle_inhibit": false,
            "rail_visible": true,
            "power_profile": "power-saver\u202E\n"
        }}"#
    );
    fs::write(&snap_path, tampered).unwrap();
    let loaded = load_desktop_mode_snapshot_from(&snap_path).expect("valid schema loads");
    assert_eq!(loaded.night_light_kelvin, 2500);
    assert_eq!(loaded.power_profile, None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn profiles_aliases_bidi_rejection_and_single_language_metadata() {
    for (alias, expected) in [
        ("work", DesktopModeProfile::Focus),
        ("STUDY", DesktopModeProfile::Focus),
        ("game", DesktopModeProfile::Gaming),
        ("present", DesktopModeProfile::Presentation),
        ("meeting", DesktopModeProfile::Presentation),
        ("saver", DesktopModeProfile::Eco),
    ] {
        assert_eq!(DesktopModeProfile::from_slug(alias), Some(expected));
    }
    for bad in ["", "   ", "focus\u{202E}", "gaming\x07", "eco\0", "turbo"] {
        assert_eq!(DesktopModeProfile::from_slug(bad), None);
        assert_eq!(rgb_args_for_desktop_mode(bad), None);
    }
    for mode in DesktopModeProfile::ALL {
        assert_eq!(mode.target_state().perf_auto, Some(false));
        assert!(!mode.title(UiLocale::ZhCn).chars().any(|c| c.is_ascii_alphabetic()));
        assert!(!mode.description(UiLocale::ZhCn).chars().any(|c| c.is_ascii_alphabetic()));
        assert!(!mode.title(UiLocale::EnUs).chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
        assert!(!mode.description(UiLocale::EnUs).chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
    }
}

#[test]
fn snapshot_recovers_from_empty_truncated_typed_bidi_and_preserves_unknown_fields() {
    let dir = private_runtime_or_temp_dir("desktop-modes-corrupt").unwrap();
    let p = dir.join("snap.json");
    for payload in [
        "",
        "{\"version\":1,\"active_mode\":\"fo",
        "[]",
        "null",
        r#"{"version":1,"active_mode":"turbo","dnd_enabled":false,"night_light_enabled":false,"idle_inhibit":false,"rail_visible":true}"#,
        r#"{"version":1,"active_mode":"focus","dnd_enabled":"yes","night_light_enabled":false,"idle_inhibit":false,"rail_visible":true}"#,
    ] {
        fs::write(&p, payload).unwrap();
        assert!(load_desktop_mode_snapshot_from(&p).is_none(), "accepted {payload:?}");
    }
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let long_prof = "a".repeat(65);
    for bad_ppd in ["   ", "power saver", "eco\nevil", long_prof.as_str()] {
        let raw = serde_json::json!({"version":1,"active_mode":"eco","dnd_enabled":false,"night_light_enabled":true,"idle_inhibit":false,"rail_visible":true,"power_profile":bad_ppd});
        fs::write(&p, raw.to_string()).unwrap();
        assert_eq!(load_desktop_mode_snapshot_from(&p).unwrap().power_profile, None);
    }
    for ch in bidi_all.chars() {
        let raw = serde_json::json!({"version":1,"active_mode":"focus","dnd_enabled":false,"night_light_enabled":true,"idle_inhibit":false,"rail_visible":true,"power_profile":format!("balanced{ch}")});
        fs::write(&p, raw.to_string()).unwrap();
        assert_eq!(load_desktop_mode_snapshot_from(&p).unwrap().power_profile, None);
    }
    fs::write(&p, r#"{"version":1,"active_mode":"presentation","dnd_enabled":true,"night_light_enabled":false,"idle_inhibit":true,"rail_visible":true,"future_key":"ignored"}"#).unwrap();
    assert_eq!(load_desktop_mode_snapshot_from(&p).unwrap().active_mode, DesktopModeProfile::Presentation);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multihop_undo_roundtrip_and_planner_style_auto_unknown_nl_edges() {
    let dir = private_runtime_or_temp_dir("desktop-modes-edges").unwrap();
    let base = ShellStateSnapshot { rail_style: RailStyle::UnifiedSpine, perf_mode: PerfMode::Performance, ..sample_shell() };
    let nl = MigratedNightLightState { enabled: true, kelvin: 3500, ..MigratedNightLightState::default() };
    let s1 = DesktopModeSnapshot::next_for_mode(None, DesktopModeProfile::Focus, &base, &nl, Some("performance".into()));
    let s2 = DesktopModeSnapshot::next_for_mode(Some(s1), DesktopModeProfile::Presentation, &ShellStateSnapshot::default(), &MigratedNightLightState::default(), None);
    let mut s3 = DesktopModeSnapshot::next_for_mode(Some(s2), DesktopModeProfile::Eco, &ShellStateSnapshot::default(), &MigratedNightLightState::default(), None);
    let path = dir.join(DESKTOP_MODE_SNAPSHOT_FILENAME);
    save_desktop_mode_snapshot_to(&path, &s3).unwrap();
    let loaded = load_desktop_mode_snapshot_from(&path).unwrap();
    assert_eq!(loaded.active_mode, DesktopModeProfile::Eco);
    assert_eq!(loaded.rail_style, RailStyle::UnifiedSpine);
    assert_eq!(loaded.perf_mode, PerfMode::Performance);
    assert_eq!(loaded.power_profile.as_deref(), Some("performance"));
    s3.night_light_kelvin = 100;
    assert_eq!(s3.to_restore_target().night_light_kelvin, Some(2500));

    let style_target = DesktopModeTarget { rail_style: Some(RailStyle::FloatingIslands), perf_mode: Some(PerfMode::Performance), perf_auto: Some(false), ..DesktopModeTarget::default() };
    let reqs = plan_desktop_mode_requests(&base, None, &style_target);
    assert!(reqs.contains(&DaemonRequest::SetRailStyle { style: RailStyle::FloatingIslands, show_telemetry: None }));
    assert!(reqs.contains(&DaemonRequest::PerfSet { mode: PerfMode::Performance, auto_enabled: Some(false) }));
    assert!(plan_desktop_mode_requests(&base, None, &DesktopModeProfile::Focus.target_state()).iter().any(|r| matches!(r, DaemonRequest::SetNightLight { enabled: true, .. })));
    let pres_now = ShellStateSnapshot { dnd_enabled: true, idle_inhibited: true, rail_visible: true, rail_show_telemetry: false, perf_mode: PerfMode::Balanced, perf_auto: false, ..base };
    assert!(plan_desktop_mode_requests(&pres_now, Some(false), &DesktopModeProfile::Presentation.target_state()).is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn state_sync_recovers_corrupt_files_isolates_symlinks_and_runner_rejects_bad_paths() {
    let dir = private_runtime_or_temp_dir("desktop-modes-sync-edge").unwrap();
    let victim = dir.join("victim.json");
    fs::write(&victim, "keep").unwrap();
    fs::write(dir.join("performance.json"), "{\"mode\":\"ec").unwrap();
    symlink(&victim, dir.join("night-light.json")).unwrap();
    let mut warnings = Vec::new();
    sync_state_files_for_target(&dir, &DesktopModeProfile::Eco.target_state(), &mut warnings);
    assert!(warnings.iter().any(|w| w.contains("night-light.json")));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    let perf: MigratedPerformanceState = read_json_default_bounded(&dir.join("performance.json"));
    assert_eq!(perf.mode, "eco");
    assert!(run_rgb_cli_bounded(Path::new("relative/niridesk-rgb"), &["rgb"], Duration::from_millis(50)).is_err());
    assert!(run_rgb_cli_bounded(&dir.join("../niridesk-rgb"), &["rgb"], Duration::from_millis(50)).is_err());
    let _ = fs::remove_dir_all(&dir);
}
