//! Tests for `niridesk-ctl` human output purity, app launchers, lock fallback, and color picking.
//!
//! - **Owns**: Tests covering single-language `zh_CN`/`en_US` output checks, launch plan
//!   priority, lock fallback, color-pick OSD dispatch, offline errors, and `zh_CN` ack mapping.
//! - **Does NOT own**: Chaos Monkey suite tests (`monkey_and_rpc.rs`) or CLI parser matrices.
//! - **Safety boundary**: Uses temp directories and mock sockets only.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, IpcClient,
    MonkeyProbeReport, OsdPayload, PerfMode, ShellStateSnapshot, UiLocale,
};

use crate::mock_daemon::{FaultInjection, MockShellHarness};
use crate::{
    CtlError, LaunchCategory, LockOutcome, PickedColor, dispatch_picked_color_to_shell,
    format_event_human, format_perf_status_human, format_picked_color_osd_label,
    format_record_status_human, format_response_human, parse_cli_request,
    parse_niri_picked_color, prepare_lock_with_fallback, resolve_launch_plan,
};

#[test]
fn all_human_cli_outputs_strictly_obey_pure_single_language_rules() {
    let mut snap_zh = ShellStateSnapshot {
        locale: UiLocale::ZhCn,
        rail_edge: DockEdge::Top,
        open_surfaces: vec!["niridesk-omniray".to_string(), "niridesk-ai".to_string()],
        recording_active: true,
        tray_item_count: 4,
        running_window_count: 6,
        ..ShellStateSnapshot::default()
    };
    let mut snap_en = snap_zh.clone();
    snap_en.locale = UiLocale::EnUs;

    let sample_responses = |snap: &ShellStateSnapshot| -> Vec<DaemonResponse> {
        vec![
            DaemonResponse::Pong {
                pid: 4242,
                protocol_version: 1,
                timestamp_ns: 123_456,
            },
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            },
            DaemonResponse::Ack {
                message: "rail_edge=bottom".to_string(),
            },
            DaemonResponse::Ack {
                message: "recording_active=true".to_string(),
            },
            DaemonResponse::Ack {
                message: "ocr captured".to_string(),
            },
            DaemonResponse::SurfaceState {
                surface: "niridesk-ai".to_string(),
                visible: true,
            },
            DaemonResponse::PerfState {
                mode: PerfMode::Gaming,
                auto_enabled: true,
            },
            DaemonResponse::IdleState { inhibited: true },
            DaemonResponse::BarState { visible: true },
            DaemonResponse::StateSnapshot(Box::new(snap.clone())),
            DaemonResponse::MonkeyReport(MonkeyProbeReport {
                ok: true,
                rss_kib: 32_768,
                open_fds: 28,
                mapped_surfaces: vec!["niridesk-rail".to_string()],
                widget_count: 84,
                last_dispatch_latency_us: 180,
                dropped_frames: 0,
                warnings: Vec::new(),
            }),
            DaemonResponse::Subscribed,
            DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: "clipboard cleared".to_string(),
            },
        ]
    };

    for (locale, snap) in [(UiLocale::ZhCn, &mut snap_zh), (UiLocale::EnUs, &mut snap_en)] {
        for resp in sample_responses(snap) {
            let text = format_response_human(&resp, locale, Duration::from_micros(240));
            assert!(
                validate_single_language_copy(locale, &text).is_ok(),
                "response output violated {locale} single-language rule: {text:?} -> {:?}",
                validate_single_language_copy(locale, &text)
            );
        }

        let perf_str = format_perf_status_human(snap, locale);
        assert!(
            validate_single_language_copy(locale, &perf_str).is_ok(),
            "perf-status violated {locale}: {perf_str:?}"
        );

        let rec_str = format_record_status_human(snap, locale);
        assert!(
            validate_single_language_copy(locale, &rec_str).is_ok(),
            "record status violated {locale}: {rec_str:?}"
        );

        let swatch = format_picked_color_osd_label(
            PickedColor {
                r: 57,
                g: 197,
                b: 187,
            },
            locale,
        );
        assert!(
            validate_single_language_copy(locale, &swatch).is_ok(),
            "swatch label violated {locale}: {swatch:?}"
        );

        let events = [
            DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-ai".to_string(),
                visible: true,
            },
            DaemonEvent::StateUpdated(Box::new(snap.clone())),
            DaemonEvent::ThemeReloaded {
                preset: "miku_blueprint".to_string(),
                dark: true,
            },
            DaemonEvent::PerfModeChanged {
                mode: PerfMode::Performance,
                auto_enabled: false,
            },
            DaemonEvent::IdleInhibitChanged { inhibited: false },
            DaemonEvent::NotificationAdded {
                id: 7,
                app_name: "Alacritty".to_string(),
                summary: "Build".to_string(),
                urgency: 1,
            },
            DaemonEvent::ClipboardUpdated {
                entry_id: 9,
                mime_type: "text/plain".to_string(),
                preview: "clip".to_string(),
            },
            DaemonEvent::OsdTriggered(OsdPayload::MicMute { muted: true }),
        ];
        for ev in &events {
            let ev_str = format_event_human(ev, locale);
            assert!(
                validate_single_language_copy(locale, &ev_str).is_ok(),
                "event output violated {locale}: {ev_str:?} -> {:?}",
                validate_single_language_copy(locale, &ev_str)
            );
        }
    }
}

#[test]
fn resolves_zero_python_launch_plans_and_wraps_headless_tui_apps() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-launch-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&sandbox).unwrap();

    let make_exec = |name: &str| -> std::path::PathBuf {
        let p = sandbox.join(name);
        fs::write(&p, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    };

    let kitty_path = make_exec("kitty");
    let yazi_path = make_exec("yazi");
    let firefox_path = make_exec("firefox");
    let nvim_path = make_exec("nvim");

    let path_str = sandbox.to_str().unwrap();

    let browser =
        resolve_launch_plan(LaunchCategory::Browser, &[], Some(path_str), false).unwrap();
    assert_eq!(browser.program, firefox_path);

    let files_headless =
        resolve_launch_plan(LaunchCategory::Files, &[], Some(path_str), false).unwrap();
    assert_eq!(files_headless.program, kitty_path);
    assert_eq!(
        files_headless.args,
        vec!["--".to_string(), yazi_path.display().to_string()]
    );

    let editor_headless = resolve_launch_plan(
        LaunchCategory::Editor,
        &["README.md".to_string()],
        Some(path_str),
        false,
    )
    .unwrap();
    assert_eq!(editor_headless.program, kitty_path);
    assert_eq!(
        editor_headless.args,
        vec![
            "--".to_string(),
            nvim_path.display().to_string(),
            "README.md".to_string()
        ]
    );

    let editor_tty =
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(path_str), true).unwrap();
    assert_eq!(editor_tty.program, nvim_path);

    let agy_path = make_exec("antigravity");
    let editor_gui =
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(path_str), false).unwrap();
    assert_eq!(editor_gui.program, agy_path);

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn files_and_editor_launch_candidates_follow_updated_priority_and_drop_removed_apps() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-launch-priority-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&sandbox).unwrap();

    let make_exec = |dir: &Path, name: &str| -> std::path::PathBuf {
        let p = dir.join(name);
        fs::write(&p, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    };

    // 1. Removed apps (`dolphin`, `code`, `codium`, `kate`) MUST NOT match.
    let removed_dir = sandbox.join("removed-only");
    fs::create_dir_all(&removed_dir).unwrap();
    for removed in ["dolphin", "code", "codium", "kate"] {
        make_exec(&removed_dir, removed);
    }
    let removed_path = removed_dir.to_str().unwrap();

    match resolve_launch_plan(LaunchCategory::Files, &[], Some(removed_path), false) {
        Err(CtlError::AppNotFound {
            category,
            candidates,
        }) => {
            assert_eq!(category, "files");
            assert_eq!(candidates, "nautilus, yazi, thunar");
        }
        other => panic!("expected AppNotFound for removed dolphin, got {other:?}"),
    }

    match resolve_launch_plan(LaunchCategory::Editor, &[], Some(removed_path), false) {
        Err(CtlError::AppNotFound {
            category,
            candidates,
        }) => {
            assert_eq!(category, "editor");
            assert_eq!(candidates, "antigravity, zeditor, zed, nvim");
        }
        other => panic!("expected AppNotFound for removed code/codium/kate, got {other:?}"),
    }

    // 2. Files priority: nautilus > yazi > thunar.
    let files_dir = sandbox.join("files-prio");
    fs::create_dir_all(&files_dir).unwrap();
    let files_path = files_dir.to_str().unwrap();
    let term = make_exec(&files_dir, "alacritty");
    let thunar = make_exec(&files_dir, "thunar");
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Files, &[], Some(files_path), false)
            .unwrap()
            .program,
        thunar
    );

    let yazi = make_exec(&files_dir, "yazi");
    let yazi_headless =
        resolve_launch_plan(LaunchCategory::Files, &[], Some(files_path), false).unwrap();
    assert_eq!(yazi_headless.program, term);
    assert_eq!(
        yazi_headless.args,
        vec!["-e".to_string(), yazi.display().to_string()]
    );
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Files, &[], Some(files_path), true)
            .unwrap()
            .program,
        yazi
    );

    let nautilus = make_exec(&files_dir, "nautilus");
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Files, &[], Some(files_path), false)
            .unwrap()
            .program,
        nautilus
    );

    // 3. Editor priority: antigravity > zeditor > zed > nvim.
    let editor_dir = sandbox.join("editor-prio");
    fs::create_dir_all(&editor_dir).unwrap();
    let editor_path = editor_dir.to_str().unwrap();
    let ed_term = make_exec(&editor_dir, "alacritty");
    let nvim = make_exec(&editor_dir, "nvim");
    let nvim_headless =
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(editor_path), false).unwrap();
    assert_eq!(nvim_headless.program, ed_term);
    assert_eq!(
        nvim_headless.args,
        vec!["-e".to_string(), nvim.display().to_string()]
    );

    let zed = make_exec(&editor_dir, "zed");
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(editor_path), false)
            .unwrap()
            .program,
        zed
    );

    let zeditor = make_exec(&editor_dir, "zeditor");
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(editor_path), false)
            .unwrap()
            .program,
        zeditor
    );

    let antigravity = make_exec(&editor_dir, "antigravity");
    assert_eq!(
        resolve_launch_plan(LaunchCategory::Editor, &[], Some(editor_path), false)
            .unwrap()
            .program,
        antigravity
    );

    let _ = fs::remove_dir_all(&sandbox);
}

#[tokio::test]
async fn lock_uses_daemon_when_online_and_falls_back_to_niridesk_lock_when_unreachable() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let fake_bin_dir = harness.temp_dir.join("bin");
    fs::create_dir_all(&fake_bin_dir).unwrap();
    let fake_locker = fake_bin_dir.join("niridesk-lock");
    fs::write(&fake_locker, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_locker, fs::Permissions::from_mode(0o755)).unwrap();

    let online =
        prepare_lock_with_fallback(&harness.socket_path, Some(fake_bin_dir.to_str().unwrap()))
            .await
            .unwrap();
    assert_eq!(online, LockOutcome::LockedViaDaemon);

    let dead_sock = harness.temp_dir.join("nonexistent-daemon.sock");
    let fallback =
        prepare_lock_with_fallback(&dead_sock, Some(fake_bin_dir.to_str().unwrap()))
            .await
            .unwrap();
    assert_eq!(fallback, LockOutcome::ExecFallback(fake_locker));
}

#[tokio::test]
async fn color_pick_parses_niri_json_and_dispatches_clipboard_plus_swatch_osd() {
    let picked = parse_niri_picked_color(r#"{"rgb": [0.22352941, 0.77254903, 0.73333335]}"#)
        .expect("parse normalized RGB");
    assert_eq!(
        picked,
        PickedColor {
            r: 57,
            g: 197,
            b: 187
        }
    );
    assert_eq!(picked.to_hex(), "#39C5BB");
    assert_eq!(picked.to_rgb_css(), "rgb(57, 197, 187)");
    assert!(picked.to_hsl_css().starts_with("hsl("));

    let wrapped =
        parse_niri_picked_color(r#"{"Ok": {"PickedColor": {"rgb": [1.0, 0.30196, 0.59216]}}}"#)
            .expect("parse wrapped PickedColor");
    assert_eq!(wrapped.to_hex(), "#FF4D97");

    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let mut sub = IpcClient::connect(&harness.socket_path)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();

    assert!(dispatch_picked_color_to_shell(&harness.socket_path, picked, "#39C5BB").await);

    let ev1 = sub.next_event().await.unwrap().unwrap();
    let ev2 = sub.next_event().await.unwrap().unwrap();
    assert!(
        matches!(ev1, DaemonEvent::ClipboardUpdated { preview, .. } if preview == "#39C5BB")
    );
    assert!(matches!(
        ev2,
        DaemonEvent::OsdTriggered(OsdPayload::Custom { icon, label, .. })
        if icon == "color-swatch:#39C5BB" && label.contains("#39C5BB")
    ));
}

#[tokio::test]
async fn actions_offline_and_error_paths_fail_gracefully() {
    let unique = std::env::temp_dir().join(format!(
        "niridesk-ctl-offline-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&unique);
    let empty_bin = unique.join("empty-bin");
    let missing_sock = unique.join("missing-daemon.sock");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let empty_path = empty_bin.to_string_lossy().into_owned();

    // 1. Missing socket + empty search path returns explicit LockFallbackUnavailable
    let lock_err = prepare_lock_with_fallback(&missing_sock, Some(&empty_path))
        .await
        .expect_err("lock without daemon or fallback binary must error");
    assert!(matches!(lock_err, CtlError::LockFallbackUnavailable { .. }));

    // 2. Daemon returning Error falls back to `niridesk-lock` when present in PATH
    let err_sock = unique.join("err-daemon.sock");
    let (ev_tx, _) = tokio::sync::broadcast::channel::<niridesk_ipc::DaemonEvent>(4);
    let listener = niridesk_ipc::bind_unix_listener(&err_sock).await.unwrap();
    let err_srv = niridesk_ipc::spawn_ipc_server(listener, ev_tx, |_req| async {
        niridesk_ipc::DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            message: "lock unavailable in test".into(),
        }
    });
    let fake_lock = empty_bin.join("niridesk-lock");
    std::fs::write(&fake_lock, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake_lock, std::fs::Permissions::from_mode(0o755)).unwrap();
    let outcome = prepare_lock_with_fallback(&err_sock, Some(&empty_path))
        .await
        .unwrap();
    assert_eq!(outcome, LockOutcome::ExecFallback(fake_lock));
    err_srv.abort();

    // 3. `parse_niri_picked_color` rejects malformed/missing/short/non-numeric JSON
    assert!(parse_niri_picked_color("{bad").is_err());
    assert!(parse_niri_picked_color(r#"{"foo":[1,2,3]}"#).is_err());
    assert!(parse_niri_picked_color(r#"{"rgb":[0.5,0.5]}"#).is_err());
    assert!(parse_niri_picked_color(r#"{"rgb":["bad",0,0]}"#).is_err());

    // 4. `resolve_launch_plan` errors when no launcher exists in PATH
    assert!(resolve_launch_plan(LaunchCategory::Browser, &[], Some(&empty_path), false).is_err());

    let _ = std::fs::remove_dir_all(&unique);
}

#[test]
fn absolute_volume_brightness_and_zh_ack_localization_match_daemon_strings() {
    assert_eq!(
        parse_cli_request(["volume", "set", "65"]).unwrap(),
        DaemonRequest::VolumeSet { percent: 65 }
    );
    assert_eq!(
        parse_cli_request(["brightness", "set", "40"]).unwrap(),
        DaemonRequest::BrightnessSet { percent: 40 }
    );
    assert_eq!(
        parse_cli_request(["reload"]).unwrap(),
        DaemonRequest::reload_theme_simple(None, None)
    );
    assert_eq!(
        parse_cli_request(["theme-reload", "--reduced-motion", "--clear-opacity"]).unwrap(),
        DaemonRequest::ReloadTheme {
            preset: None,
            dark: None,
            eye_care: None,
            corner_profile: None,
            rail_edge: None,
            locale: None,
            opacity_override: None,
            font_scale: None,
            reduced_motion: Some(true),
            clear_opacity_override: true,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        }
    );

    for (raw_ack, expected_not_generic) in [
        ("session lock dispatched", "会话已锁定"),
        ("ocr_dispatched", "已启动选区屏幕识字"),
        ("screen_record_toggled", "已切换硬件屏幕录制状态"),
        ("rail_style=floating_islands telemetry=true", "多段悬浮岛"),
        ("wallpaper display updated", "壁纸显示参数"),
    ] {
        let rendered = format_response_human(
            &DaemonResponse::Ack {
                message: raw_ack.to_string(),
            },
            UiLocale::ZhCn,
            Duration::from_millis(1),
        );
        assert!(
            rendered.contains(expected_not_generic),
            "expected localized zh_CN ack containing '{expected_not_generic}' for '{raw_ack}', got '{rendered}'"
        );
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &rendered).is_ok(),
            "zh_CN ack failed single-language copy check: {rendered}"
        );
    }
}
