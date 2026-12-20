//! Unit tests for `linux-wallpaperengine` Scene/Web CLI builders, gaming occlusion pause,
//! curated playlist queueing/anti-repeat/fallback, mixed-media resilience, static preview
//! fallback, and zero-hardcode DRM connector detection.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Instant;

use niridesk_ipc::PerfMode;

use super::super::command_in_path;
use super::super::controller::{WallpaperBackendController, WallpaperRenderAction};
use super::super::external_backends::first_connected_drm_output_in;
use super::super::policies::WallpaperLibraryFilter;
use super::super::scanner::{
    WallpaperItem, WallpaperKind, WallpaperSource, WallpaperToolchain, scan_wallpaper_roots_isolated,
};
use super::super::state::{
    WallpaperAudioConfig, WallpaperEnginePrefs, WallpaperFitMode, WallpaperPlaylistEntry,
    WallpaperSelectionEntry, WallpaperStateFile,
};
use super::{TempTestDir, build_current_thread_rt, make_mock_mpv_renderer, make_test_item};

#[test]
fn mpvpaper_and_scene_engine_args_and_gaming_pause_work() {
    let args = WallpaperBackendController::build_mpvpaper_args(
        Some("DP-6"),
        Path::new("/wallpapers/niridesk.mp4"),
        &WallpaperEnginePrefs::default(),
        &WallpaperAudioConfig::default(),
        false,
        None,
    );
    assert_eq!(args[0], "-l");
    assert_eq!(args[1], "background");
    assert_eq!(args[2], "-o");
    assert!(args[3].contains("no-config"));
    assert!(args[3].contains("loop-file=inf"));
    assert!(args[3].contains("hwdec=auto"));
    assert!(args[3].contains("background=color"));
    assert!(args[3].contains("background-color=#0b0f14"));
    assert!(args[3].contains("panscan=1.0"));
    assert!(args[3].contains("video-align-x=0.000"));
    assert!(args[3].contains("video-align-y=0.000"));
    assert_eq!(args[4], "DP-6");
    assert_eq!(args[5], "/wallpapers/niridesk.mp4");

    let mut custom_prefs = WallpaperEnginePrefs::default();
    assert_eq!(custom_prefs.sanitized_layer(), "bottom");
    custom_prefs.particles = false;
    custom_prefs.mouse = true;
    custom_prefs.auto_mute = false;
    let lwe_props = vec![
        ("newproperty2".to_string(), "A1".to_string()),
        ("xray".to_string(), "1".to_string()),
    ];
    let lwe_args = WallpaperBackendController::build_scene_engine_args_full(
        Some("DP-6"),
        Path::new("/wp/3093693276"),
        WallpaperKind::Scene,
        None,
        &custom_prefs,
        &WallpaperAudioConfig::default(),
        WallpaperFitMode::Center,
        false,
        &lwe_props,
    );
    assert_eq!(lwe_args[0], "--layer");
    assert_eq!(lwe_args[1], "bottom");
    assert!(lwe_args.contains(&"--hwdec".to_string()));
    assert!(lwe_args.contains(&"--noautomute".to_string()));
    assert!(lwe_args.contains(&"--disable-particles".to_string()));
    assert!(!lwe_args.contains(&"--no-particles".to_string()));
    assert!(lwe_args.contains(&"--fullscreen-pause-only-active".to_string()));
    assert!(lwe_args.windows(2).any(|w| w == ["--set-property", "xray=1"]));
    assert!(
        lwe_args
            .windows(2)
            .any(|w| w == ["--set-property", "newproperty2=A1"])
    );
    assert!(
        lwe_args
            .windows(4)
            .any(|w| w == ["--screen-root", "DP-6", "--bg", "/wp/3093693276"])
    );
    assert!(
        lwe_args
            .windows(4)
            .any(|w| w == ["--scaling", "fit", "--clamp", "border"])
    );

    custom_prefs.layer = "background".to_string();
    let web_args = WallpaperBackendController::build_scene_engine_args_full(
        Some("DP-6"),
        Path::new("/wp/web1"),
        WallpaperKind::Web,
        None,
        &custom_prefs,
        &WallpaperAudioConfig::default(),
        WallpaperFitMode::Cover,
        true,
        &[],
    );
    assert!(web_args.windows(2).any(|w| w == ["--layer", "background"]));
    assert!(web_args.contains(&"--silent".to_string()));
    assert!(web_args.contains(&"--no-audio-processing".to_string()));
    assert!(web_args.contains(&"--ozone-platform=wayland".to_string()));
    assert!(web_args.contains(&"--mute-audio".to_string()));

    // Visible desktop in Gaming mode must NEVER freeze dynamic wallpaper
    let rt = build_current_thread_rt();
    let mut ctrl = WallpaperBackendController::new(
        std::env::temp_dir().join("unused-wp.json"),
        WallpaperStateFile::default(),
    );
    let unoccluded = rt.block_on(ctrl.sync_smart_pause(false, PerfMode::Gaming, true));
    assert!(!unoccluded.paused);
    let occluded = rt.block_on(ctrl.sync_smart_pause(true, PerfMode::Gaming, true));
    assert!(occluded.paused);
}

#[test]
fn curated_playlist_queue_toggle_order_anti_repeat_and_fallback() {
    let items: Vec<WallpaperItem> = (0..5)
        .map(|i| {
            let p = PathBuf::from(format!("/tmp/curated-{i}.png"));
            let mut item = make_test_item(&format!("id-{i}"), WallpaperKind::Image, &p, None);
            item.title = format!("Item {i}");
            item
        })
        .collect();

    let mut state = WallpaperStateFile::default();
    assert!(!state.is_in_playlist("/tmp/curated-3.png"));
    assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
    assert!(state.is_in_playlist("/tmp/curated-3.png"));
    state.playlist.items.push(WallpaperPlaylistEntry {
        path: "/tmp/curated-3.png".into(),
        mode: "live".into(),
    });
    assert!(!state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
    assert!(!state.is_in_playlist("/tmp/curated-3.png"));

    assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
    assert!(state.toggle_playlist_item("/tmp/curated-1.png", "live"));
    assert!(state.toggle_playlist_item("/tmp/curated-4.png", "preview"));
    state.playlist.enabled = true;
    state.playlist.order = "sequential".to_string();
    let mut ctrl = WallpaperBackendController::new(PathBuf::from("/tmp/none.json"), state);
    let filter = WallpaperLibraryFilter::default();

    let mut seq_order = Vec::new();
    for _ in 0..4 {
        let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
        ctrl.state.selection = Some(WallpaperSelectionEntry {
            path: next.canonical_key.clone(),
            mode: "preview".into(),
            fallback: None,
        });
        seq_order.push(next.canonical_key.clone());
    }
    assert_eq!(
        seq_order,
        vec![
            "/tmp/curated-3.png",
            "/tmp/curated-1.png",
            "/tmp/curated-4.png",
            "/tmp/curated-3.png",
        ]
    );

    ctrl.state.playlist.order = "shuffle".to_string();
    ctrl.scheduler.rng_state = 0xCAFE_BABE_1337_0001;
    for step in 0..15 {
        let prev = ctrl
            .state
            .selection
            .as_ref()
            .map(|s| s.path.clone())
            .unwrap();
        let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
        assert!(
            ctrl.state.is_in_playlist(&next.canonical_key),
            "shuffle step {step} selected unqueued item {}",
            next.canonical_key
        );
        assert_ne!(
            next.canonical_key, prev,
            "back-to-back repeat at step {step}"
        );
        ctrl.state.selection = Some(WallpaperSelectionEntry {
            path: next.canonical_key.clone(),
            mode: "preview".into(),
            fallback: None,
        });
    }

    ctrl.state.playlist.order = "sequential".to_string();
    ctrl.state.selection = None;
    ctrl.scheduler.cursor = 0;
    ctrl.state.playlist.items = vec![WallpaperPlaylistEntry {
        path: "/tmp/nonexistent-item.png".into(),
        mode: "preview".into(),
    }];
    let fallback = ctrl.select_next_wallpaper(&items, &filter).unwrap();
    assert_eq!(fallback.canonical_key, "/tmp/curated-0.png");
}

#[test]
fn mixed_media_finished_trigger_resilience_work() {
    let dir = TempTestDir::new("niridesk-wp-resilience");

    let good_png = dir.path().join("alpha.png");
    fs::write(&good_png, b"\x89PNG\r\n\x1a\n").unwrap();
    let non_utf8 = dir.path().join(std::ffi::OsStr::from_bytes(b"bad_\xff_name.png"));
    fs::write(&non_utf8, b"\x89PNG\r\n\x1a\n").unwrap();
    let broken_link = dir.path().join("broken.png");
    let _ = symlink(dir.path().join("does-not-exist.png"), &broken_link);

    let mut state = WallpaperStateFile::default();
    state.playlist.enabled = true;
    state.playlist.trigger = "finished".to_string();
    state.playlist.minutes = 5;
    state.playlist.order = "sequential".to_string();
    state.playlist.items = vec![
        WallpaperPlaylistEntry {
            path: "/deleted/missing-entry.png".into(),
            mode: "preview".into(),
        },
        WallpaperPlaylistEntry {
            path: good_png.to_string_lossy().into_owned(),
            mode: "preview".into(),
        },
    ];

    let snap = scan_wallpaper_roots_isolated(&state, &[dir.path().to_path_buf()]);
    assert!(snap.items.iter().any(|i| i.media_path == good_png));
    assert!(!snap.items.iter().any(|i| i.media_path == broken_link));

    let mut ctrl = WallpaperBackendController::new(dir.path().join("state.json"), state);
    let filter = WallpaperLibraryFilter::default();
    let next = ctrl.select_next_wallpaper(&snap.items, &filter).unwrap();
    assert_eq!(next.media_path, good_png);

    assert!(ctrl.poll_playlist_due(1_000, &snap.items, &filter).is_none());
    let stepped = ctrl
        .poll_playlist_due(1_000 + 5 * 60_000 + 1, &snap.items, &filter)
        .unwrap();
    assert_eq!(stepped.media_path, good_png);

    let rt = build_current_thread_rt();
    rt.block_on(async {
        let child = tokio::process::Command::new("true").spawn().unwrap();
        let pid = child.id().unwrap_or(0);
        let mut renderer = make_mock_mpv_renderer(
            child,
            pid,
            "vid.mp4".into(),
            Some("DP-6".into()),
            None,
            Instant::now(),
        );
        renderer.media_dims = None;
        ctrl.active_renderer = Some(renderer);
        assert!(
            ctrl.poll_playlist_due(1_000 + 20 * 60_000, &snap.items, &filter)
                .is_none()
        );
        ctrl.stop_external_renderer().await;
    });
}

#[test]
fn workshop_scene_fallback_uses_static_preview_without_aur_install_nag_and_toolchain_is_backcompat() {
    let legacy: WallpaperToolchain =
        serde_json::from_str(r#"{"mpvpaper":true,"linux_wallpaperengine":false,"ffmpeg":true}"#)
            .unwrap();
    assert!(!legacy.niridesk_wallpaperd);
    assert!(!legacy.niridesk_capture);
    assert!(legacy.mpvpaper);
    assert!(legacy.has_video_backend());
    assert_eq!(
        WallpaperBackendController::backend_install_hint("linux-wallpaperengine"),
        ""
    );
    assert_eq!(
        WallpaperBackendController::backend_install_hint("niridesk-wallpaperd"),
        ""
    );

    if command_in_path("linux-wallpaperengine") {
        return;
    }
    let unique = TempTestDir::new("niridesk-scene-preview");
    let preview_png = unique.path().join("preview.png");
    fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

    let mut scene_item = make_test_item(
        "scene-1",
        WallpaperKind::Scene,
        &unique.path().join("scene.pkg"),
        Some(preview_png.clone()),
    );
    scene_item.workshop_id = Some("3031680243".into());
    scene_item.title = "Miku 3D Scene".into();
    scene_item.source = WallpaperSource::SteamWorkshop;
    scene_item.canonical_key = unique.path().to_string_lossy().into_owned();
    scene_item.project_dir = Some(unique.path().to_path_buf());
    scene_item.file_size_bytes = 10;

    let rt = build_current_thread_rt();
    rt.block_on(async {
        let mut ctrl = WallpaperBackendController::new(
            unique.path().join("wallpaper.json"),
            WallpaperStateFile::default(),
        );
        let act = ctrl
            .apply_wallpaper_for_output(&scene_item, Some("DP-6"), Some((3840, 2160)), None)
            .await
            .unwrap();
        assert_eq!(
            act,
            WallpaperRenderAction::NativeGtkCrossfade {
                image_path: preview_png.clone(),
            }
        );
        assert_eq!(
            ctrl.state().selection.as_ref().map(|s| s.mode.as_str()),
            Some("preview")
        );
    });
}

#[test]
fn scene_engine_output_resolution_never_hardcodes_dp6() {
    let drm_dir = TempTestDir::new("niridesk-drm-test");
    fs::create_dir_all(drm_dir.path().join("card0-HDMI-A-1")).unwrap();
    fs::create_dir_all(drm_dir.path().join("card0-eDP-1")).unwrap();
    fs::write(drm_dir.path().join("card0-HDMI-A-1/status"), "disconnected\n").unwrap();
    fs::write(drm_dir.path().join("card0-eDP-1/status"), "connected\n").unwrap();
    assert_eq!(
        first_connected_drm_output_in(drm_dir.path()).as_deref(),
        Some("eDP-1")
    );

    let args = WallpaperBackendController::build_scene_engine_args_full(
        Some("eDP-1"),
        Path::new("/wp/scene"),
        WallpaperKind::Scene,
        None,
        &WallpaperEnginePrefs::default(),
        &WallpaperAudioConfig::default(),
        WallpaperFitMode::Cover,
        false,
        &[],
    );
    assert!(args.windows(2).any(|w| w == ["--screen-root", "eDP-1"]));
}
