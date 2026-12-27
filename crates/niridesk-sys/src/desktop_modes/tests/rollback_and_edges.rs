//! Unit tests for `desktop_modes` rollback invariants, security guards, corruption recovery, and RGB runner edge cases.
//!
//! - **Owns**: Offline adversarial/edge tests for symlinks, corrupt snapshots, multi-hop undo, and bounded RGB runner.
//! - **Does NOT own**: Live `niridesk-shell` IPC or hardware HID access.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, PerfMode, RailStyle, ShellStateSnapshot, UiLocale};

use super::sample_shell;
use crate::apps_and_store::{MigratedNightLightState, MigratedPerformanceState};
use crate::desktop_modes::planner_io::{
    MAX_SNAPSHOT_FILE_BYTES, read_json_default_bounded, sync_state_files_for_target,
};
use crate::desktop_modes::rgb_sync::{
    RGB_SYNC_TIMEOUT, run_rgb_cli_bounded, sync_rgb_for_desktop_mode_in,
};
use crate::desktop_modes::*;
use crate::fs_safe::private_runtime_or_temp_dir;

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
