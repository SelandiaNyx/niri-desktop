//! Unit tests for `mpvpaper` CLI argument generation, IPC socket quoting, ENOENT startup
//! retry, JSON IPC hot-swap (`loadfile`), live property updates, and `Finished` trigger EOF flows.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use niridesk_ipc::PerfMode;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::super::controller::{WallpaperBackendController, WallpaperRenderAction};
use super::super::mpv_ipc::{
    format_mpv_ipc_server_opt, query_mpv_ipc_property_bool, send_mpv_audio_and_speed_properties,
};
use super::super::policies::{
    PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter,
};
use super::super::scanner::WallpaperKind;
use super::super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperPlaylistEntry,
    WallpaperSelectionEntry, WallpaperStateFile,
};
use super::super::command_in_path;
use super::{
    TempTestDir, build_current_thread_rt, make_mock_mpv_renderer, make_test_item,
    spawn_recording_mpv_server, wait_for_recorded_cmd,
};

#[test]
fn playlist_finished_trigger_mpv_args_and_ipc_eof_detection_work() {
    let finite_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
        Some("DP-6"),
        Path::new("/wallpapers/demo.mp4"),
        &WallpaperEnginePrefs::default(),
        &WallpaperAudioConfig::default(),
        &WallpaperDisplayPrefs::default(),
        Some((3840, 2160)),
        Some((3840, 2160)),
        false,
        None,
        true,
    );
    assert!(finite_args[3].contains("loop-file=no"));
    assert!(finite_args[3].contains("keep-open=yes"));

    let loop_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
        Some("DP-6"),
        Path::new("/wallpapers/demo.mp4"),
        &WallpaperEnginePrefs::default(),
        &WallpaperAudioConfig::default(),
        &WallpaperDisplayPrefs::default(),
        Some((3840, 2160)),
        Some((3840, 2160)),
        false,
        None,
        false,
    );
    assert!(loop_args[3].contains("loop-file=inf"));
    assert!(loop_args[3].contains("keep-open=no"));

    let tmp_dir = TempTestDir::new("niridesk-wp-pl-test");
    let tmp_state = tmp_dir.path().join("state.json");
    let mut ctrl = WallpaperBackendController::new(&tmp_state, WallpaperStateFile::default());
    ctrl.configure_playlist_with_trigger(
        true,
        PlaylistTrigger::Finished,
        PlaylistInterval::Min5,
        PlaylistOrder::Shuffle,
    )
    .unwrap();
    let reloaded = WallpaperStateFile::load_from(&tmp_state).unwrap();
    assert!(reloaded.playlist.enabled);
    assert_eq!(reloaded.playlist.trigger, "finished");
    assert_eq!(reloaded.playlist.minutes, 5);
    assert_eq!(reloaded.playlist.order, "random");

    let items = vec![
        make_test_item("v1", WallpaperKind::Video, Path::new("/wp/v1.mp4"), None),
        make_test_item("v2", WallpaperKind::Video, Path::new("/wp/v2.mp4"), None),
    ];

    ctrl.state_mut().paused = true;
    ctrl.note_playlist_step(1_000);
    assert!(
        ctrl.poll_playlist_due(1_000 + 600_000, &items, &WallpaperLibraryFilter::default())
            .is_none()
    );
    ctrl.state_mut().paused = false;
    assert!(
        ctrl.poll_playlist_due(1_000 + 300_000, &items, &WallpaperLibraryFilter::default())
            .is_some()
    );

    let rt = build_current_thread_rt();
    rt.block_on(async {
        let sock_path = tmp_dir.path().join("mock-mpv.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                if let Ok(Some(req)) = lines.next_line().await
                    && req.contains("eof-reached")
                {
                    let _ = w
                        .write_all(b"{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n")
                        .await;
                    let _ = w.flush().await;
                }
            }
        });
        let eof = query_mpv_ipc_property_bool(&sock_path, "eof-reached").await;
        assert_eq!(eof, Some(true));
        let _ = server.await;
    });
}

#[test]
fn mpvpaper_ipc_option_quotes_spaces() {
    let spaced = Path::new("/tmp/niridesk space dir/mpv.sock");
    let args = WallpaperBackendController::build_mpvpaper_args(
        Some("DP-6"),
        Path::new("/wallpapers/niridesk.mp4"),
        &WallpaperEnginePrefs::default(),
        &WallpaperAudioConfig::default(),
        false,
        Some(spaced),
    );
    assert_eq!(args[0], "-l");
    assert_eq!(args[1], "background");
    assert!(args[3].contains("input-ipc-server=\"/tmp/niridesk space dir/mpv.sock\""));

    let ctl_injected = Path::new("/tmp/bad\nline.sock");
    assert!(format_mpv_ipc_server_opt(ctl_injected).is_none());
}

#[test]
fn apply_display_live_handles_finite_loop_and_eof_resume_over_mpv_ipc() {
    let unique_dir = TempTestDir::new("niridesk-wp-live-loop");
    let rt = build_current_thread_rt();
    rt.block_on(async {
        let sock_path = unique_dir.path().join("mock-mpv.sock");
        let (received, server) = spawn_recording_mpv_server(&sock_path, true).await;

        let child = tokio::process::Command::new("true")
            .spawn()
            .expect("spawn dummy exited child");
        let mut ctrl = WallpaperBackendController::new(
            unique_dir.path().join("ctrl-state.json"),
            WallpaperStateFile::default(),
        );
        ctrl.set_wallpaperd_binary_override(Some(None));
        ctrl.active_renderer = Some(make_mock_mpv_renderer(
            child,
            0,
            "test-video".to_string(),
            Some("DP-6".to_string()),
            Some(sock_path.clone()),
            Instant::now(),
        ));

        ctrl.state.playlist.enabled = true;
        ctrl.state.playlist.trigger = "finished".to_string();
        assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

        wait_for_recorded_cmd(&received, r#""loop-file","no""#).await;
        wait_for_recorded_cmd(&received, r#""keep-open",true"#).await;
        received.lock().unwrap().clear();

        ctrl.state.playlist.trigger = "timer".to_string();
        ctrl.state.paused = false;
        assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

        wait_for_recorded_cmd(&received, r#""loop-file","inf""#).await;
        wait_for_recorded_cmd(&received, r#""keep-open",false"#).await;
        wait_for_recorded_cmd(&received, r#"["seek",0,"absolute"]"#).await;
        wait_for_recorded_cmd(&received, r#""pause",false"#).await;

        server.abort();
    });
}

#[test]
fn hotswap_mpvpaper_video_sends_loadfile_and_updates_renderer_without_respawn() {
    let unique_dir = TempTestDir::new("niridesk-wp-hotswap");
    let video_a = unique_dir.path().join("a.mp4");
    let video_b = unique_dir.path().join("b \"spaced\".mp4");
    fs::write(&video_a, b"vid-a").unwrap();
    fs::write(&video_b, b"vid-b").unwrap();

    let rt = build_current_thread_rt();
    rt.block_on(async {
        let sock_path = unique_dir.path().join("mock-mpv-hotswap.sock");
        let (received, server) = spawn_recording_mpv_server(&sock_path, false).await;

        let child = tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("spawn dummy running child");
        let original_pid = child.id().unwrap();

        let mut ctrl = WallpaperBackendController::new(
            unique_dir.path().join("ctrl-state.json"),
            WallpaperStateFile::default(),
        );
        ctrl.set_wallpaperd_binary_override(Some(None));
        let mut renderer = make_mock_mpv_renderer(
            child,
            original_pid,
            video_a.to_string_lossy().into_owned(),
            Some("DP-6".to_string()),
            Some(sock_path.clone()),
            Instant::now(),
        );
        renderer.last_eof_advance_attempt = Some(Instant::now());
        ctrl.active_renderer = Some(renderer);

        let mut item_b = make_test_item("vid-b", WallpaperKind::Video, &video_b, None);
        item_b.file_size_bytes = 5;

        let action = ctrl
            .try_hotswap_mpvpaper_video(
                &item_b,
                Some("DP-6"),
                Some((3840, 2160)),
                &WallpaperDisplayPrefs::default(),
                None,
            )
            .await
            .expect("video-to-video hot-swap must succeed via mock mpv IPC");
        assert_eq!(
            action,
            WallpaperRenderAction::ExternalMpvpaper {
                pid: original_pid,
                video_path: video_b.clone(),
                backdrop_fallback: None,
            }
        );
        assert_eq!(ctrl.active_renderer_pid(), Some(original_pid));
        assert_eq!(
            ctrl.state().selection.as_ref().map(|s| s.path.as_str()),
            Some(item_b.canonical_key.as_str())
        );

        wait_for_recorded_cmd(&received, "\"loadfile\"").await;
        wait_for_recorded_cmd(&received, "b \\\"spaced\\\".mp4").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"volume\"").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"pause\",false").await;

        {
            let cmds = received.lock().unwrap();
            let load_pos = cmds.iter().position(|c| c.contains("\"loadfile\"")).unwrap();
            let keep_open_pos = cmds.iter().position(|c| c.contains("\"keep-open\"")).unwrap();
            let pause_pos = cmds
                .iter()
                .rposition(|c| c.contains("\"set_property\",\"pause\",false"))
                .unwrap();
            assert_eq!(load_pos, 0, "loadfile must be sent FIRST on EOF hot-swap");
            assert!(keep_open_pos > load_pos && keep_open_pos < pause_pos);
            assert_eq!(
                pause_pos,
                cmds.len() - 1,
                "pause:false must be sent LAST after loop-file/keep-open updates"
            );
        }
        received.lock().unwrap().clear();

        ctrl.state.paused = true;
        assert!(
            ctrl.try_hotswap_mpvpaper_video(
                &item_b,
                Some("DP-6"),
                Some((3840, 2160)),
                &WallpaperDisplayPrefs::default(),
                None,
            )
            .await
            .is_some()
        );
        wait_for_recorded_cmd(&received, "\"set_property\",\"pause\",true").await;
        ctrl.state.paused = false;

        assert!(
            ctrl.try_hotswap_mpvpaper_video(
                &item_b,
                Some("HDMI-A-1"),
                Some((1920, 1080)),
                &WallpaperDisplayPrefs::default(),
                None,
            )
            .await
            .is_none()
        );

        ctrl.stop_external_renderer().await;
        server.abort();
    });
}

#[test]
fn apply_display_live_pushes_volume_mute_and_speed_over_mpv_ipc() {
    let rt = build_current_thread_rt();
    let unique_dir = TempTestDir::new("niridesk-mpv-live-audio-speed");
    let sock_path = unique_dir.path().join("mpv.sock");

    rt.block_on(async {
        let (received, server) = spawn_recording_mpv_server(&sock_path, false).await;

        let child = tokio::process::Command::new("true").spawn().unwrap();
        let pid = child.id().unwrap_or(0);
        let mut state = WallpaperStateFile::default();
        state.audio.volume = 42;
        state.audio.muted = true;
        state.engine.speed = 1.75;
        let mut ctrl = WallpaperBackendController::new(unique_dir.path().join("state.json"), state);
        let mut renderer = make_mock_mpv_renderer(
            child,
            pid,
            "/tmp/a.mp4".into(),
            Some("DP-6".into()),
            Some(sock_path.clone()),
            Instant::now(),
        );
        renderer.auto_probed_via_ipc = true;
        ctrl.active_renderer = Some(renderer);

        assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
        wait_for_recorded_cmd(&received, "\"set_property\",\"volume\",42").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"mute\",true").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"speed\",1.75").await;

        received.lock().unwrap().clear();
        ctrl.state.audio.volume = 85;
        ctrl.state.audio.muted = false;
        ctrl.state.engine.speed = 1.0;
        assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
        wait_for_recorded_cmd(&received, "\"set_property\",\"volume\",85").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"mute\",false").await;
        wait_for_recorded_cmd(&received, "\"set_property\",\"speed\",1.00").await;

        ctrl.stop_external_renderer().await;
        server.abort();
    });
}

#[test]
fn fullscreen_pause_suppresses_finished_playlist_and_mpv_ipc_recovers_from_startup_enoent() {
    let rt = build_current_thread_rt();
    let unique = TempTestDir::new("niridesk-wp-wave15c");
    let sock_path = unique.path().join("late-mpv.sock");

    rt.block_on(async {
        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.trigger = "finished".to_string();
        state.playlist.minutes = 1;
        state.engine.pause_fullscreen = true;
        state.audio.volume = 68;
        let mut ctrl = WallpaperBackendController::new(unique.path().join("state.json"), state);

        let items = vec![make_test_item(
            "v1",
            WallpaperKind::Video,
            Path::new("/tmp/v1.mp4"),
            None,
        )];
        let filter = WallpaperLibraryFilter::default();

        let pause_st = ctrl.sync_smart_pause(true, PerfMode::Balanced, false).await;
        assert!(pause_st.paused);
        assert!(ctrl.is_effectively_paused());
        assert!(ctrl.poll_playlist_due(1_000, &items, &filter).is_none());
        assert!(
            ctrl.poll_playlist_due(1_000 + 120_000, &items, &filter)
                .is_none()
        );
        assert!(!ctrl.poll_video_playback_finished().await);

        ctrl.state.paused = false;
        assert!(ctrl.is_effectively_paused());
        assert!(!ctrl.poll_video_playback_finished().await);
        ctrl.sync_smart_pause(false, PerfMode::Balanced, false).await;

        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rec_srv = Arc::clone(&received);
        let delayed_sock = sock_path.clone();
        let delayed_srv = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let listener = UnixListener::bind(&delayed_sock).unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rec = Arc::clone(&rec_srv);
                tokio::spawn(async move {
                    let mut lines = BufReader::new(stream).lines();
                    while let Ok(Some(req)) = lines.next_line().await {
                        rec.lock().unwrap().push(req);
                    }
                });
            }
        });

        let ok = send_mpv_audio_and_speed_properties(&sock_path, 68, false, 1.25).await;
        assert!(
            ok,
            "transient startup ENOENT must retry and deliver live audio/speed IPC"
        );
        wait_for_recorded_cmd(&received, "\"set_property\",\"speed\",1.25").await;
        assert!(
            received
                .lock()
                .unwrap()
                .iter()
                .any(|c| c.contains("\"set_property\",\"volume\",68"))
        );
        delayed_srv.abort();
    });
}

#[test]
fn finished_trigger_curated_playlist_mpv_ipc_hotswap_and_live_ordering_work_end_to_end() {
    let rt = build_current_thread_rt();
    let unique = TempTestDir::new("niridesk-wp-wave18a");

    let state_path = unique.path().join("wallpaper.json");
    let video_a = unique.path().join("video_a.mp4");
    let video_b = unique.path().join("video_b.mp4");
    fs::write(&video_a, b"dummy-mp4-a").unwrap();
    fs::write(&video_b, b"dummy-mp4-b").unwrap();

    let mut item_a = make_test_item("video_a", WallpaperKind::Video, &video_a, None);
    item_a.file_size_bytes = 11;
    let mut item_b = make_test_item("video_b", WallpaperKind::Video, &video_b, None);
    item_b.file_size_bytes = 11;
    let library = vec![item_a.clone(), item_b.clone()];
    let filter = WallpaperLibraryFilter::default();

    let mut init_state = WallpaperStateFile::default();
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
    init_state.selection = Some(WallpaperSelectionEntry {
        path: item_a.canonical_key.clone(),
        mode: "live".into(),
        fallback: None,
    });
    init_state.audio.volume = 64;
    init_state.audio.muted = false;
    init_state.engine.speed = 1.35;
    init_state.display.mode = "auto".into();

    let mut writer_ctrl = WallpaperBackendController::new(&state_path, init_state);
    writer_ctrl
        .configure_playlist_with_trigger(
            true,
            PlaylistTrigger::Finished,
            PlaylistInterval::Min5,
            PlaylistOrder::Sequential,
        )
        .unwrap();

    let reloaded = WallpaperStateFile::load_from(&state_path).unwrap();
    assert!(reloaded.playlist.enabled);
    assert_eq!(reloaded.playlist.trigger_mode(), PlaylistTrigger::Finished);
    assert_eq!(reloaded.playlist.items.len(), 2);
    assert_eq!(reloaded.audio.volume, 64);
    assert!(!reloaded.audio.muted);
    assert!((reloaded.engine.speed - 1.35).abs() < 1e-6);

    let sock_path = unique.path().join("mpv-lifecycle.sock");

    rt.block_on(async {
        let listener = UnixListener::bind(&sock_path).unwrap();
        let eof_reached = Arc::new(AtomicBool::new(false));
        let recorded_cmds = Arc::new(Mutex::new(Vec::<String>::new()));
        let eof_srv = Arc::clone(&eof_reached);
        let rec_srv = Arc::clone(&recorded_cmds);

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let (reader, mut writer) = stream.into_split();
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.contains("\"get_property\"") && line.contains("\"eof-reached\"") {
                        let val = eof_srv.load(AtomicOrdering::SeqCst);
                        let resp = format!("{{\"data\":{val},\"error\":\"success\"}}\n");
                        let _ = writer.write_all(resp.as_bytes()).await;
                        let _ = writer.flush().await;
                    } else if line.contains("\"get_property\"") && line.contains("\"width\"") {
                        let _ = writer.write_all(b"{\"data\":3840,\"error\":\"success\"}\n").await;
                        let _ = writer.flush().await;
                    } else if line.contains("\"get_property\"") && line.contains("\"height\"") {
                        let _ = writer.write_all(b"{\"data\":2160,\"error\":\"success\"}\n").await;
                        let _ = writer.flush().await;
                    } else {
                        rec_srv.lock().unwrap().push(line);
                    }
                }
            }
        });

        let child = tokio::process::Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let initial_pid = child.id().unwrap();
        let mut ctrl = WallpaperBackendController::new(&state_path, reloaded);
        ctrl.set_wallpaperd_socket_path(unique.path().join("absent-wallpaperd.sock"));
        ctrl.set_wallpaperd_binary_override(Some(None));
        let mut renderer = make_mock_mpv_renderer(
            child,
            initial_pid,
            item_a.canonical_key.clone(),
            Some("DP-6".into()),
            Some(sock_path.clone()),
            Instant::now() - Duration::from_millis(650),
        );
        renderer.media_dims = Some((3840, 2160));
        renderer.auto_probed_via_ipc = true;
        ctrl.active_renderer = Some(renderer);

        assert!(ctrl.poll_playlist_due(5_000_000, &library, &filter).is_none());
        assert!(!ctrl.poll_video_playback_finished().await);

        eof_reached.store(true, AtomicOrdering::SeqCst);
        assert!(ctrl.poll_video_playback_finished().await);
        assert!(
            !ctrl.poll_video_playback_finished().await,
            "cooldown must prevent duplicate advance before swap completes"
        );

        let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
        assert_eq!(next.media_path, video_b);

        let action = if command_in_path("mpvpaper") {
            ctrl.apply_wallpaper_for_output(&next, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap()
        } else {
            let eff = ctrl.state().effective_display_for(Some(&next.canonical_key));
            ctrl.try_hotswap_mpvpaper_video(&next, Some("DP-6"), Some((3840, 2160)), &eff, None)
                .await
                .unwrap()
        };
        match action {
            WallpaperRenderAction::ExternalMpvpaper { pid, video_path, .. } => {
                assert_eq!(pid, initial_pid, "hot-swap must reuse live mpvpaper PID");
                assert_eq!(video_path, video_b);
            }
            other => panic!("expected ExternalMpvpaper hotswap, got {other:?}"),
        }

        let persisted_after = WallpaperStateFile::load_from(&state_path).unwrap();
        assert_eq!(
            persisted_after.selection.as_ref().map(|s| s.path.as_str()),
            Some(item_b.canonical_key.as_str())
        );

        wait_for_recorded_cmd(&recorded_cmds, r#""set_property","pause",false"#).await;

        let cmds = recorded_cmds.lock().unwrap().clone();
        let pos = |needle: &str| {
            cmds.iter()
                .position(|c| c.contains(needle))
                .unwrap_or_else(|| panic!("missing IPC cmd matching `{needle}` in {cmds:?}"))
        };
        let idx_load = pos("\"loadfile\"");
        assert!(cmds[idx_load].contains("video_b.mp4") && cmds[idx_load].contains("\"replace\""));
        let idx_loop = pos(r#""set_property","loop-file","no""#);
        let idx_keep = pos(r#""set_property","keep-open",true"#);
        let idx_vol = pos(r#""set_property","volume",64"#);
        let idx_mute = pos(r#""set_property","mute",false"#);
        let idx_speed = pos(r#""set_property","speed",1.35"#);
        let idx_pause = pos(r#""set_property","pause",false"#);
        assert!(
            idx_load < idx_loop
                && idx_loop < idx_keep
                && idx_keep < idx_vol
                && idx_vol < idx_mute
                && idx_mute < idx_speed
                && idx_speed < idx_pause,
            "unexpected IPC command order: {cmds:?}"
        );

        recorded_cmds.lock().unwrap().clear();
        ctrl.state_mut().audio.volume = 35;
        ctrl.state_mut().audio.muted = true;
        ctrl.state_mut().engine.speed = 1.75;
        assert!(ctrl.apply_display_live(Some((2560, 1440))).await);
        wait_for_recorded_cmd(&recorded_cmds, r#""set_property","speed",1.75"#).await;

        let live_cmds = recorded_cmds.lock().unwrap().clone();
        let pos_live = |needle: &str| {
            live_cmds
                .iter()
                .position(|c| c.contains(needle))
                .unwrap_or_else(|| panic!("missing live IPC cmd `{needle}` in {live_cmds:?}"))
        };
        let v2 = pos_live(r#""set_property","volume",35"#);
        let m2 = pos_live(r#""set_property","mute",true"#);
        let s2 = pos_live(r#""set_property","speed",1.75"#);
        assert!(v2 < m2 && m2 < s2, "unexpected live order: {live_cmds:?}");

        ctrl.stop_external_renderer().await;
        server.abort();
    });
}
