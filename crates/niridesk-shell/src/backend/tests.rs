//! Isolated unit test suite for `crates/niridesk-shell/src/backend/`.
//!
//! Validates pure geometry/output helpers, clean ephemeral backend worker startup and shutdown
//! acknowledgement, wallpaper render action dispatch and local file resolution, `systemd-run`
//! transient `app.slice` Studio launch spec isolation & fallback, and executable PATH discovery
//! without mutating host state or requiring live Wayland/D-Bus daemons.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_ipc::StudioTab;
use niridesk_sys::{
    BrightnessController, NiriLiveState, NiriLogicalOutput, NiriOutput, NiriOutputMode, NiriWindow,
    NiriWindowLayout, NiriWorkspace, UserDesktopState, WallpaperKind, WallpaperLibrarySnapshot,
    WallpaperRenderAction, WallpaperStateFile,
};
use tokio::sync::{mpsc, oneshot};

use super::launchers::{
    build_studio_launch_spec, build_studio_launch_spec_for_activation,
    build_studio_welcome_launch_spec, executable_in_path, should_spawn_cold_studio,
};
use super::run_backend_worker;
use super::telemetry_workers::{has_adjacent_window_on_active_workspace, primary_output_dims};
use super::wallpaper::{dispatch_wallpaper_render_action, resolve_wallpaper_item_for_path};
use crate::state::{BackendCommand, UiEvent};

#[test]
fn primary_output_dims_handles_rotation_logical_fallback_and_missing_output() {
    let mut outputs = HashMap::new();
    assert_eq!(primary_output_dims(Some("DP-6"), &outputs), None);

    outputs.insert(
        "DP-6".to_string(),
        NiriOutput {
            name: "DP-6".to_string(),
            make: String::new(),
            model: String::new(),
            serial: None,
            physical_size: None,
            modes: vec![NiriOutputMode {
                width: 3840,
                height: 2160,
                refresh_rate: 160_000,
                is_preferred: true,
            }],
            current_mode: Some(0),
            is_custom_mode: false,
            vrr_supported: true,
            vrr_enabled: true,
            logical: Some(NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 3072,
                height: 1728,
                scale: 1.25,
                transform: "Normal".to_string(),
            }),
        },
    );
    assert_eq!(
        primary_output_dims(Some("DP-6"), &outputs),
        Some((3840, 2160))
    );

    // Rotated 90° flips mode dimensions cleanly.
    outputs
        .get_mut("DP-6")
        .unwrap()
        .logical
        .as_mut()
        .unwrap()
        .transform = "90".to_string();
    assert_eq!(
        primary_output_dims(Some("DP-6"), &outputs),
        Some((2160, 3840))
    );

    // When `current_mode` is missing, falls back to logical dimensions.
    let dp = outputs.get_mut("DP-6").unwrap();
    dp.current_mode = None;
    assert_eq!(
        primary_output_dims(Some("DP-6"), &outputs),
        Some((3072, 1728))
    );
}

#[test]
fn ephemeral_backend_shutdown_unwinds_and_acknowledges_cleanly() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (_notif_tx, notif_rx) = mpsc::unbounded_channel();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let brightness = BrightnessController::unavailable();
        let worker = tokio::spawn(run_backend_worker(
            true,
            UserDesktopState::default(),
            brightness,
            cmd_rx,
            notif_rx,
            ui_tx,
        ));

        let (ack_tx, ack_rx) = oneshot::channel();
        cmd_tx.send(BackendCommand::RefreshWirelessBatteries).unwrap();
        cmd_tx.send(BackendCommand::Shutdown(ack_tx)).unwrap();
        tokio::time::timeout(Duration::from_millis(800), ack_rx)
            .await
            .expect("shutdown ack within 800ms")
            .expect("shutdown ack channel");
        tokio::time::timeout(Duration::from_millis(800), worker)
            .await
            .expect("worker task exit within 800ms")
            .expect("worker join");
    });
}

#[test]
fn dispatch_wallpaper_render_action_handles_native_wallpaperd_cleanly() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    dispatch_wallpaper_render_action(
        WallpaperRenderAction::NativeWallpaperd {
            pid: 4242,
            video_path: PathBuf::from("/wallpapers/miku.mp4"),
            backdrop_fallback: Some(PathBuf::from("/wallpapers/preview.png")),
        },
        &ui_tx,
    );
    match ui_rx.try_recv().expect("expected WallpaperBackdropUpdated") {
        UiEvent::WallpaperBackdropUpdated {
            image_path,
            external_active,
            fallback_notice,
        } => {
            assert_eq!(image_path, Some(PathBuf::from("/wallpapers/preview.png")));
            assert!(external_active);
            assert!(fallback_notice.is_none());
        }
        _ => panic!("expected UiEvent::WallpaperBackdropUpdated"),
    }
}

#[test]
fn dispatch_wallpaper_render_action_handles_native_stage_cleanly() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    dispatch_wallpaper_render_action(
        WallpaperRenderAction::NativeStage {
            pid: 9001,
            image_path: PathBuf::from("/wallpapers/hero.png"),
        },
        &ui_tx,
    );
    match ui_rx.try_recv().expect("expected WallpaperBackdropUpdated") {
        UiEvent::WallpaperBackdropUpdated {
            image_path,
            external_active,
            fallback_notice,
        } => {
            assert_eq!(image_path, Some(PathBuf::from("/wallpapers/hero.png")));
            assert!(external_active);
            assert!(fallback_notice.is_none());
        }
        _ => panic!("expected UiEvent::WallpaperBackdropUpdated"),
    }
}

#[test]
fn adjacent_window_detector_checks_only_active_workspace() {
    let make_ws = |id: u64, is_active: bool| NiriWorkspace {
        id,
        idx: id as u8,
        name: None,
        output: Some("OUT-1".to_string()),
        is_urgent: false,
        is_active,
        is_focused: is_active,
        active_window_id: None,
    };
    let make_win = |id: u64, workspace_id: u64| NiriWindow {
        id,
        title: Some("Term".to_string()),
        app_id: Some("Alacritty".to_string()),
        pid: Some(1234),
        workspace_id: Some(workspace_id),
        is_focused: false,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    };

    // Empty workspace -> false.
    let mut live = NiriLiveState {
        workspaces: vec![make_ws(1, true), make_ws(2, false)],
        ..NiriLiveState::default()
    };
    assert!(!has_adjacent_window_on_active_workspace(&live));

    // Window only on inactive workspace -> false.
    live.windows.insert(10, make_win(10, 2));
    assert!(!has_adjacent_window_on_active_workspace(&live));

    // Window on active workspace -> true.
    live.windows.insert(11, make_win(11, 1));
    assert!(has_adjacent_window_on_active_workspace(&live));
}

#[test]
fn studio_launch_spec_isolates_with_systemd_run_scope_and_falls_back_gracefully() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = env::temp_dir().join(format!(
        "niridesk-studio-scope-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let systemd_run = tmp.join("systemd-run");
    std::fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();

    let bin = Path::new("/usr/local/bin/niridesk-studio");
    let path_str = tmp.to_string_lossy();

    // Non-executable `systemd-run` falls back to direct binary invocation
    std::fs::set_permissions(&systemd_run, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!executable_in_path("systemd-run", Some(path_str.as_ref())));
    let direct = build_studio_launch_spec(
        bin,
        Some(StudioTab::AudioCapture),
        Some("audio-mixer"),
        Some(path_str.as_ref()),
        true,
    );
    assert!(!direct.use_systemd_scope);
    assert_eq!(direct.program, "/usr/local/bin/niridesk-studio");
    assert_eq!(
        direct.args,
        vec!["--tab", "audio-capture", "--card", "audio-mixer"]
    );

    // Executable `systemd-run` + active user systemd uses `--user --scope --slice=app.slice`
    // and forwards both `--tab` and validated `--card` cleanly (rejecting invalid card IDs).
    std::fs::set_permissions(&systemd_run, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(executable_in_path("systemd-run", Some(path_str.as_ref())));
    let scoped = build_studio_launch_spec(
        bin,
        Some(StudioTab::AudioCapture),
        Some("audio-mixer"),
        Some(path_str.as_ref()),
        true,
    );
    assert!(scoped.use_systemd_scope);
    assert_eq!(scoped.program, "systemd-run");
    assert_eq!(
        scoped.args,
        vec![
            "--user",
            "--scope",
            "--slice=app.slice",
            "--quiet",
            "--collect",
            "--",
            "/usr/local/bin/niridesk-studio",
            "--tab",
            "audio-capture",
            "--card",
            "audio-mixer",
        ]
    );

    // Warm activation bypasses `systemd-run --scope` overhead (primary instance already lives in
    // `app.slice`) while cold launches stay isolated in `app.slice`.
    let cold_spec = build_studio_launch_spec_for_activation(
        bin,
        Some(StudioTab::PerformanceGaming),
        Some("perf-cockpit"),
        Some(path_str.as_ref()),
        true,
        false,
    );
    assert!(cold_spec.use_systemd_scope);
    assert_eq!(cold_spec.program, "systemd-run");

    let warm_spec = build_studio_launch_spec_for_activation(
        bin,
        Some(StudioTab::PerformanceGaming),
        Some("perf-cockpit"),
        Some(path_str.as_ref()),
        true,
        true,
    );
    assert!(!warm_spec.use_systemd_scope);
    assert_eq!(warm_spec.program, "/usr/local/bin/niridesk-studio");
    assert_eq!(
        warm_spec.args,
        vec!["--tab", "performance-gaming", "--card", "perf-cockpit"]
    );

    assert!(should_spawn_cold_studio(0, false));
    assert!(!should_spawn_cold_studio(4321, false));
    assert!(!should_spawn_cold_studio(0, true));

    // Inactive user systemd falls back cleanly and rejects invalid card IDs
    let inactive = build_studio_launch_spec(
        bin,
        None,
        Some("INVALID/ID"),
        Some(path_str.as_ref()),
        false,
    );
    assert!(!inactive.use_systemd_scope);
    assert_eq!(inactive.program, "/usr/local/bin/niridesk-studio");
    assert!(inactive.args.is_empty());

    // OOBE welcome launch spec: cold uses systemd app.slice scope, warm/fallback runs direct
    let welcome_cold = build_studio_welcome_launch_spec(bin, Some(path_str.as_ref()), true);
    assert!(welcome_cold.use_systemd_scope);
    assert_eq!(welcome_cold.program, "systemd-run");
    assert!(welcome_cold.args.ends_with(&[
        "/usr/local/bin/niridesk-studio".to_string(),
        "--welcome".to_string(),
    ]));
    let welcome_direct = build_studio_welcome_launch_spec(bin, Some(path_str.as_ref()), false);
    assert!(!welcome_direct.use_systemd_scope);
    assert_eq!(welcome_direct.program, "/usr/local/bin/niridesk-studio");
    assert_eq!(welcome_direct.args, vec!["--welcome"]);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn resolve_wallpaper_item_for_local_video_and_image_files() {
    let tmp = env::temp_dir().join(format!("niridesk-wp-resolve-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let mp4 = tmp.join("cyber.mp4");
    let png = tmp.join("horizon.png");
    std::fs::write(&mp4, b"video").unwrap();
    std::fs::write(&png, b"image").unwrap();

    let lib = WallpaperLibrarySnapshot::default();
    let st = WallpaperStateFile::default();

    let vid_item =
        resolve_wallpaper_item_for_path(&mp4.to_string_lossy(), &lib, &st).expect("video item");
    assert_eq!(vid_item.kind, WallpaperKind::Video);
    assert!(vid_item.preview_path.is_none());

    let img_item =
        resolve_wallpaper_item_for_path(&png.to_string_lossy(), &lib, &st).expect("image item");
    assert_eq!(img_item.kind, WallpaperKind::Image);
    assert_eq!(img_item.preview_path, Some(png));

    assert!(resolve_wallpaper_item_for_path("   ", &lib, &st).is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}
