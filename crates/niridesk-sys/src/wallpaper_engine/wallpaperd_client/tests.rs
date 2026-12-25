//! Focused unit tests for `wallpaperd_client` sanitization, strict path guards, and session
//! edge cases (zero host daemon side effects).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use niridesk_wallpaperd::MAX_CROSSFADE_MS as WALLPAPERD_MAX_CROSSFADE_MS;

use super::sanitize::{
    MAX_MEDIA_PATH_BYTES, MAX_SOCKET_PATH_BYTES, clamp_crossfade_ms, clamp_unit_align,
    clamp_volume, clamp_zoom, safe_child_pid_t, sanitize_hwdec_pref, validate_ipc_path,
    validate_runtime_socket_path,
};
use super::session::WallpaperdSession;
use super::{ActiveWallpaperdState, WallpaperdLayer};
use super::super::WallpaperError;
use super::super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use super::super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
};
use super::super::tests::{TempTestDir, build_current_thread_rt};

#[test]
fn socket_and_media_path_validation_rejects_hazards() {
    let dir = TempTestDir::new("nd-wp-client-paths");
    let valid_sock = dir.path().join("wp.sock");
    assert!(validate_runtime_socket_path(&valid_sock).is_ok());

    // Relative and empty socket paths must be rejected.
    assert!(validate_runtime_socket_path(Path::new("")).is_err());
    assert!(validate_runtime_socket_path(Path::new("relative/wp.sock")).is_err());

    // NUL and control characters in socket paths must be rejected.
    let nul_sock = PathBuf::from(OsStr::from_bytes(b"/tmp/wp\0bad.sock"));
    let ctrl_sock = PathBuf::from(OsStr::from_bytes(b"/tmp/wp\nbad.sock"));
    assert!(validate_runtime_socket_path(&nul_sock).is_err());
    assert!(validate_runtime_socket_path(&ctrl_sock).is_err());

    // Overlong socket paths (> 107 bytes `sun_path` limit) must be rejected.
    let long_sock = PathBuf::from(format!("/{}", "a".repeat(MAX_SOCKET_PATH_BYTES)));
    assert!(validate_runtime_socket_path(&long_sock).is_err());

    // Existing symlink and directory targets must be rejected.
    let link_target = dir.path().join("target.sock");
    let link_path = dir.path().join("link.sock");
    symlink(&link_target, &link_path).expect("create symlink");
    assert!(validate_runtime_socket_path(&link_path).is_err());
    assert!(validate_runtime_socket_path(dir.path()).is_err());

    // Media path validation rejects empty, NUL, control, and overlong paths.
    assert!(validate_ipc_path(Path::new(""), "media").is_err());
    assert!(validate_ipc_path(Path::new(OsStr::from_bytes(b"/tmp/a\0b.mp4")), "media").is_err());
    assert!(validate_ipc_path(Path::new(OsStr::from_bytes(b"/tmp/a\x1bb.mp4")), "media").is_err());
    let overlong_media = PathBuf::from(format!("/{}", "m".repeat(MAX_MEDIA_PATH_BYTES)));
    assert!(validate_ipc_path(&overlong_media, "media").is_err());
    assert_eq!(
        validate_ipc_path(Path::new("/tmp/valid_clip.mp4"), "media").expect("valid path"),
        "/tmp/valid_clip.mp4"
    );
}

#[test]
fn clamping_and_pid_guards_sanitize_non_finite_and_invalid_values() {
    assert_eq!(clamp_unit_align(f64::NAN), 0.0);
    assert_eq!(clamp_unit_align(f64::INFINITY), 0.0);
    assert_eq!(clamp_unit_align(f64::NEG_INFINITY), 0.0);
    assert_eq!(clamp_unit_align(-9.0), -1.0);
    assert_eq!(clamp_unit_align(9.0), 1.0);

    assert_eq!(clamp_zoom(f64::NAN), 1.0);
    assert_eq!(clamp_zoom(f64::INFINITY), 1.0);
    assert_eq!(clamp_zoom(-2.0), 1.0);
    assert_eq!(clamp_zoom(0.0), 1.0);
    assert_eq!(clamp_zoom(0.1), 0.5);
    assert_eq!(clamp_zoom(99.0), 2.5);

    assert_eq!(clamp_volume(150), 100);
    assert_eq!(clamp_volume(42), 42);
    assert_eq!(clamp_crossfade_ms(u64::MAX), WALLPAPERD_MAX_CROSSFADE_MS);

    let mut prefs = WallpaperEnginePrefs {
        hwdec: "vaapi\n--evil".to_string(),
        ..Default::default()
    };
    assert_eq!(sanitize_hwdec_pref(&prefs), "vaapi");
    prefs.hwdec = "   ".to_string();
    assert_eq!(sanitize_hwdec_pref(&prefs), "vaapi");

    assert_eq!(safe_child_pid_t(0), None);
    assert_eq!(safe_child_pid_t(1), None);
    assert_eq!(safe_child_pid_t(std::process::id()), None);
    assert_eq!(safe_child_pid_t(u32::MAX), None);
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

    // Control byte in media_path fails fast inside send_load without spawning.
    let bad_item = WallpaperItem {
        id: "bad".to_string(),
        workshop_id: None,
        title: "bad".to_string(),
        kind: WallpaperKind::Video,
        source: WallpaperSource::Local,
        canonical_key: "bad".to_string(),
        project_dir: None,
        media_path: PathBuf::from(OsStr::from_bytes(b"/tmp/bad\x07.mp4")),
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((1920, 1080)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 0,
        modified_unix_secs: 0,
    };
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
}

#[test]
fn poll_video_finished_respects_pause_mismatch_and_cooldown() {
    let mut session = WallpaperdSession::new();
    session.set_active(ActiveWallpaperdState {
        pid: 42,
        item_key: "k".to_string(),
        video_path: PathBuf::from("/tmp/a.mp4"),
        output_name: Some("DP-1".to_string()),
        effective_mode: WallpaperFitMode::Cover,
        layer: WallpaperdLayer::Background,
        backdrop_fallback: None,
        last_eof_advance_attempt: None,
        paused: true,
    });

    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some("/tmp/a.mp4".to_string());
    }
    assert!(!session.poll_video_finished(), "paused state must suppress EOF");

    if let Some(ref mut wd) = session.active {
        wd.paused = false;
    }
    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some("/tmp/other.mp4".to_string());
    }
    assert!(!session.poll_video_finished(), "mismatched EOF path must be ignored");

    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some("/tmp/a.mp4".to_string());
    }
    assert!(session.poll_video_finished(), "matching active EOF must fire once");

    if let Ok(mut slot) = session.pending_eof.lock() {
        *slot = Some("/tmp/a.mp4".to_string());
    }
    assert!(!session.poll_video_finished(), "5s cooldown must suppress duplicate EOF");

    if let Some(ref mut wd) = session.active {
        wd.last_eof_advance_attempt = Some(Instant::now() - Duration::from_secs(6));
    }
    assert!(session.poll_video_finished(), "expired cooldown allows next EOF");
}
