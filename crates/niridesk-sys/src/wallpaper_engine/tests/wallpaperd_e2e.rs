//! End-to-end integration unit test for native `niridesk-wallpaperd` primary Load, smart
//! pause/lock, live property updates (`SetFitMode`/`SetAudio`/`SetSpeed`/`SetLayer`), `VideoEof`
//! subscriber notification, and ownership-aware shutdown teardown.

use std::fs;
use std::time::Duration;

use niridesk_ipc::PerfMode;

use crate::audio::SinkInputInfo;

use super::super::controller::{WallpaperBackendController, WallpaperRenderAction};
use super::super::policies::{WallpaperLibraryFilter, is_wallpaper_sink_input};
use super::super::scanner::WallpaperKind;
use super::super::state::{WallpaperFitMode, WallpaperPlaylistEntry, WallpaperStateFile};
use super::super::wallpaperd_client::{WallpaperdFitMode, WallpaperdLayer};
use super::{TempTestDir, make_test_item};

#[test]
fn niridesk_wallpaperd_primary_load_pause_live_updates_eof_and_teardown_work_end_to_end() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let unique = TempTestDir::new("niridesk-wallpaperd-wire");

    let sock_path = unique.path().join("niridesk-wallpaperd.sock");
    let state_path = unique.path().join("wallpaper.json");
    let video_a = unique.path().join("clip_a.mp4");
    let video_b = unique.path().join("clip_b.mp4");
    let preview_png = unique.path().join("preview.png");
    fs::write(&video_a, b"mp4-a").unwrap();
    fs::write(&video_b, b"mp4-b").unwrap();
    fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

    let mut item_a = make_test_item(
        "clip-a",
        WallpaperKind::Video,
        &video_a,
        Some(preview_png.clone()),
    );
    item_a.file_size_bytes = 5;
    let mut item_b = make_test_item(
        "clip-b",
        WallpaperKind::Video,
        &video_b,
        Some(preview_png.clone()),
    );
    item_b.file_size_bytes = 5;
    let library = vec![item_a.clone(), item_b.clone()];
    let filter = WallpaperLibraryFilter::default();

    rt.block_on(async {
        let harness = niridesk_wallpaperd::HeadlessDaemonHarness::start_managed(sock_path.clone())
            .await
            .expect("start headless niridesk-wallpaperd harness");

        let mut init_state = WallpaperStateFile::default();
        init_state.playlist.enabled = true;
        init_state.playlist.trigger = "finished".to_string();
        init_state.playlist.order = "sequential".to_string();
        init_state.playlist.items = vec![
            WallpaperPlaylistEntry {
                path: item_a.canonical_key.clone(),
                mode: "live".into(),
            },
            WallpaperPlaylistEntry {
                path: item_b.canonical_key.clone(),
                mode: "live".into(),
            },
        ];
        init_state.audio.volume = 72;
        init_state.audio.muted = false;
        init_state.engine.speed = 1.25;
        init_state.engine.layer = "background".to_string();
        // Per-output override should apply specifically to the synthetic harness output.
        init_state.set_output_fit_mode("SELFTEST-OUT-1", Some(WallpaperFitMode::Cover));

        let mut ctrl = WallpaperBackendController::new(&state_path, init_state);
        ctrl.set_wallpaperd_socket_path(&sock_path);
        ctrl.set_stage_enabled(false);
        let eof_notify = ctrl.wallpaperd_eof_notifier();

        let action = ctrl
            .apply_wallpaper_for_output(&item_a, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
            .await
            .expect("apply video_a via niridesk-wallpaperd");
        match action {
            WallpaperRenderAction::NativeWallpaperd {
                pid,
                video_path,
                backdrop_fallback,
            } => {
                assert_eq!(pid, std::process::id());
                assert_eq!(video_path, video_a);
                assert_eq!(backdrop_fallback.as_deref(), Some(preview_png.as_path()));
            }
            other => panic!("expected NativeWallpaperd, got {other:?}"),
        }
        assert!(ctrl.is_using_wallpaperd());
        assert!(ctrl.has_external_renderer());
        assert!(ctrl.is_playing_video_renderer());

        let st0 = ctrl.wallpaperd_client().status().await.unwrap();
        assert_eq!(
            st0.outputs[0].active_path.as_deref(),
            Some(video_a.to_string_lossy().as_ref())
        );
        assert!(st0.outputs[0].finite_playback);
        assert_eq!(st0.outputs[0].volume, 72);
        assert!(!st0.outputs[0].muted);
        assert!((st0.outputs[0].speed - 1.25).abs() < 1e-6);
        assert_eq!(st0.outputs[0].layer, WallpaperdLayer::Background);
        assert!(!st0.outputs[0].paused);
        assert!(st0.outputs[0].frame_callbacks_active);

        let paused_fs = ctrl.sync_smart_pause(true, PerfMode::Balanced, true).await;
        assert!(paused_fs.paused);
        assert!(ctrl.is_renderer_paused());
        let st_fs = ctrl.wallpaperd_client().status().await.unwrap();
        assert!(st_fs.outputs[0].paused);
        assert!(!st_fs.outputs[0].frame_callbacks_active);

        let paused_lock = ctrl.set_screen_locked(true).await;
        assert!(paused_lock.paused);
        assert!(paused_lock.auto_pause_reasons.iter().any(|r| r == "lock"));
        let still_locked = ctrl.sync_smart_pause(false, PerfMode::Balanced, true).await;
        assert!(still_locked.paused);
        assert_eq!(still_locked.auto_pause_reasons, vec!["lock".to_string()]);

        let resumed = ctrl.set_screen_locked(false).await;
        assert!(!resumed.paused);
        assert!(!ctrl.is_renderer_paused());
        let st_resumed = ctrl.wallpaperd_client().status().await.unwrap();
        assert!(!st_resumed.outputs[0].paused);
        assert!(st_resumed.outputs[0].frame_callbacks_active);

        ctrl.state_mut().clear_output_override("SELFTEST-OUT-1");
        ctrl.state_mut().display.mode = "contain".to_string();
        ctrl.state_mut().audio.volume = 40;
        ctrl.state_mut().audio.muted = true;
        ctrl.state_mut().engine.speed = 1.5;
        ctrl.state_mut().engine.layer = "bottom".to_string();
        assert!(ctrl.apply_display_live(Some((3840, 2160))).await);

        let st_live = ctrl.wallpaperd_client().status().await.unwrap();
        assert_eq!(
            st_live.outputs[0].requested_fit_mode,
            WallpaperdFitMode::Contain
        );
        assert_eq!(st_live.outputs[0].volume, 40);
        assert!(st_live.outputs[0].muted);
        assert!((st_live.outputs[0].speed - 1.5).abs() < 1e-6);
        assert_eq!(st_live.outputs[0].layer, WallpaperdLayer::Bottom);

        let wd_stream = SinkInputInfo {
            index: 10,
            sink_index: 0,
            app_name: "niridesk-wallpaperd".to_string(),
            binary_name: Some("niridesk-wallpaperd".to_string()),
            media_name: None,
            icon_name: None,
            pid: Some(std::process::id()),
            volume_percent: 40,
            muted: false,
            corked: false,
        };
        assert!(is_wallpaper_sink_input(&wd_stream, Some(std::process::id())));
        assert!(!is_wallpaper_sink_input(&wd_stream, None));

        assert!(ctrl.poll_playlist_due(9_999_999, &library, &filter).is_none());
        let notified = eof_notify.notified();
        harness.emit_video_eof("SELFTEST-OUT-1", video_a.to_string_lossy().as_ref());
        tokio::time::timeout(Duration::from_secs(2), notified)
            .await
            .expect("VideoEof must wake notifier instantaneously");
        assert!(ctrl.poll_video_playback_finished().await);
        assert!(
            !ctrl.poll_video_playback_finished().await,
            "cooldown must prevent duplicate advance before Load completes"
        );

        let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
        assert_eq!(next.media_path, video_b);
        let act_b = ctrl
            .apply_wallpaper_for_output(&next, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
            .await
            .expect("load video_b via niridesk-wallpaperd");
        assert!(
            matches!(act_b, WallpaperRenderAction::NativeWallpaperd { ref video_path, .. } if video_path == &video_b)
        );

        let st_b = ctrl.wallpaperd_client().status().await.unwrap();
        assert_eq!(
            st_b.outputs[0].active_path.as_deref(),
            Some(video_b.to_string_lossy().as_ref())
        );

        harness.emit_video_eof("SELFTEST-OUT-1", video_a.to_string_lossy().as_ref());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!ctrl.poll_video_playback_finished().await);

        assert!(!ctrl.wallpaperd_spawned_by_self());
        ctrl.shutdown_on_exit().await;
        assert!(
            ctrl.wallpaperd_client().ping().await.is_ok(),
            "externally owned daemon must not be terminated on shell exit"
        );

        // A same-owner Shell may claim the installed managed generation.
        ctrl.apply_wallpaper_for_output(&item_b, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
            .await.unwrap();
        ctrl.shutdown_on_exit().await;
        harness.stop().await;
        // A manual service may occupy the exact same socket and PID. It
        // remains independent even when playing the same file.
        let harness = niridesk_wallpaperd::HeadlessDaemonHarness::start(sock_path.clone()).await.unwrap();
        let client = ctrl.wallpaperd_client();
        client.load(niridesk_ipc::wallpaper::LoadRequest::new(video_b.to_string_lossy())).await.unwrap();
        let manual = client.status().await.unwrap();
        let previous = ctrl.state().clone();
        assert!(matches!(
            ctrl.apply_wallpaper_for_output(&item_b, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
                .await,
            Err(super::super::WallpaperError::RendererBusy)
        ));
        let mut img_item = make_test_item(
            "img1",
            WallpaperKind::Image,
            &preview_png,
            Some(preview_png.clone()),
        );
        img_item.title = "Static".into();
        img_item.file_size_bytes = 8;
        assert!(matches!(
            ctrl.apply_wallpaper_for_output(&img_item, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
                .await,
            Err(super::super::WallpaperError::RendererBusy)
        ));
        assert_eq!(ctrl.state(), &previous);
        assert_eq!(ctrl.wallpaperd_client().status().await.unwrap(), manual);
        ctrl.shutdown_on_exit().await;
        harness.stop().await;

        let owned_sock = unique.path().join("owned-wallpaperd.sock");
        let owned_harness = niridesk_wallpaperd::HeadlessDaemonHarness::start_managed(owned_sock.clone())
            .await
            .expect("start second headless harness");
        ctrl.set_wallpaperd_socket_path(&owned_sock);
        let _ = ctrl
            .apply_wallpaper_for_output(&item_a, Some("SELFTEST-OUT-1"), Some((3840, 2160)), None)
            .await
            .unwrap();
        ctrl.shutdown_on_exit().await;
        assert!(!ctrl.wallpaperd_spawned_by_self());
        assert!(!ctrl.is_using_wallpaperd());
        assert!(owned_sock.exists());
        assert!(ctrl.wallpaperd_client().ping().await.is_ok());
        owned_harness.stop().await;
    });
}
