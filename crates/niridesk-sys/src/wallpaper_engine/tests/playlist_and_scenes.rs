//! Unit tests for pure-native wallpaper controller orchestration, gaming occlusion pause,
//! curated playlist boundaries and anti-repeat, Workshop static preview fallback, and
//! zero-hardcode DRM connector detection.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use niridesk_ipc::PerfMode;

use super::super::controller::{
    WallpaperBackendController, WallpaperRenderAction, first_connected_drm_output_in,
};
use super::super::policies::WallpaperLibraryFilter;
use super::super::scanner::{
    WallpaperItem, WallpaperKind, WallpaperSource, WallpaperToolchain, scan_wallpaper_roots_isolated,
};
use super::super::state::{
    WallpaperPlaylistEntry, WallpaperSelectionEntry, WallpaperStateFile,
};
use super::{TempTestDir, build_current_thread_rt, make_test_item};

#[test]
fn gaming_pause_only_triggers_when_output_is_occluded() {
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
fn screen_lock_and_gaming_smart_mute_invariants_survive_live_updates() {
    let rt = build_current_thread_rt();
    let mut state = WallpaperStateFile::default();
    state.engine.auto_mute = false;
    state.audio.muted = false;
    let mut ctrl = WallpaperBackendController::new(
        std::env::temp_dir().join("unused-wp-lock-mute.json"),
        state,
    );

    let locked = rt.block_on(ctrl.set_screen_locked(true));
    assert!(locked.paused);
    let after_manual = rt.block_on(ctrl.set_manual_paused(false));
    assert!(after_manual.paused);
    let after_sync = rt.block_on(ctrl.sync_smart_pause(false, PerfMode::Balanced, false));
    assert!(after_sync.paused);
    assert!(ctrl.is_effectively_paused());

    // Gaming smart-mute must remain active in live display updates even when `engine.auto_mute == false`.
    let audio = crate::audio::AudioController::new(false);
    let empty_snap = crate::audio::AudioSnapshot::default();
    let muted = rt.block_on(ctrl.sync_smart_mute(&audio, &empty_snap, PerfMode::Gaming, true));
    assert!(muted);
    assert!(ctrl.effective_muted_for_live_display());

    let unlocked = rt.block_on(ctrl.set_screen_locked(false));
    assert!(!unlocked.paused);
}

#[test]
fn curated_playlist_queue_toggle_order_anti_repeat_and_explicit_clear() {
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
    assert!(state.toggle_playlist_item("/tmp/curated-1.png", "preview"));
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
    assert!(ctrl.select_next_wallpaper(&items, &filter).is_none());
    ctrl.state.playlist.items.clear();
    let unrestricted = ctrl.select_next_wallpaper(&items, &filter).unwrap();
    assert_eq!(unrestricted.canonical_key, "/tmp/curated-0.png");
}

#[test]
fn curated_entries_require_unambiguous_visible_media_and_matching_modes() {
    let path = PathBuf::from("/virtual/clip.mp4");
    let mut movie = make_test_item("clip", WallpaperKind::Video, &path, None);
    movie.canonical_key = "/virtual/project".to_owned();
    let other = make_test_item("other", WallpaperKind::Image, &path, None);
    let filter = WallpaperLibraryFilter::default();
    let mut controller = WallpaperBackendController::new(
        PathBuf::from("/virtual/unused.json"),
        WallpaperStateFile::default(),
    );
    let entry = |path: &str, mode: &str| WallpaperPlaylistEntry {
        path: path.to_owned(),
        mode: mode.to_owned(),
    };
    let alias = entry("/virtual/clip.mp4", "video");
    controller.state.playlist.items = vec![alias.clone()];
    let only_movie = std::slice::from_ref(&movie);
    assert_eq!(
        controller.select_next_wallpaper(only_movie, &filter),
        Some(&movie)
    );
    let only_video = WallpaperLibraryFilter {
        kind: Some(WallpaperKind::Video),
        ..Default::default()
    };
    for library in [
        [movie.clone(), other.clone()],
        [other.clone(), movie.clone()],
    ] {
        assert!(
            controller
                .select_next_wallpaper(&library, &filter)
                .is_none()
        );
        assert!(
            controller
                .select_next_wallpaper(&library, &only_video)
                .is_none()
        );
    }

    // A second alias cannot turn a still-preview choice into a video.
    controller
        .state
        .playlist
        .items
        .push(entry(&movie.canonical_key, "preview"));
    assert!(
        controller
            .select_next_wallpaper(only_movie, &filter)
            .is_none()
    );
    controller.state.playlist.items.reverse();
    assert!(
        controller
            .select_next_wallpaper(only_movie, &filter)
            .is_none()
    );
    for invalid in ["preview", "image", "unknown", ""] {
        controller.state.playlist.items = vec![entry(&movie.canonical_key, invalid)];
        assert!(
            controller
                .select_next_wallpaper(only_movie, &filter)
                .is_none()
        );
    }
    controller.state.playlist.items = vec![alias];
    let mut hidden = movie.clone();
    hidden.source = WallpaperSource::SteamWorkshop;
    hidden.content_rating = "Mature".into();
    controller.state.rating_filter.mature = false;
    let unrelated = make_test_item(
        "local",
        WallpaperKind::Image,
        &PathBuf::from("/virtual/other.png"),
        None,
    );
    assert!(
        controller
            .select_next_wallpaper(&[hidden, unrelated], &filter)
            .is_none()
    );

    let bad = PathBuf::from(std::ffi::OsStr::from_bytes(b"/virtual/bad_\xff.mp4"));
    let ambiguous = make_test_item("bad", WallpaperKind::Video, &bad, None);
    controller.state.playlist.items = vec![entry(&ambiguous.canonical_key, "live")];
    assert!(
        controller
            .select_next_wallpaper(&[ambiguous], &filter)
            .is_none()
    );
}

#[test]
fn legacy_project_queue_entries_remain_static_and_need_a_preview() {
    let path = PathBuf::from("/virtual/scene");
    let preview = PathBuf::from("/virtual/scene/preview.png");
    let mut state = WallpaperStateFile::default();
    state.toggle_playlist_item("/virtual/scene", "live");
    let mut controller =
        WallpaperBackendController::new(PathBuf::from("/virtual/unused.json"), state);
    let filter = WallpaperLibraryFilter::default();
    for kind in [WallpaperKind::Scene, WallpaperKind::Web] {
        let mut item = make_test_item("sample", kind, &path, None);
        assert!(
            controller
                .select_next_wallpaper(std::slice::from_ref(&item), &filter)
                .is_none()
        );
        item.preview_path = Some(preview.clone());
        assert_eq!(
            controller.select_next_wallpaper(std::slice::from_ref(&item), &filter),
            Some(&item)
        );
    }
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
}

#[test]
fn workshop_scene_uses_static_preview_and_aur_backends_are_retired() {
    let detected = WallpaperToolchain::detect();
    assert!(!detected.mpvpaper);
    assert!(!detected.linux_wallpaperengine);

    let legacy: WallpaperToolchain =
        serde_json::from_str(r#"{"mpvpaper":true,"linux_wallpaperengine":false,"ffmpeg":true}"#)
            .unwrap();
    assert!(!legacy.niridesk_wallpaperd);
    assert!(!legacy.has_video_backend());
    assert_eq!(
        WallpaperBackendController::backend_install_hint("linux-wallpaperengine"),
        ""
    );
    assert_eq!(
        WallpaperBackendController::backend_install_hint("niridesk-wallpaperd"),
        ""
    );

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
fn drm_output_resolution_never_hardcodes_dp6() {
    let drm_dir = TempTestDir::new("niridesk-drm-test");
    fs::create_dir_all(drm_dir.path().join("card0-HDMI-A-1")).unwrap();
    fs::create_dir_all(drm_dir.path().join("card0-eDP-1")).unwrap();
    fs::write(drm_dir.path().join("card0-HDMI-A-1/status"), "disconnected\n").unwrap();
    fs::write(drm_dir.path().join("card0-eDP-1/status"), "connected\n").unwrap();
    assert_eq!(
        first_connected_drm_output_in(drm_dir.path()).as_deref(),
        Some("eDP-1")
    );
}

#[test]
fn read_bounded_project_json_and_pid_guard_reject_unsafe_inputs() {
    use super::super::{is_process_alive, read_bounded_project_json};

    assert!(!is_process_alive(0));
    assert!(!is_process_alive(1));
    assert!(!is_process_alive((i32::MAX as u32) + 1));
    assert!(!is_process_alive(u32::MAX));

    let dir = TempTestDir::new("niridesk-wp-bounded-json");
    let valid = dir.path().join("project.json");
    let body = r#"{"title":"Safe","type":"scene"}"#;
    fs::write(&valid, body).unwrap();
    let (meta, text) = read_bounded_project_json(&valid).expect("valid regular project.json");
    assert!(meta.is_file());
    assert_eq!(meta.len(), body.len() as u64);
    assert_eq!(text, body);

    let sym = dir.path().join("sym.json");
    symlink(&valid, &sym).unwrap();
    assert!(read_bounded_project_json(&sym).is_none());
    assert!(read_bounded_project_json(dir.path()).is_none());

    let big = dir.path().join("big.json");
    fs::write(&big, vec![b' '; 2_000_001]).unwrap();
    assert!(read_bounded_project_json(&big).is_none());
}
