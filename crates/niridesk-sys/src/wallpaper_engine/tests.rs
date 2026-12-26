//! Unit test suite for `wallpaper_engine` controller orchestration, `niridesk-wallpaperd`
//! NDJSON IPC, `niridesk-stage` delegation, Workshop preview fallback, and curated playlist scheduling.
//!
//! - **What this file owns**: Shared isolated temp-dir RAII fixture, Tokio runtime builder, and
//!   synthetic `WallpaperItem` builders reused across `tests/{playlist_and_scenes,stage_e2e,wallpaperd_e2e}.rs`.
//! - **Explicitly does NOT own**: Production wallpaper logic or host-dependent side effects.

mod playlist_and_scenes;
mod stage_e2e;
mod wallpaperd_e2e;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::scanner::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource,
};

pub(super) struct TempTestDir(pub(super) PathBuf);

impl TempTestDir {
    pub(super) fn new(prefix: &str) -> Self {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn build_current_thread_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

pub(super) fn make_test_item(
    id: &str,
    kind: WallpaperKind,
    path: &Path,
    preview_path: Option<PathBuf>,
) -> WallpaperItem {
    WallpaperItem {
        id: id.to_string(),
        workshop_id: None,
        title: id.to_string(),
        kind,
        source: WallpaperSource::Local,
        canonical_key: path.to_string_lossy().into_owned(),
        project_dir: None,
        media_path: path.to_path_buf(),
        preview_path,
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 100,
        modified_unix_secs: 0,
    }
}

type FitModeCase = (&'static str, super::stage_client::StageWallpaperFitMode);
type SpeedCase = (f64, f64);

const fn is_non_empty_ascii_digits(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

const fn is_lowercase_ext_list(list: &[&str]) -> bool {
    if list.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < list.len() {
        let bytes = list[i].as_bytes();
        if bytes.is_empty() || bytes[0] == b'.' {
            return false;
        }
        let mut j = 0;
        while j < bytes.len() {
            if !bytes[j].is_ascii_lowercase() && !bytes[j].is_ascii_digit() {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

const fn str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn lists_disjoint(a: &[&str], b: &[&str]) -> bool {
    let mut i = 0;
    while i < a.len() {
        let mut j = 0;
        while j < b.len() {
            if str_eq(a[i], b[j]) {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

#[test]
fn wallpaper_engine_constants_and_error_display_invariants() {
    use super::{
        IMAGE_EXTENSIONS, STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID, VIDEO_EXTENSIONS, WallpaperError,
    };

    const {
        assert!(is_non_empty_ascii_digits(
            STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID
        ));
        assert!(is_lowercase_ext_list(IMAGE_EXTENSIONS));
        assert!(is_lowercase_ext_list(VIDEO_EXTENSIONS));
        assert!(lists_disjoint(IMAGE_EXTENSIONS, VIDEO_EXTENSIONS));
    }

    let io_err = WallpaperError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "missing clip",
    ));
    assert!(io_err.to_string().contains("missing clip"));

    let json_err = WallpaperError::Json(serde_json::from_str::<serde_json::Value>("{").unwrap_err());
    assert!(json_err.to_string().contains("JSON"));

    let cfg_err = WallpaperError::InvalidConfig("bad socket".to_string());
    assert!(cfg_err.to_string().contains("bad socket"));
}

#[test]
fn binary_name_validation_rejects_empty_dots_slashes_and_nul() {
    use super::{command_in_path, resolve_suite_binary};

    for invalid in [
        "",
        ".",
        "..",
        "foo/bar",
        "nested/bin",
        "../bin",
        "./bin",
        "a\0b",
        "\0",
        "/",
    ] {
        assert_eq!(
            resolve_suite_binary(invalid),
            None,
            "resolve_suite_binary should reject {invalid:?}"
        );
        assert!(
            !command_in_path(invalid),
            "command_in_path should reject {invalid:?}"
        );
    }
}

#[test]
fn is_executable_file_checks_file_type_mode_bits_and_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::is_executable_file;

    let dir = TempTestDir::new("nd-wp-exec-check");
    let non_exec = dir.path().join("plain.txt");
    fs::write(&non_exec, b"data").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!is_executable_file(&non_exec));

    for mode in [0o100, 0o010, 0o001, 0o755] {
        let bin = dir.path().join(format!("bin-{mode:o}"));
        fs::write(&bin, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(mode)).unwrap();
        assert!(is_executable_file(&bin), "mode {mode:o} should be executable");
    }

    let sub_dir = dir.path().join("subdir");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::set_permissions(&sub_dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!is_executable_file(&sub_dir));
    assert!(!is_executable_file(&dir.path().join("nonexistent")));

    let exec_target = dir.path().join("bin-755");
    let sym_exec = dir.path().join("sym-exec");
    let sym_plain = dir.path().join("sym-plain");
    let sym_broken = dir.path().join("sym-broken");
    symlink(&exec_target, &sym_exec).unwrap();
    symlink(&non_exec, &sym_plain).unwrap();
    symlink(dir.path().join("missing-target"), &sym_broken).unwrap();

    assert!(is_executable_file(&sym_exec));
    assert!(!is_executable_file(&sym_plain));
    assert!(!is_executable_file(&sym_broken));
}

#[test]
fn clamp_playback_speed_clamps_bounds_and_sanitizes_non_finite() {
    use super::clamp_playback_speed;

    const CASES: &[SpeedCase] = &[
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (f64::NEG_INFINITY, 1.0),
        (-10.0, 0.25),
        (-0.0, 0.25),
        (0.0, 0.25),
        (0.249, 0.25),
        (0.25, 0.25),
        (0.75, 0.75),
        (1.0, 1.0),
        (1.75, 1.75),
        (4.0, 4.0),
        (4.001, 4.0),
        (100.0, 4.0),
        (f64::MAX, 4.0),
    ];

    for &(input, expected) in CASES {
        let actual = clamp_playback_speed(input);
        assert!(actual.is_finite(), "non-finite output for {input}");
        assert!(
            (actual - expected).abs() < f64::EPSILON,
            "clamp_playback_speed({input}) = {actual}, expected {expected}"
        );
    }
}

#[test]
fn is_process_alive_recognizes_self_and_rejects_invalid_pids() {
    use super::is_process_alive;

    assert!(is_process_alive(std::process::id()));
    assert!(!is_process_alive(0));
    assert!(!is_process_alive(1));
    assert!(!is_process_alive((i32::MAX as u32) + 1));
    assert!(!is_process_alive(u32::MAX));
}

#[test]
fn atomic_write_private_enforces_0600_and_overwrites_cleanly() {
    use std::os::unix::fs::PermissionsExt;

    use super::atomic_write_private;

    let dir = TempTestDir::new("nd-wp-atomic-private");
    let nested = dir.path().join("sub").join("state.json");
    let first = br#"{"selection":"very-long-initial-payload"}"#;
    atomic_write_private(&nested, first).unwrap();
    assert_eq!(fs::read(&nested).unwrap(), first);
    let mode1 = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode1, 0o600);

    let second = br#"{"ok":1}"#;
    atomic_write_private(&nested, second).unwrap();
    assert_eq!(fs::read(&nested).unwrap(), second);
    let mode2 = fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode2, 0o600);

    let entries: Vec<_> = fs::read_dir(dir.path().join("sub"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsStr::new("state.json")]);
}

#[test]
fn read_bounded_project_json_exact_2mb_boundary_and_special_files() {
    use std::os::unix::fs::symlink;

    use super::read_bounded_project_json;

    let dir = TempTestDir::new("nd-wp-json-exact");
    let exact = dir.path().join("exact.json");
    fs::write(&exact, vec![b' '; 2_000_000]).unwrap();
    let (meta, content) = read_bounded_project_json(&exact).expect("exact 2 MiB should succeed");
    assert_eq!(meta.len(), 2_000_000);
    assert_eq!(content.len(), 2_000_000);

    let over = dir.path().join("over.json");
    fs::write(&over, vec![b' '; 2_000_001]).unwrap();
    assert!(read_bounded_project_json(&over).is_none());

    let empty = dir.path().join("empty.json");
    fs::write(&empty, b"").unwrap();
    let (empty_meta, empty_text) = read_bounded_project_json(&empty).expect("empty file allowed");
    assert_eq!(empty_meta.len(), 0);
    assert!(empty_text.is_empty());

    assert!(read_bounded_project_json(&dir.path().join("missing.json")).is_none());
    assert!(read_bounded_project_json(dir.path()).is_none());

    let sym_valid = dir.path().join("sym-valid.json");
    let sym_broken = dir.path().join("sym-broken.json");
    symlink(&empty, &sym_valid).unwrap();
    symlink(dir.path().join("nope.json"), &sym_broken).unwrap();
    assert!(read_bounded_project_json(&sym_valid).is_none());
    assert!(read_bounded_project_json(&sym_broken).is_none());
}

#[test]
fn remove_stale_non_symlink_socket_preserves_symlinks_and_directories() {
    use std::os::unix::fs::symlink;

    use super::remove_stale_non_symlink_socket;

    let dir = TempTestDir::new("nd-wp-rm-sock");
    let stale_file = dir.path().join("stale.sock");
    fs::write(&stale_file, b"stale").unwrap();
    remove_stale_non_symlink_socket(&stale_file);
    assert!(!stale_file.exists());

    // Safe no-op on missing file.
    remove_stale_non_symlink_socket(&stale_file);

    // Must not unlink symlinks or touch their target.
    let target = dir.path().join("target.txt");
    fs::write(&target, b"keep").unwrap();
    let link = dir.path().join("link.sock");
    symlink(&target, &link).unwrap();
    remove_stale_non_symlink_socket(&link);
    assert!(fs::symlink_metadata(&link).is_ok());
    assert_eq!(fs::read(&target).unwrap(), b"keep");

    // Must not remove directories.
    let subdir = dir.path().join("subdir");
    fs::create_dir_all(&subdir).unwrap();
    remove_stale_non_symlink_socket(&subdir);
    assert!(subdir.is_dir());
}

#[test]
fn runtime_pid_and_socket_paths_stay_anchored_under_secure_runtime_dir() {
    use super::{runtime_renderer_pid_path, secure_runtime_dir, stage_client::default_stage_socket_path};

    let rt_dir = secure_runtime_dir();
    let wp_pid = runtime_renderer_pid_path();

    assert!(rt_dir.is_absolute());
    assert_eq!(wp_pid.parent(), Some(rt_dir.as_path()));
    assert_eq!(
        wp_pid.file_name().and_then(|n| n.to_str()),
        Some("niridesk-wallpaper-renderer.pid")
    );
    let stage_sock = default_stage_socket_path();
    assert!(stage_sock.is_absolute());
    assert_eq!(
        stage_sock.file_name().and_then(|n| n.to_str()),
        Some("niridesk-stage.sock")
    );
}

#[test]
fn stage_display_prefs_maps_all_fit_modes_and_clamps_anchors() {
    use super::stage_client::{StageWallpaperFitMode, to_stage_display_prefs};
    use super::state::WallpaperDisplayPrefs;

    const FIT_CASES: &[FitModeCase] = &[
        ("auto", StageWallpaperFitMode::Auto),
        ("cover", StageWallpaperFitMode::Cover),
        ("contain", StageWallpaperFitMode::Contain),
        ("stretch", StageWallpaperFitMode::Stretch),
        ("center", StageWallpaperFitMode::Center),
        ("unknown-mode", StageWallpaperFitMode::Auto),
    ];

    for &(raw_mode, expected_mode) in FIT_CASES {
        let prefs = WallpaperDisplayPrefs {
            mode: raw_mode.to_string(),
            align_x: -5.0,
            align_y: 5.0,
            zoom: 99.0,
            bg_color: "not-a-hex".to_string(),
            ..Default::default()
        };
        let converted = to_stage_display_prefs(&prefs);
        assert_eq!(converted.fit_mode, expected_mode, "mode={raw_mode}");
        assert!((converted.align_x - 0.0).abs() < 1e-6);
        assert!((converted.align_y - 1.0).abs() < 1e-6);
        assert!(converted.zoom.is_finite() && converted.zoom <= 2.5);
        assert!(converted.bg_color.starts_with('#'));
    }

    let non_finite = WallpaperDisplayPrefs {
        align_x: f64::NAN,
        align_y: f64::INFINITY,
        zoom: f64::NEG_INFINITY,
        ..Default::default()
    };
    let sanitized = to_stage_display_prefs(&non_finite);
    assert!((sanitized.align_x - 0.5).abs() < 1e-6);
    assert!((sanitized.align_y - 0.5).abs() < 1e-6);
    assert!((sanitized.zoom - 1.0).abs() < 1e-6);
}

#[test]
fn stage_client_rejects_oversized_invalid_utf8_eof_and_malformed_replies() {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    use super::WallpaperError;
    use super::stage_client::{StageClient, StageRequest};

    let rt = build_current_thread_rt();
    let dir = TempTestDir::new("nd-wp-stage-client-edge");
    let sock = dir.path().join("edge-stage.sock");

    rt.block_on(async {
        let listener = UnixListener::bind(&sock).unwrap();
        let client = StageClient::new(&sock).with_timeout(Duration::from_millis(500));
        let client_ref = &client;

        let run_case = |reply: Vec<u8>| {
            let listener_ref = &listener;
            async move {
                let server_fut = async {
                    let (stream, _) = listener_ref.accept().await.unwrap();
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let _ = lines.next_line().await;
                    let _ = w.write_all(&reply).await;
                    let _ = w.flush().await;
                    drop(w);
                };
                let ((), res) = tokio::join!(server_fut, client_ref.ping());
                res
            }
        };

        assert!(run_case(Vec::new()).await.is_err());
        assert!(run_case(b"\xff\xfe\n".to_vec()).await.is_err());
        assert!(run_case(b"{not-json\n".to_vec()).await.is_err());
        let mut huge = vec![b'a'; niridesk_ipc::stage::MAX_STAGE_IPC_LINE_BYTES + 16];
        huge.push(b'\n');
        assert!(run_case(huge).await.is_err());

        // `set_theme` rejects non-theme/non-edge requests before connecting.
        let wrong_req = client.set_theme(&StageRequest::Ping).await.unwrap_err();
        assert!(matches!(wrong_req, WallpaperError::InvalidConfig(_)));

        // Oversized outbound request fails fast inside `write_stage_request`.
        let huge_edge = "a".repeat(niridesk_ipc::stage::MAX_STAGE_IPC_LINE_BYTES + 64);
        let accept_fut = async {
            let _ = listener.accept().await;
        };
        let ((), huge_res) = tokio::join!(accept_fut, client_ref.set_rail_edge(&huge_edge));
        assert!(matches!(huge_res, Err(WallpaperError::InvalidConfig(_))));
    });
}

#[test]
fn controller_pause_precedence_playlist_persist_and_drm_edge_cases() {
    use niridesk_ipc::PerfMode;

    use super::controller::{WallpaperBackendController, first_connected_drm_output_in};
    use super::policies::{PlaylistInterval, PlaylistOrder, PlaylistTrigger};
    use super::state::WallpaperStateFile;

    let dir = TempTestDir::new("nd-wp-ctrl-edge");
    let state_path = dir.path().join("wallpaper.json");

    let mut init_state = WallpaperStateFile::default();
    init_state.engine.pause_fullscreen = false;
    let mut ctrl = WallpaperBackendController::new(&state_path, init_state);

    // Persisting playlist config writes to disk and round-trips cleanly.
    ctrl.configure_playlist_with_trigger(
        true,
        PlaylistTrigger::Finished,
        PlaylistInterval::Min15,
        PlaylistOrder::Shuffle,
    )
    .unwrap();
    let reloaded = WallpaperStateFile::load_from(&state_path).unwrap();
    assert!(reloaded.playlist.enabled);
    assert_eq!(reloaded.playlist.trigger, "finished");
    assert_eq!(reloaded.playlist.minutes, 15);
    assert_eq!(reloaded.playlist.order, "random");

    let rt = build_current_thread_rt();
    rt.block_on(async {
        // With `pause_fullscreen = false`, occlusion alone does not pause in Balanced mode.
        let p_bal = ctrl.sync_smart_pause(true, PerfMode::Balanced, true).await;
        assert!(!p_bal.paused);
        assert!(p_bal.auto_pause_reasons.is_empty());

        // Gaming occlusion still pauses even when `pause_fullscreen = false`.
        let p_game = ctrl.sync_smart_pause(true, PerfMode::Gaming, true).await;
        assert!(p_game.paused);
        assert_eq!(p_game.auto_pause_reasons, vec!["gaming".to_string()]);

        // Lock reason persists across smart sync and manual unpause.
        let _ = ctrl.set_screen_locked(true).await;
        let _ = ctrl.set_manual_paused(false).await;
        let p_lock = ctrl.sync_smart_pause(false, PerfMode::Balanced, false).await;
        assert!(p_lock.paused);
        assert_eq!(p_lock.auto_pause_reasons, vec!["lock".to_string()]);

        assert!(!ctrl.poll_video_playback_finished().await);
        let _ = ctrl.set_screen_locked(false).await;
        assert!(!ctrl.poll_video_playback_finished().await);

        assert!(ctrl.poll_external_renderer_exited_with_status().is_none());
        ctrl.stop_external_renderer().await;
        ctrl.shutdown_on_exit().await;
    });

    // DRM connector probing ignores malformed names and handles empty/disconnected trees.
    assert_eq!(
        first_connected_drm_output_in(&dir.path().join("missing-drm")),
        None
    );
    let drm = dir.path().join("drm");
    for bad in ["cardX-DP-1", "card-DP-1", "card0-", "other0-DP-1"] {
        fs::create_dir_all(drm.join(bad)).unwrap();
        fs::write(drm.join(bad).join("status"), "connected\n").unwrap();
    }
    fs::create_dir_all(drm.join("card1-DP-9")).unwrap();
    fs::write(drm.join("card1-DP-9").join("status"), "disconnected\n").unwrap();
    assert_eq!(first_connected_drm_output_in(&drm), None);

    fs::create_dir_all(drm.join("card1-HDMI-A-2")).unwrap();
    fs::write(drm.join("card1-HDMI-A-2").join("status"), "CONNECTED\n").unwrap();
    fs::create_dir_all(drm.join("card0-DP-2")).unwrap();
    fs::write(drm.join("card0-DP-2").join("status"), "connected\n").unwrap();
    assert_eq!(first_connected_drm_output_in(&drm).as_deref(), Some("DP-2"));
}

#[test]
fn apply_video_via_wallpaperd_uses_live_mute_state_on_load() {
    use super::controller::WallpaperBackendController;
    use super::state::WallpaperStateFile;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = TempTestDir::new("nd-wp-live-mute-load");
    let sock_path = dir.path().join("niridesk-wallpaperd.sock");
    let state_path = dir.path().join("wallpaper.json");
    let video_path = dir.path().join("clip.mp4");
    fs::write(&video_path, b"mp4").unwrap();
    let item = make_test_item("clip", WallpaperKind::Video, &video_path, None);

    rt.block_on(async {
        let harness = niridesk_wallpaperd::HeadlessDaemonHarness::start(sock_path.clone())
            .await
            .expect("start headless niridesk-wallpaperd harness");

        // Initialize with `muted = false` so cached `effective_muted` starts `false`.
        let mut init_state = WallpaperStateFile::default();
        init_state.audio.muted = false;
        let mut ctrl = WallpaperBackendController::new(&state_path, init_state);
        ctrl.set_wallpaperd_socket_path(&sock_path);
        ctrl.set_stage_enabled(false);

        // Mutate live config without calling `sync_smart_mute` / `apply_display_live`.
        ctrl.state_mut().audio.muted = true;
        ctrl.apply_wallpaper_for_output(&item, Some("DP-1"), Some((1920, 1080)), None)
            .await
            .expect("load muted video via niridesk-wallpaperd");
        let st_muted = ctrl.wallpaperd_client().status().await.unwrap();
        assert!(
            st_muted.outputs[0].muted,
            "Load must use live mute state instead of stale cached effective_muted"
        );

        // Flip back to unmuted without intermediate sync calls and confirm `Load` sends `false`.
        ctrl.state_mut().audio.muted = false;
        ctrl.apply_wallpaper_for_output(&item, Some("DP-1"), Some((1920, 1080)), None)
            .await
            .expect("load unmuted video via niridesk-wallpaperd");
        let st_unmuted = ctrl.wallpaperd_client().status().await.unwrap();
        assert!(
            !st_unmuted.outputs[0].muted,
            "Load must clear mute when live audio.muted is false"
        );

        harness.stop().await;
    });
}
