//! Isolated unit test suite for `crates/niridesk-shell/src/backend/`.
//!
//! Validates pure geometry/output helpers, clean ephemeral backend worker startup and shutdown
//! acknowledgement, wallpaper render action dispatch and local file resolution, `systemd-run`
//! transient `app.slice` Studio launch spec isolation & fallback, and executable PATH discovery
//! without mutating host state or requiring live Wayland/D-Bus daemons.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AspectCategory, BrightnessController, NiriLiveState, NiriLogicalOutput, NiriOutput,
    NiriOutputMode, NiriWindow, NiriWindowLayout, NiriWorkspace, UserDesktopState, WallpaperItem,
    WallpaperKind, WallpaperLibrarySnapshot, WallpaperRenderAction, WallpaperResolution,
    WallpaperSource, WallpaperStateFile,
};
use tokio::sync::{mpsc, oneshot};

/// 17 canonical Bidi / zero-width format characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}',
    '\u{FEFF}',
];

/// 18 non-control non-ASCII Unicode `White_Space` code points (excluding C1 NEL `\u{0085}`).
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// 32 C0 (`0x00..=0x1F`) + 1 DEL (`0x7F`) + 32 C1 (`0x80..=0x9F`) = 65 control chars.
fn all_control_chars() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory keyed by PID + monotonic `AtomicU64` (never leaves stale files).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-backend-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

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

    let tmp = TempDir::new("studio-scope");
    let systemd_run = tmp.path().join("systemd-run");
    std::fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();

    let bin = Path::new("/usr/local/bin/niridesk-studio");
    let path_str = tmp.path().to_string_lossy();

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
}

#[test]
fn resolve_wallpaper_item_for_local_video_and_image_files() {
    let tmp = TempDir::new("wp-resolve");

    let mp4 = tmp.path().join("cyber.mp4");
    let png = tmp.path().join("horizon.png");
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
}

#[test]
fn primary_output_dims_covers_rotations_invalid_modes_and_fallbacks() {
    let mut outputs = HashMap::new();
    assert_eq!(primary_output_dims(None, &outputs), None);

    let make_out = |mode: Option<(u16, u16)>, logical: Option<(u32, u32, &str)>| NiriOutput {
        name: "OUT-1".to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: mode
            .map(|(w, h)| NiriOutputMode { width: w, height: h, refresh_rate: 60_000, is_preferred: true })
            .into_iter()
            .collect(),
        current_mode: mode.map(|_| 0),
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: logical.map(|(w, h, tf)| NiriLogicalOutput {
            x: 0, y: 0, width: w, height: h, scale: 1.0, transform: tf.to_string(),
        }),
    };

    for (tf, expected) in [
        ("270", (1080, 1920)), ("Flipped-90", (1080, 1920)), ("flipped-270", (1080, 1920)),
        ("180", (1920, 1080)), ("Flipped", (1920, 1080)), ("Normal", (1920, 1080)),
    ] {
        outputs.clear();
        outputs.insert("OUT-1".into(), make_out(Some((1920, 1080)), Some((1920, 1080, tf))));
        assert_eq!(primary_output_dims(Some("OUT-1"), &outputs), Some(expected), "tf={tf}");
    }

    assert_eq!(primary_output_dims(None, &outputs), Some((1920, 1080)));
    assert_eq!(primary_output_dims(Some("NO-SUCH"), &outputs), Some((1920, 1080)));

    let mut oob = make_out(Some((1920, 1080)), Some((1280, 720, "Normal")));
    oob.current_mode = Some(9);
    outputs.insert("OUT-1".into(), oob);
    assert_eq!(primary_output_dims(Some("OUT-1"), &outputs), Some((1280, 720)));

    outputs.insert("OUT-1".into(), make_out(Some((0, 0)), Some((1280, 720, "Normal"))));
    assert_eq!(primary_output_dims(Some("OUT-1"), &outputs), Some((1280, 720)));

    outputs.insert("OUT-1".into(), make_out(Some((0, 0)), Some((0, 0, "Normal"))));
    assert_eq!(primary_output_dims(Some("OUT-1"), &outputs), None);
}

#[test]
fn dispatch_wallpaper_render_action_covers_gtk_crossfade_fallback_and_dropped_rx() {
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();

    dispatch_wallpaper_render_action(
        WallpaperRenderAction::NativeGtkCrossfade { image_path: PathBuf::from("/wallpapers/static.png") },
        &ui_tx,
    );
    let UiEvent::WallpaperBackdropUpdated { image_path, external_active, fallback_notice } =
        ui_rx.try_recv().expect("crossfade event")
    else { panic!("expected WallpaperBackdropUpdated"); };
    assert_eq!(image_path, Some(PathBuf::from("/wallpapers/static.png")));
    assert!(!external_active);
    assert!(fallback_notice.is_none());

    dispatch_wallpaper_render_action(
        WallpaperRenderAction::FallbackPreview {
            preview_path: Some(PathBuf::from("/wallpapers/thumb.jpg")),
            missing_backend: "niridesk-wallpaperd".to_string(),
            status_zh: "已回退静态预览".to_string(),
            status_en: "Fell back to static preview".to_string(),
            install_hint_command: String::new(),
        },
        &ui_tx,
    );
    let UiEvent::WallpaperBackdropUpdated { image_path, external_active, fallback_notice } =
        ui_rx.try_recv().expect("fallback event")
    else { panic!("expected WallpaperBackdropUpdated"); };
    assert_eq!(image_path, Some(PathBuf::from("/wallpapers/thumb.jpg")));
    assert!(!external_active);
    let (zh, en) = fallback_notice.expect("fallback notice");
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));

    drop(ui_rx);
    dispatch_wallpaper_render_action(
        WallpaperRenderAction::NativeStage { pid: 7, image_path: PathBuf::from("/wallpapers/dropped.png") },
        &ui_tx,
    );
}

#[test]
fn adjacent_window_detector_ignores_none_workspace_and_focused_inactive() {
    let mut live = NiriLiveState {
        workspaces: vec![NiriWorkspace {
            id: 5, idx: 1, name: None, output: Some("OUT-1".to_string()),
            is_urgent: false, is_active: false, is_focused: true, active_window_id: None,
        }],
        ..NiriLiveState::default()
    };
    let mk_win = |id: u64, ws: Option<u64>| NiriWindow {
        id, title: None, app_id: None, pid: None, workspace_id: ws,
        is_focused: true, is_floating: false, is_urgent: false,
        layout: NiriWindowLayout::default(), focus_timestamp: None,
    };
    live.windows.insert(1, mk_win(1, None));
    live.windows.insert(2, mk_win(2, Some(5)));
    assert!(!has_adjacent_window_on_active_workspace(&live));
}

#[test]
fn executable_in_path_rejects_controls_unsafe_dirs_and_flags_bidi_name_note() {
    use std::os::unix::fs::PermissionsExt;

    let controls = all_control_chars();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_CHARS.len(), 17);
    assert_eq!(UNICODE_WS_CHARS.len(), 18);

    let tmp = TempDir::new("exec-path");
    let path_str = tmp.path().to_string_lossy();
    let bin = tmp.path().join("mybin");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(executable_in_path("mybin", Some(path_str.as_ref())));
    assert!(!executable_in_path("mybin", None));
    assert!(!executable_in_path("mybin", Some("")));
    assert!(!executable_in_path("mybin", Some("relative/bin")));
    assert!(!executable_in_path("mybin", Some("/tmp/../tmp")));
    for bad in ["", ".", "..", "a/b", "foo\0bar"] {
        assert!(!executable_in_path(bad, Some(path_str.as_ref())), "bad={bad:?}");
    }
    for ch in &controls {
        let name = format!("bin{ch}x");
        assert!(!executable_in_path(&name, Some(path_str.as_ref())), "ctrl={ch:?}");
    }

    // Directory with the same name as a binary must not count as executable.
    std::fs::create_dir_all(tmp.path().join("subdir")).unwrap();
    assert!(!executable_in_path("subdir", Some(path_str.as_ref())));

    // Subdirectory containing a canonical Bidi char is rejected by `is_safe_abs_dir`.
    for bidi in BIDI_CHARS {
        let dir = tmp.path().join(format!("d{bidi}x"));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("tool");
        std::fs::write(&f, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !executable_in_path("tool", Some(dir.to_string_lossy().as_ref())),
            "bidi dir must be rejected: {bidi:?}"
        );
    }

    // NOTE: `is_valid_binary_name` rejects all 65 C0/DEL/C1 controls and `/`/`\0`, but does NOT
    // call `is_bidi_or_invisible_format` (unlike `is_safe_abs_dir` right above it).
    let bidi_name = "my\u{200B}bin";
    let bidi_file = tmp.path().join(bidi_name);
    std::fs::write(&bidi_file, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bidi_file, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(executable_in_path(bidi_name, Some(path_str.as_ref())));
}

#[test]
fn studio_launch_spec_card_id_sanitization_and_activation_matrix() {
    let bin = Path::new("/usr/local/bin/niridesk-studio");
    for bad_card in ["", "-flag", "a/b", "bad id", "x\u{200B}y", "x\u{0007}y"] {
        let spec = build_studio_launch_spec(bin, None, Some(bad_card), None, false);
        assert!(spec.args.is_empty(), "must reject card_id={bad_card:?}");
    }
    assert!(!should_spawn_cold_studio(u32::MAX, true));
    assert!(!should_spawn_cold_studio(1, false));
    assert!(!should_spawn_cold_studio(0, true));
    assert!(should_spawn_cold_studio(0, false));

    let welcome = build_studio_welcome_launch_spec(bin, None, true);
    assert!(!welcome.use_systemd_scope);
    assert_eq!(welcome.args, vec!["--welcome"]);
}

#[test]
fn resolve_wallpaper_item_covers_extensions_unicode_ws_and_library_precedence() {
    let tmp = TempDir::new("wp-ext");
    let lib = WallpaperLibrarySnapshot::default();
    let st = WallpaperStateFile::default();

    let mut ws_only: String = UNICODE_WS_CHARS.into_iter().collect();
    ws_only.push('\u{0085}');
    assert!(resolve_wallpaper_item_for_path(&ws_only, &lib, &st).is_none());
    assert!(resolve_wallpaper_item_for_path(&tmp.path().to_string_lossy(), &lib, &st).is_none());
    assert!(
        resolve_wallpaper_item_for_path(&tmp.path().join("missing.png").to_string_lossy(), &lib, &st)
            .is_none()
    );

    for ext in ["mp4", "webm", "mkv", "mov", "m4v", "avi", "MP4"] {
        let p = tmp.path().join(format!("clip.{ext}"));
        std::fs::write(&p, b"v").unwrap();
        let item = resolve_wallpaper_item_for_path(&p.to_string_lossy(), &lib, &st).unwrap();
        assert_eq!(item.kind, WallpaperKind::Video, "ext={ext}");
        assert!(item.preview_path.is_none());
        assert_eq!(item.id.len(), 16);
        assert!(item.id.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    for ext in ["png", "jpg", "webp"] {
        let p = tmp.path().join(format!("img.{ext}"));
        std::fs::write(&p, b"i").unwrap();
        let item = resolve_wallpaper_item_for_path(&p.to_string_lossy(), &lib, &st).unwrap();
        assert_eq!(item.kind, WallpaperKind::Image, "ext={ext}");
        assert_eq!(item.preview_path.as_deref(), Some(p.as_path()));
    }

    // Library hit takes precedence over disk fallback.
    let disk_img = tmp.path().join("override.png");
    std::fs::write(&disk_img, b"img").unwrap();
    let key = disk_img.to_string_lossy().into_owned();
    let mut custom_lib = WallpaperLibrarySnapshot::default();
    custom_lib.items.push(WallpaperItem {
        id: "lib-hit-00000001".to_string(),
        workshop_id: None,
        title: "FromLibrary".to_string(),
        kind: WallpaperKind::Scene,
        source: WallpaperSource::Local,
        canonical_key: key.clone(),
        project_dir: None,
        media_path: disk_img,
        preview_path: None,
        tags: Vec::new(),
        resolution: WallpaperResolution::Unknown,
        dimensions: None,
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".to_string(),
        favorite: false,
        file_size_bytes: 0,
        modified_unix_secs: 0,
    });
    let hit = resolve_wallpaper_item_for_path(&key, &custom_lib, &st).expect("library hit");
    assert_eq!(hit.id, "lib-hit-00000001");
    assert_eq!(hit.title, "FromLibrary");
}
