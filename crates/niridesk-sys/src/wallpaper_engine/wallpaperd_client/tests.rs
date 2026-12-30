//! Focused unit tests for `wallpaperd_client` sanitization, strict path guards, session
//! polling, live IPC boundaries, and headless wire protocol integration (zero host daemon
//! side effects, zero `env::set_var`, zero hardcoded host paths).

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use niridesk_ipc::wallpaper::MAX_CROSSFADE_MS as WALLPAPERD_MAX_CROSSFADE_MS;
use niridesk_wallpaperd::HeadlessDaemonHarness;

use super::super::WallpaperError;
use super::super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use super::super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
};
use super::super::tests::{TempTestDir, build_current_thread_rt};
use super::sanitize::{
    MAX_MEDIA_PATH_BYTES, MAX_SOCKET_PATH_BYTES, clamp_crossfade_ms, clamp_unit_align,
    clamp_volume, clamp_zoom, sanitize_hwdec_pref, sanitize_hwdec_token, validate_ipc_path,
    validate_runtime_socket_path,
};
use super::session::WallpaperdSession;
use super::{
    ActiveWallpaperdState, WallpaperdFitMode, WallpaperdLayer, to_wallpaperd_fit_mode,
    to_wallpaperd_layer,
};

fn make_video_item(id: &str, media_path: PathBuf) -> WallpaperItem {
    WallpaperItem {
        id: id.to_string(),
        workshop_id: None,
        title: id.to_string(),
        kind: WallpaperKind::Video,
        source: WallpaperSource::Local,
        canonical_key: id.to_string(),
        project_dir: None,
        media_path,
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((1920, 1080)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 0,
        modified_unix_secs: 0,
    }
}

fn make_active_state(pid: u32, video_path: PathBuf, paused: bool) -> ActiveWallpaperdState {
    ActiveWallpaperdState {
        binding: None,
        pid,
        item_key: "k".to_string(),
        video_path,
        output_name: Some("SELFTEST-OUT-1".to_string()),
        effective_mode: WallpaperFitMode::Cover,
        layer: WallpaperdLayer::Background,
        backdrop_fallback: None,
        last_eof_advance_attempt: None,
        paused,
    }
}

#[test]
fn socket_and_media_path_validation_rejects_hazards() {
    let dir = TempTestDir::new("nd-wp-client-paths");
    let valid_sock = dir.path().join("wp.sock");
    assert!(validate_runtime_socket_path(&valid_sock).is_ok());

    // Relative and empty socket paths must be rejected.
    assert!(validate_runtime_socket_path(Path::new("")).is_err());
    assert!(validate_runtime_socket_path(Path::new("relative/wp.sock")).is_err());

    // Exact `sun_path` boundary: 107 bytes accepted, 108 bytes rejected.
    let exact_sock = PathBuf::from(format!("/{}", "a".repeat(MAX_SOCKET_PATH_BYTES - 1)));
    assert_eq!(
        exact_sock.as_os_str().as_bytes().len(),
        MAX_SOCKET_PATH_BYTES
    );
    assert!(validate_runtime_socket_path(&exact_sock).is_ok());

    let long_sock = PathBuf::from(format!("/{}", "a".repeat(MAX_SOCKET_PATH_BYTES)));
    assert_eq!(
        long_sock.as_os_str().as_bytes().len(),
        MAX_SOCKET_PATH_BYTES + 1
    );
    assert!(validate_runtime_socket_path(&long_sock).is_err());

    // Valid non-UTF-8 absolute socket byte string passes path validation.
    let non_utf8_sock = PathBuf::from(OsStr::from_bytes(b"/tmp/\xffwp.sock"));
    assert!(validate_runtime_socket_path(&non_utf8_sock).is_ok());

    // Media path validation rejects empty, overlong, and preserves exact 4096-byte boundary.
    assert!(validate_ipc_path(Path::new(""), "media").is_err());
    let err = validate_ipc_path(Path::new(""), "fallback_image")
        .expect_err("empty fallback path must fail");
    assert!(err.to_string().contains("fallback_image"));

    let exact_media = PathBuf::from(format!("/{}", "m".repeat(MAX_MEDIA_PATH_BYTES - 1)));
    assert_eq!(
        exact_media.as_os_str().as_bytes().len(),
        MAX_MEDIA_PATH_BYTES
    );
    assert!(validate_ipc_path(&exact_media, "media").is_ok());

    let overlong_media = PathBuf::from(format!("/{}", "m".repeat(MAX_MEDIA_PATH_BYTES)));
    assert!(validate_ipc_path(&overlong_media, "media").is_err());

    let valid_media = dir.path().join("valid_clip.mp4");
    assert_eq!(
        validate_ipc_path(&valid_media, "media").expect("valid path"),
        valid_media.to_string_lossy()
    );
    let non_utf8_media = Path::new(OsStr::from_bytes(b"/\xff/clip.mp4"));
    assert!(validate_ipc_path(non_utf8_media, "media").is_ok());
}

#[test]
fn socket_path_accepts_unix_socket_and_rejects_symlink_dir_and_regular_file() {
    let dir = TempTestDir::new("nd-wp-client-sock-kind");

    // Existing Unix domain socket must be accepted.
    let real_sock = dir.path().join("real.sock");
    let _listener = UnixListener::bind(&real_sock).expect("bind test unix socket");
    assert!(validate_runtime_socket_path(&real_sock).is_ok());

    // Existing symlink (even dangling) and directory must be rejected.
    let link_target = dir.path().join("target.sock");
    let link_path = dir.path().join("link.sock");
    symlink(&link_target, &link_path).expect("create symlink");
    assert!(validate_runtime_socket_path(&link_path).is_err());
    assert!(validate_runtime_socket_path(dir.path()).is_err());

    // Existing regular file must be rejected (`!is_socket()`).
    let reg_file = dir.path().join("not_a_socket");
    fs::write(&reg_file, b"plain").expect("write regular file");
    assert!(validate_runtime_socket_path(&reg_file).is_err());
}

#[test]
fn all_33_ascii_controls_rejected_by_path_and_hwdec_validators() {
    let controls: Vec<u8> = (0x00_u8..=0x1F_u8)
        .chain(std::iter::once(0x7F_u8))
        .collect();
    assert_eq!(controls.len(), 33);

    for byte in controls {
        let mut sock_bytes = b"/a".to_vec();
        sock_bytes.push(byte);
        sock_bytes.extend_from_slice(b".sock");
        let sock_path = PathBuf::from(OsStr::from_bytes(&sock_bytes));
        assert!(
            validate_runtime_socket_path(&sock_path).is_err(),
            "socket accepted control byte {byte:#04x}"
        );

        let mut media_bytes = b"/a".to_vec();
        media_bytes.push(byte);
        media_bytes.extend_from_slice(b".mp4");
        assert!(
            validate_ipc_path(Path::new(OsStr::from_bytes(&media_bytes)), "media").is_err(),
            "media accepted control byte {byte:#04x}"
        );

        let hwdec = String::from_utf8(vec![b'v', b'a', byte, b'a']).expect("ascii");
        assert_eq!(
            sanitize_hwdec_token(&hwdec),
            "vaapi",
            "hwdec accepted control byte {byte:#04x}"
        );
    }
}

#[test]
fn clamping_sanitizes_non_finite_and_invalid_values() {
    assert_eq!(clamp_unit_align(f64::NAN), 0.0);
    assert_eq!(clamp_unit_align(f64::INFINITY), 0.0);
    assert_eq!(clamp_unit_align(f64::NEG_INFINITY), 0.0);
    assert_eq!(clamp_unit_align(-9.0), -1.0);
    assert_eq!(clamp_unit_align(-1.0), -1.0);
    assert_eq!(clamp_unit_align(0.25), 0.25);
    assert_eq!(clamp_unit_align(1.0), 1.0);
    assert_eq!(clamp_unit_align(9.0), 1.0);

    assert_eq!(clamp_zoom(f64::NAN), 1.0);
    assert_eq!(clamp_zoom(f64::INFINITY), 1.0);
    assert_eq!(clamp_zoom(f64::NEG_INFINITY), 1.0);
    assert_eq!(clamp_zoom(-2.0), 1.0);
    assert_eq!(clamp_zoom(-0.0), 1.0);
    assert_eq!(clamp_zoom(0.0), 1.0);
    assert_eq!(clamp_zoom(f64::MIN_POSITIVE), 0.5);
    assert_eq!(clamp_zoom(0.1), 0.5);
    assert_eq!(clamp_zoom(0.5), 0.5);
    assert_eq!(clamp_zoom(1.75), 1.75);
    assert_eq!(clamp_zoom(2.5), 2.5);
    assert_eq!(clamp_zoom(99.0), 2.5);

    assert_eq!(clamp_volume(0), 0);
    assert_eq!(clamp_volume(42), 42);
    assert_eq!(clamp_volume(100), 100);
    assert_eq!(clamp_volume(101), 100);
    assert_eq!(clamp_volume(u8::MAX), 100);

    assert_eq!(clamp_crossfade_ms(0), 0);
    assert_eq!(
        clamp_crossfade_ms(WALLPAPERD_MAX_CROSSFADE_MS),
        WALLPAPERD_MAX_CROSSFADE_MS
    );
    assert_eq!(
        clamp_crossfade_ms(WALLPAPERD_MAX_CROSSFADE_MS.saturating_add(1)),
        WALLPAPERD_MAX_CROSSFADE_MS
    );
    assert_eq!(clamp_crossfade_ms(u64::MAX), WALLPAPERD_MAX_CROSSFADE_MS);

    assert_eq!(sanitize_hwdec_token("  auto-safe  "), "auto-safe");
    assert_eq!(sanitize_hwdec_token(""), "vaapi");
    assert_eq!(sanitize_hwdec_token("   \t "), "vaapi");

    let mut prefs = WallpaperEnginePrefs {
        hwdec: "vaapi\n--evil".to_string(),
        ..Default::default()
    };
    assert_eq!(sanitize_hwdec_pref(&prefs), "vaapi");
    prefs.hwdec = "   ".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "vaapi");
    prefs.hwdec = "  nvdec-copy  ".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "nvdec-copy");
    prefs.hwdec = "  vaapi-copy  ".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "vaapi-copy");
    prefs.hwdec = "  off  ".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "no");
    prefs.hwdec = "nvdec".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "auto");
}

#[test]
fn fit_mode_and_layer_conversions_cover_all_variants() {
    assert_eq!(
        to_wallpaperd_fit_mode(WallpaperFitMode::Auto),
        WallpaperdFitMode::Auto
    );
    assert_eq!(
        to_wallpaperd_fit_mode(WallpaperFitMode::Cover),
        WallpaperdFitMode::Cover
    );
    assert_eq!(
        to_wallpaperd_fit_mode(WallpaperFitMode::Contain),
        WallpaperdFitMode::Contain
    );
    assert_eq!(
        to_wallpaperd_fit_mode(WallpaperFitMode::Stretch),
        WallpaperdFitMode::Stretch
    );
    assert_eq!(
        to_wallpaperd_fit_mode(WallpaperFitMode::Center),
        WallpaperdFitMode::Center
    );

    let mut prefs = WallpaperEnginePrefs::default();
    for (raw, expected) in [
        ("background", WallpaperdLayer::Background),
        ("bottom", WallpaperdLayer::Bottom),
        ("BOTTOM", WallpaperdLayer::Bottom),
        ("  bottom  ", WallpaperdLayer::Bottom),
        ("top", WallpaperdLayer::Background),
        ("overlay", WallpaperdLayer::Background),
        ("unknown-layer", WallpaperdLayer::Background),
    ] {
        prefs.layer = raw.to_string();
        assert_eq!(to_wallpaperd_layer(&prefs), expected, "layer={raw}");
    }
}

#[test]
fn send_load_and_ensure_running_reject_bad_inputs_before_spawn() {
    let rt = build_current_thread_rt();
    let dir = TempTestDir::new("nd-wp-client-reject");
    let sock = dir.path().join("wp.sock");
    let mut session = WallpaperdSession::new();
    session.set_binary_override(Some(None));

    // Relative socket path rejected as InvalidConfig before binary lookup.
    session.set_socket_path("relative.sock");
    let err = rt
        .block_on(session.ensure_running(WallpaperdLayer::Background, "vaapi", 300))
        .expect_err("relative socket must fail");
    assert!(matches!(err, WallpaperError::InvalidConfig(_)));

    // Missing binary fails cleanly with NotFound on valid socket path.
    session.set_socket_path(&sock);
    let err = rt
        .block_on(session.ensure_running(WallpaperdLayer::Background, "vaapi", 300))
        .expect_err("missing binary must fail");
    assert!(matches!(err, WallpaperError::Io(_)));

    // Relative, parent-dir, C1-control, directory, and non-executable binary overrides fail cleanly.
    let non_exec = dir.path().join("not-exec");
    fs::write(&non_exec, b"#!/bin/sh\n").expect("write non-exec file");
    let mut perms = fs::metadata(&non_exec).expect("stat").permissions();
    perms.set_mode(0o644);
    fs::set_permissions(&non_exec, perms).expect("chmod 644");

    for (bin, expect_invalid_cfg) in [
        (PathBuf::from("relative/bin"), true),
        (dir.path().join("..").join("bin"), true),
        (dir.path().join("bad\u{0085}bin"), true),
        (dir.path().to_path_buf(), false),
        (non_exec, false),
    ] {
        session.set_binary_override(Some(Some(bin.clone())));
        let err = rt
            .block_on(session.ensure_running(WallpaperdLayer::Background, "vaapi", 300))
            .expect_err(&format!("binary override {bin:?} must fail"));
        if expect_invalid_cfg {
            assert!(matches!(err, WallpaperError::InvalidConfig(_)), "{bin:?}");
        } else {
            assert!(matches!(err, WallpaperError::Io(_)), "{bin:?}");
        }
    }

    // Control byte in media_path fails fast inside send_load without spawning.
    let bad_item = make_video_item("bad", PathBuf::from(OsStr::from_bytes(b"/a/bad\x07.mp4")));
    let err = rt
        .block_on(session.send_load(
            &bad_item,
            None,
            None,
            &WallpaperDisplayPrefs::default(),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            true,
            false,
            None,
        ))
        .err()
        .expect("control-byte media path must fail");
    assert!(matches!(err, WallpaperError::InvalidConfig(_)));

    // Control byte in fallback preview path fails fast inside send_load.
    let good_item = make_video_item("good", dir.path().join("good.mp4"));
    let bad_preview = PathBuf::from(OsStr::from_bytes(b"/a/prev\x1b.png"));
    let err = rt
        .block_on(session.send_load(
            &good_item,
            None,
            None,
            &WallpaperDisplayPrefs::default(),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            true,
            false,
            Some(bad_preview),
        ))
        .err()
        .expect("control-byte preview path must fail");
    assert!(matches!(err, WallpaperError::InvalidConfig(_)));
}

#[test]
fn session_accessors_and_poll_exited_handle_idle_alive_and_dead_pid() {
    let dir = TempTestDir::new("nd-wp-client-poll-exit");
    let mut session = WallpaperdSession::new();
    assert!(!session.is_active());
    assert!(!session.spawned_by_self());
    assert_eq!(session.active_pid(), None);
    assert!(!session.is_paused());
    assert_eq!(session.active_target(), None);
    assert!(session.take_latest_color_field().is_none());
    assert!(session.drain_events().is_empty());
    assert_eq!(session.poll_exited(), None);

    // `pid <= 1` and alive current process must never be reaped.
    for pid in [0_u32, 1_u32, std::process::id()] {
        session.set_active(make_active_state(pid, dir.path().join("a.mp4"), false));
        assert_eq!(session.active_pid(), Some(pid));
        assert_eq!(session.poll_exited(), None, "pid={pid} must not reap");
        assert!(session.is_active());
    }

    // Exercise the dead-PID fallback with a reaped test child.
    let mut child = Command::new("/bin/true").spawn().expect("spawn /bin/true");
    let dead_pid = child.id();
    let _ = child.wait().expect("wait /bin/true");

    let fallback = dir.path().join("fallback.png");
    let mut state = make_active_state(dead_pid, dir.path().join("a.mp4"), true);
    state.backdrop_fallback = Some(fallback.clone());
    session.set_active(state);
    assert!(session.is_paused());
    assert_eq!(
        session.active_target(),
        Some(("k".to_string(), Some("SELFTEST-OUT-1".to_string())))
    );
    assert_eq!(session.poll_exited(), Some(Some(fallback)));
    assert!(!session.is_active());
    assert_eq!(session.active_pid(), None);
}

#[test]
fn poll_video_finished_respects_pause_mismatch_empty_and_cooldown() {
    let dir = TempTestDir::new("nd-wp-client-eof");
    let active_video = dir.path().join("a.mp4");
    let active_video_str = active_video.to_string_lossy().into_owned();
    let mut session = WallpaperdSession::new();

    // No active state leaves `pending_eof` untouched and returns false.
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some(active_video_str.clone());
    }
    assert!(
        !session.poll_video_finished(),
        "inactive session must ignore EOF"
    );
    assert!(session.pending_eof.lock().expect("lock").is_some());

    session.set_active(make_active_state(42, active_video.clone(), true));
    assert!(
        !session.poll_video_finished(),
        "paused state must suppress EOF"
    );
    assert!(session.pending_eof.lock().expect("lock").is_some());

    if let Some(ref mut wd) = session.active {
        wd.paused = false;
    }
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some(dir.path().join("other.mp4").to_string_lossy().into_owned());
    }
    assert!(
        !session.poll_video_finished(),
        "mismatched EOF path must be ignored"
    );
    assert!(session.pending_eof.lock().expect("lock").is_none());

    // Mismatched EOF must NOT start the 5s cooldown, so an immediate matching EOF fires.
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some(active_video_str.clone());
    }
    assert!(
        session.poll_video_finished(),
        "matching active EOF must fire once"
    );

    // Within 5s cooldown, duplicate EOF is suppressed without draining slot.
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some(active_video_str.clone());
    }
    assert!(
        !session.poll_video_finished(),
        "5s cooldown must suppress duplicate EOF"
    );
    assert!(session.pending_eof.lock().expect("lock").is_some());

    // Expired cooldown allows an empty-path EOF to match the active video.
    if let Some(ref mut wd) = session.active {
        wd.last_eof_advance_attempt = Some(Instant::now() - Duration::from_secs(6));
    }
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some(String::new());
    }
    assert!(
        session.poll_video_finished(),
        "empty EOF path matches active video"
    );
}

#[test]
fn invalid_socket_path_guards_live_control_and_subscriber_calls() {
    let rt = build_current_thread_rt();
    let mut session = WallpaperdSession::new();
    session.set_socket_path("relative/invalid.sock");
    session.set_binary_override(Some(None));
    session.set_active(make_active_state(42, PathBuf::from("/a.mp4"), false));

    rt.block_on(async {
        assert!(!session.is_available().await);
        session.ensure_subscriber().await;
        assert!(session.sub_task.is_none());
        let ok = session
            .apply_display_live(
                Some("SELFTEST-OUT-1".to_string()),
                &WallpaperDisplayPrefs::default(),
                &WallpaperEnginePrefs::default(),
                80,
                false,
                false,
                Some((1920, 1080)),
            )
            .await;
        assert!(!ok);
        session.apply_pause_state(true).await;
        assert!(!session.is_paused());
        session.sync_audio(true, 50).await;
    });
}

#[test]
fn headless_daemon_send_load_live_controls_and_external_shutdown() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build multi-thread tokio runtime");
    let dir = TempTestDir::new("nd-wp-client-headless");
    let sock_path = dir.path().join("wp.sock");
    let video_path = dir.path().join("clip.mp4");
    fs::write(&video_path, b"mp4").expect("write dummy video");

    rt.block_on(async {
        let harness = HeadlessDaemonHarness::start_managed(sock_path.clone())
            .await
            .expect("start headless niridesk-wallpaperd harness");

        let mut session = WallpaperdSession::new();
        session.set_socket_path(&sock_path);
        session.set_binary_override(Some(None));
        assert!(session.is_available().await);

        let item = make_video_item("clip", video_path.clone());
        let display = WallpaperDisplayPrefs {
            transition: "none".to_string(),
            align_x: f64::NAN,
            align_y: 9.0,
            zoom: -3.0,
            ..Default::default()
        };
        let engine = WallpaperEnginePrefs {
            hwdec: "vaapi\n--bad".to_string(),
            speed: f64::INFINITY,
            layer: "bottom".to_string(),
            ..Default::default()
        };
        let audio = WallpaperAudioConfig {
            volume: 250,
            muted: false,
        };

        let active = session
            .send_load(
                &item,
                Some("SELFTEST-OUT-1"),
                Some((1920, 1080)),
                &display,
                &engine,
                &audio,
                false,
                true,
                false,
                None,
            )
            .await
            .expect("send_load against headless daemon");
        assert_eq!(active.pid, std::process::id());
        assert_eq!(active.layer, WallpaperdLayer::Bottom);
        assert_eq!(active.video_path, video_path);
        session.set_active(active);

        // Toggle pause state and confirm no-op repeat succeeds without flipping state.
        session.apply_pause_state(true).await;
        assert!(session.is_paused());
        session.apply_pause_state(true).await;
        assert!(session.is_paused());
        session.apply_pause_state(false).await;
        assert!(!session.is_paused());

        // `sync_audio` clamps volume > 100 cleanly.
        session.sync_audio(true, 200).await;

        // `apply_display_live` with `finite_playback=false` clears pending EOF and cooldown.
        if let Ok(mut slot) = session.pending_eof.lock() {
            *slot = Some(video_path.to_string_lossy().into_owned());
        }
        if let Some(ref mut wd) = session.active {
            wd.last_eof_advance_attempt = Some(Instant::now());
        }
        let ok = session
            .apply_display_live(
                Some("SELFTEST-OUT-1".to_string()),
                &display,
                &engine,
                180,
                true,
                false,
                Some((1920, 1080)),
            )
            .await;
        assert!(ok);
        assert!(session.pending_eof.lock().expect("lock").is_none());
        assert!(
            session
                .active
                .as_ref()
                .expect("active")
                .last_eof_advance_attempt
                .is_none()
        );

        // A second client can switch content without changing the daemon
        // PID. Stale pause, audio, display and stop actions must not affect it.
        let client = session.client();
        let other = dir.path().join("independent.mp4");
        fs::write(&other, b"fixture").unwrap();
        let load = niridesk_ipc::wallpaper::LoadRequest::new(other.to_string_lossy());
        assert!(client.load(load.clone()).await.is_err());
        harness.stop().await;
        let harness = HeadlessDaemonHarness::start(sock_path.clone())
            .await
            .unwrap();
        client.load(load).await.unwrap();
        let independent = client.status().await.unwrap();
        assert!(!session.can_control().await);
        session.apply_pause_state(true).await;
        session.sync_audio(false, 17).await;
        assert!(!session.shutdown(true).await);
        assert_eq!(client.status().await.unwrap(), independent);

        // `shutdown(false)` clears local state without killing the externally owned harness.
        session.shutdown(false).await;
        assert!(!session.is_active());
        assert!(session.client().ping().await.is_ok());
        harness.stop().await;
    });
}
