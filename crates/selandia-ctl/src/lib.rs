//! Fast sub-millisecond Unix socket CLI controller (`selandia-ctl`) and
//! deterministic 5-Stage Chaos Monkey Test Harness for the Selandia Nyx native Wayland shell.

pub mod actions;
pub mod cli;
pub mod monkey;
pub mod wayland_input;

#[cfg(test)]
pub mod mock_daemon;

pub use actions::{
    CtlError, LaunchPlan, LockOutcome, PickedColor, dispatch_picked_color_to_shell,
    execute_invocation, find_executable_in_path, format_event_human, format_perf_status_human,
    format_picked_color_osd_label, format_record_status_human, format_response_human,
    parse_niri_picked_color, prepare_lock_with_fallback, resolve_active_cli_locale,
    resolve_launch_plan, resolve_lock_fallback_binary,
};
pub use cli::{
    CliCommand, CliInvocation, CliParseError, ColorFormat, HELP_TEXT, HELP_TEXT_ZH,
    LaunchCategory, MonkeyCliArgs, OutputFormat, help_text_for_locale, parse_cli,
    parse_cli_request, resolve_studio_tab_alias,
};
pub use monkey::{
    LatencySummary, LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, MonkeySuiteReport,
    MonkeyThresholds, StageReport, build_clipboard_fuzz_corpus, run_monkey_suite,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Duration;

    use selandia_design::validate_single_language_copy;
    use selandia_ipc::{
        DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode, IpcClient, MediaCommand,
        MonkeyAction, MonkeyProbeReport, OsdPayload, PerfMode, ShellStateSnapshot, ShellSurface,
        StudioTab, SurfaceAction, UiLocale,
    };

    use super::*;
    use crate::mock_daemon::{FaultInjection, MockShellHarness};
    use crate::wayland_input::{
        EVDEV_KEY_A, EVDEV_KEY_D, EVDEV_KEY_DOWN, EVDEV_KEY_ESC, EVDEV_KEY_L, EVDEV_KEY_RIGHT,
        EVDEV_KEY_TAB, EVDEV_KEY_UP, MINIMAL_XKB_KEYMAP, gdk_keyval_to_evdev,
    };

    #[test]
    fn parses_all_v2_subcommands_10_studio_domains_and_27_legacy_aliases() {
        assert_eq!(parse_cli_request(["ping"]).unwrap(), DaemonRequest::Ping);
        assert_eq!(
            parse_cli_request(["status"]).unwrap(),
            DaemonRequest::GetStateSnapshot
        );
        assert_eq!(
            parse_cli_request(["state"]).unwrap(),
            DaemonRequest::GetStateSnapshot
        );
        assert_eq!(
            parse_cli_request(["launcher"]).unwrap(),
            DaemonRequest::Launcher
        );
        assert_eq!(
            parse_cli_request(["launcher", "open"]).unwrap(),
            DaemonRequest::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Open
            }
        );
        assert_eq!(
            parse_cli_request(["clipboard"]).unwrap(),
            DaemonRequest::Clipboard
        );
        assert_eq!(
            parse_cli_request(["clipboard-clear"]).unwrap(),
            DaemonRequest::ClipboardClear
        );
        assert_eq!(
            parse_cli_request(["quick"]).unwrap(),
            DaemonRequest::QuickDeck
        );
        assert_eq!(
            parse_cli_request(["deck"]).unwrap(),
            DaemonRequest::QuickDeck
        );
        assert_eq!(
            parse_cli_request(["control"]).unwrap(),
            DaemonRequest::Studio(None)
        );
        assert_eq!(
            parse_cli_request(["studio"]).unwrap(),
            DaemonRequest::Studio(None)
        );

        // First-class v2 subcommands: `ai`, `ocr`, `record`, `dock-edge`, `locale`
        assert_eq!(parse_cli_request(["ai"]).unwrap(), DaemonRequest::AiDrawer);
        assert_eq!(
            parse_cli_request(["ai", "open"]).unwrap(),
            DaemonRequest::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Open,
            }
        );
        assert_eq!(
            parse_cli_request(["surface", "ai", "close"]).unwrap(),
            DaemonRequest::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Close,
            }
        );
        assert_eq!(
            parse_cli_request(["ocr"]).unwrap(),
            DaemonRequest::OcrCapture
        );
        assert_eq!(
            parse_cli_request(["record"]).unwrap(),
            DaemonRequest::ScreenRecordToggle
        );
        assert_eq!(
            parse_cli_request(["record", "toggle"]).unwrap(),
            DaemonRequest::ScreenRecordToggle
        );
        assert_eq!(
            parse_cli(["record", "status"]).unwrap().command,
            CliCommand::RecordStatus
        );
        assert_eq!(
            parse_cli_request(["record", "status"]).unwrap(),
            DaemonRequest::GetStateSnapshot
        );

        for (slug, edge) in [
            ("left", DockEdge::Left),
            ("right", DockEdge::Right),
            ("top", DockEdge::Top),
            ("bottom", DockEdge::Bottom),
        ] {
            assert_eq!(
                parse_cli_request(["dock-edge", slug]).unwrap(),
                DaemonRequest::SetDockEdge { edge }
            );
        }
        assert!(parse_cli_request(["dock-edge", "diagonal"]).is_err());

        assert_eq!(
            parse_cli_request(["locale", "zh_CN"]).unwrap(),
            DaemonRequest::SetLocale {
                locale: UiLocale::ZhCn
            }
        );
        assert_eq!(
            parse_cli_request(["locale", "en_US"]).unwrap(),
            DaemonRequest::SetLocale {
                locale: UiLocale::EnUs
            }
        );
        assert_eq!(
            parse_cli(["locale", "toggle"]).unwrap().command,
            CliCommand::LocaleToggle
        );
        assert!(parse_cli_request(["locale", "invalid_lang"]).is_err());

        // All 10 canonical `StudioTab` domains
        for tab in StudioTab::ALL {
            assert_eq!(
                parse_cli_request([tab.as_slug()]).unwrap(),
                DaemonRequest::Studio(Some(tab)),
                "direct canonical StudioTab '{}' failed",
                tab.as_slug()
            );
            assert_eq!(
                parse_cli_request(["studio", tab.as_slug()]).unwrap(),
                DaemonRequest::Studio(Some(tab)),
                "studio <tab> '{}' failed",
                tab.as_slug()
            );
        }

        // All 25+ legacy subcommand aliases mapped to the 10 StudioTab domains
        let direct_legacy_aliases = [
            ("appearance", StudioTab::Appearance),
            ("wallpapers", StudioTab::Wallpapers),
            ("displays", StudioTab::DisplayInput),
            ("input", StudioTab::DisplayInput),
            ("desktop", StudioTab::DisplayInput),
            ("applications", StudioTab::DisplayInput),
            ("sound", StudioTab::AudioCapture),
            ("capture", StudioTab::AudioCapture),
            ("network", StudioTab::NetworkRemote),
            ("bluetooth", StudioTab::NetworkRemote),
            ("remote", StudioTab::NetworkRemote),
            ("performance", StudioTab::PerformanceGaming),
            ("gaming", StudioTab::PerformanceGaming),
            ("monitor", StudioTab::PerformanceGaming),
            ("power-settings", StudioTab::PerformanceGaming),
            ("storage", StudioTab::StorageServices),
            ("services", StudioTab::StorageServices),
            ("logs", StudioTab::StorageServices),
            ("packages", StudioTab::PackagesSecurity),
            ("virtualization", StudioTab::PackagesSecurity),
            ("security", StudioTab::PackagesSecurity),
            ("shortcuts", StudioTab::NotificationsKeybinds),
            ("startup", StudioTab::NotificationsKeybinds),
            ("configs", StudioTab::ConfigsAudit),
            ("backup", StudioTab::ConfigsAudit),
            ("system", StudioTab::ConfigsAudit),
        ];
        for (alias, expected_tab) in direct_legacy_aliases {
            assert_eq!(
                parse_cli_request([alias]).unwrap(),
                DaemonRequest::Studio(Some(expected_tab)),
                "direct legacy subcommand alias '{alias}' mismatch"
            );
            assert_eq!(
                parse_cli_request(["studio", alias]).unwrap(),
                DaemonRequest::Studio(Some(expected_tab)),
                "studio arg alias '{alias}' mismatch"
            );
        }
        // `notifications` top-level toggles Notification Drawer (`Mod+N`), while `studio notifications` opens Domain 9
        assert_eq!(
            parse_cli_request(["notifications"]).unwrap(),
            DaemonRequest::Notifications
        );
        assert_eq!(
            parse_cli_request(["studio", "notifications"]).unwrap(),
            DaemonRequest::Studio(Some(StudioTab::NotificationsKeybinds))
        );
        assert_eq!(
            parse_cli_request(["studio", "ai"]).unwrap(),
            DaemonRequest::Studio(Some(StudioTab::ConfigsAudit))
        );

        // Notifications, DND, Power, Bar, OSD
        assert_eq!(
            parse_cli_request(["notification-toggle"]).unwrap(),
            DaemonRequest::Notifications
        );
        assert_eq!(
            parse_cli_request(["notifications-clear"]).unwrap(),
            DaemonRequest::NotificationsClear
        );
        assert_eq!(
            parse_cli_request(["dnd"]).unwrap(),
            DaemonRequest::DoNotDisturbToggle
        );
        assert_eq!(
            parse_cli_request(["dnd-toggle"]).unwrap(),
            DaemonRequest::DoNotDisturbToggle
        );
        assert_eq!(
            parse_cli_request(["power"]).unwrap(),
            DaemonRequest::PowerMenu
        );
        assert_eq!(
            parse_cli_request(["bar-toggle"]).unwrap(),
            DaemonRequest::BarToggle
        );
        assert_eq!(
            parse_cli_request(["osd", "volume", "80"]).unwrap(),
            DaemonRequest::Osd(OsdPayload::Volume {
                percent: 80,
                muted: false,
                device_label: None,
            })
        );
        assert_eq!(
            parse_cli_request(["osd", "brightness", "65", "--output", "DP-6"]).unwrap(),
            DaemonRequest::Osd(OsdPayload::Brightness {
                percent: 65,
                output_name: Some("DP-6".to_string()),
            })
        );
        assert_eq!(
            parse_cli_request(["osd", "swatch", "#39C5BB"]).unwrap(),
            DaemonRequest::Osd(OsdPayload::Custom {
                icon: "swatch".to_string(),
                label: "#39C5BB".to_string(),
                progress: None,
            })
        );

        // Hardware, Media, Perf, Idle, Wallpaper, Expanded Theme Reload
        assert_eq!(
            parse_cli_request(["volume", "up"]).unwrap(),
            DaemonRequest::VolumeStep { delta: 5 }
        );
        assert_eq!(
            parse_cli_request(["volume", "down", "10"]).unwrap(),
            DaemonRequest::VolumeStep { delta: -10 }
        );
        assert_eq!(
            parse_cli_request(["volume", "mute"]).unwrap(),
            DaemonRequest::VolumeMuteToggle
        );
        assert_eq!(
            parse_cli_request(["volume", "mic"]).unwrap(),
            DaemonRequest::MicMuteToggle
        );
        assert_eq!(
            parse_cli(["volume", "set", "85"]).unwrap().command,
            CliCommand::VolumeSet { percent: 85 }
        );

        assert_eq!(
            parse_cli_request(["brightness", "up"]).unwrap(),
            DaemonRequest::BrightnessStep { delta: 5 }
        );
        assert_eq!(
            parse_cli_request(["brightness", "down", "15%"]).unwrap(),
            DaemonRequest::BrightnessStep { delta: -15 }
        );
        assert_eq!(
            parse_cli(["brightness", "set", "70"]).unwrap().command,
            CliCommand::BrightnessSet { percent: 70 }
        );

        for (arg, expected) in [
            ("play-pause", MediaCommand::PlayPause),
            ("play", MediaCommand::PlayPause),
            ("pause", MediaCommand::PlayPause),
            ("next", MediaCommand::Next),
            ("previous", MediaCommand::Previous),
            ("prev", MediaCommand::Previous),
            ("stop", MediaCommand::Stop),
        ] {
            assert_eq!(
                parse_cli_request(["media", arg]).unwrap(),
                DaemonRequest::MediaControl { command: expected }
            );
        }

        assert_eq!(
            parse_cli_request(["perf-cycle"]).unwrap(),
            DaemonRequest::PerfCycle
        );
        assert_eq!(
            parse_cli_request(["perf-set", "gaming", "manual"]).unwrap(),
            DaemonRequest::PerfSet {
                mode: PerfMode::Gaming
            }
        );
        assert_eq!(
            parse_cli_request(["perf-toggle-auto"]).unwrap(),
            DaemonRequest::PerfToggleAuto
        );
        assert_eq!(
            parse_cli_request(["perf-restore-auto"]).unwrap(),
            DaemonRequest::PerfToggleAuto
        );
        assert_eq!(
            parse_cli(["perf-status"]).unwrap().command,
            CliCommand::PerfStatus
        );
        assert_eq!(
            parse_cli_request(["idle-toggle"]).unwrap(),
            DaemonRequest::IdleToggle
        );

        assert_eq!(
            parse_cli_request(["wallpaper"]).unwrap(),
            DaemonRequest::WallpaperCycle
        );
        assert_eq!(
            parse_cli_request(["wallpaper", "cycle"]).unwrap(),
            DaemonRequest::WallpaperCycle
        );
        assert_eq!(
            parse_cli_request(["wallpaper", "set", "/tmp/nyx.png"]).unwrap(),
            DaemonRequest::WallpaperSet {
                path: "/tmp/nyx.png".to_string()
            }
        );
        assert_eq!(
            parse_cli_request(["wallpaper", "/tmp/legacy.webp"]).unwrap(),
            DaemonRequest::WallpaperSet {
                path: "/tmp/legacy.webp".to_string()
            }
        );

        // Expanded `theme-reload` flags
        assert_eq!(
            parse_cli_request([
                "theme-reload",
                "--preset",
                "miku_blueprint",
                "--light",
                "--edge",
                "top",
                "--eye-care",
                "night_warm",
                "--corner",
                "soft_tactile",
                "--locale",
                "en_US",
                "--opacity",
                "0.90",
                "--font-scale",
                "1.10",
            ])
            .unwrap(),
            DaemonRequest::ReloadTheme {
                preset: Some("miku_blueprint".to_string()),
                dark: Some(false),
                eye_care: Some("night_warm".to_string()),
                corner_profile: Some("soft_tactile".to_string()),
                rail_edge: Some(DockEdge::Top),
                locale: Some(UiLocale::EnUs),
                opacity_override: Some(0.90),
                font_scale: Some(1.10),
            }
        );
        assert_eq!(
            parse_cli_request(["reload-theme", "obsidian_chamfer", "dark"]).unwrap(),
            DaemonRequest::reload_theme_simple(Some("obsidian_hud".to_string()), Some(true))
        );
        assert!(parse_cli_request(["theme-reload", "--opacity", "0.30"]).is_err());
        assert!(parse_cli_request(["theme-reload", "--font-scale", "2.0"]).is_err());

        // Lock, Launch, Color-Pick, Global Flags & Monkey CLI parsing
        assert_eq!(
            parse_cli_request(["lock"]).unwrap(),
            DaemonRequest::LockSession
        );
        assert_eq!(
            parse_cli(["launch", "audio"]).unwrap().command,
            CliCommand::Rpc(DaemonRequest::Studio(Some(StudioTab::AudioCapture)))
        );
        assert_eq!(
            parse_cli(["launch", "terminal", "--", "-e", "btop"])
                .unwrap()
                .command,
            CliCommand::Launch {
                category: LaunchCategory::Terminal,
                extra_args: vec!["-e".to_string(), "btop".to_string()],
            }
        );

        let inv = parse_cli([
            "--json",
            "--socket",
            "/tmp/custom.sock",
            "monkey",
            "--seed",
            "0xCAFEBABE",
            "--rounds",
            "2",
            "--wayland-input",
            "--report",
            "/tmp/monkey.json",
        ])
        .unwrap();
        assert_eq!(inv.format, OutputFormat::Json);
        assert_eq!(
            inv.socket_path.as_deref(),
            Some(Path::new("/tmp/custom.sock"))
        );
        assert_eq!(
            inv.command,
            CliCommand::Monkey(MonkeyCliArgs {
                seed: 0xCAFE_BABE,
                rounds: 2,
                wayland_input: true,
                report_path: Some("/tmp/monkey.json".into()),
                ..MonkeyCliArgs::default()
            })
        );

        assert_eq!(
            parse_cli_request(["monkey-toggle-deck", "500"]).unwrap(),
            DaemonRequest::MonkeyProbe(MonkeyAction::RapidSurfaceToggle {
                surface: ShellSurface::QuickDeck,
                iterations: 500
            })
        );
        assert!(parse_cli_request(Vec::<String>::new()).is_err());
    }

    #[test]
    fn all_human_cli_outputs_strictly_obey_pure_single_language_rules() {
        let mut snap_zh = ShellStateSnapshot {
            locale: UiLocale::ZhCn,
            rail_edge: DockEdge::Top,
            open_surfaces: vec!["selandia-omniray".to_string(), "selandia-ai".to_string()],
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
                    surface: "selandia-ai".to_string(),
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
                    mapped_surfaces: vec!["selandia-rail".to_string()],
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
                    surface: "selandia-ai".to_string(),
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
    fn xkb_keymap_and_evdev_table_cover_all_monkey_keyboard_gate_keys() {
        assert_eq!(gdk_keyval_to_evdev(0xff1b), EVDEV_KEY_ESC);
        assert_eq!(gdk_keyval_to_evdev(0xff09), EVDEV_KEY_TAB);
        assert_eq!(gdk_keyval_to_evdev(0x0061), EVDEV_KEY_A);
        assert_eq!(gdk_keyval_to_evdev(0x0064), EVDEV_KEY_D);
        assert_eq!(gdk_keyval_to_evdev(0x006c), EVDEV_KEY_L);
        assert_eq!(gdk_keyval_to_evdev(0xff52), EVDEV_KEY_UP);
        assert_eq!(gdk_keyval_to_evdev(0xff53), EVDEV_KEY_RIGHT);
        assert_eq!(gdk_keyval_to_evdev(0xff54), EVDEV_KEY_DOWN);

        // Verify XKB keymap includes evdev+8 mappings for ESC(9), TAB(23), A(38), D(40), L(46), UP(111), RIGHT(114), DOWN(116)
        for required_fragment in [
            "<ESC>  = 9;",
            "<TAB>  = 23;",
            "<AC01> = 38;",
            "<AC03> = 40;",
            "<AC09> = 46;",
            "<UP>   = 111;",
            "<RGHT> = 114;",
            "<DOWN> = 116;",
            "key <AC03> { [ d, D ] };",
            "key <AC09> { [ l, L ] };",
        ] {
            assert!(
                MINIMAL_XKB_KEYMAP.contains(required_fragment),
                "MINIMAL_XKB_KEYMAP missing '{required_fragment}'"
            );
        }
    }

    #[test]
    fn resolves_zero_python_launch_plans_and_wraps_headless_tui_apps() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-launch-test-{}-{}",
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
            vec!["-e".to_string(), yazi_path.display().to_string()]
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
                "-e".to_string(),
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

    #[tokio::test]
    async fn lock_uses_daemon_when_online_and_falls_back_to_selandia_lock_when_unreachable() {
        let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
        let fake_bin_dir = harness.temp_dir.join("bin");
        fs::create_dir_all(&fake_bin_dir).unwrap();
        let fake_locker = fake_bin_dir.join("selandia-lock");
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
    async fn v2_commands_locale_toggle_dock_edge_record_ocr_ai_and_event_stream_execute_cleanly() {
        let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;

        execute_invocation(CliInvocation {
            socket_path: Some(harness.socket_path.clone()),
            format: OutputFormat::Json,
            command: CliCommand::VolumeSet { percent: 92 },
        })
        .await
        .unwrap();

        execute_invocation(CliInvocation {
            socket_path: Some(harness.socket_path.clone()),
            format: OutputFormat::Human,
            command: CliCommand::BrightnessSet { percent: 44 },
        })
        .await
        .unwrap();

        // Toggle locale ZhCn -> EnUs
        execute_invocation(CliInvocation {
            socket_path: Some(harness.socket_path.clone()),
            format: OutputFormat::Human,
            command: CliCommand::LocaleToggle,
        })
        .await
        .unwrap();

        // Set dock edge -> Top, toggle recording -> true, open AI drawer, trigger OCR
        for cmd_args in [
            vec!["dock-edge", "top"],
            vec!["record", "toggle"],
            vec!["record", "status"],
            vec!["ai"],
            vec!["ocr"],
        ] {
            let mut inv = parse_cli(cmd_args).unwrap();
            inv.socket_path = Some(harness.socket_path.clone());
            execute_invocation(inv).await.unwrap();
        }

        let guard = harness.state.lock().await;
        assert_eq!(guard.snapshot.audio_volume_percent, 92);
        assert_eq!(guard.snapshot.brightness_percent, 44);
        assert_eq!(guard.snapshot.locale, UiLocale::EnUs);
        assert_eq!(guard.snapshot.rail_edge, DockEdge::Top);
        assert!(guard.snapshot.recording_active);
        assert!(guard.snapshot.open_surfaces.iter().any(|s| s == "selandia-ai"));
        assert!(!guard.clipboard_ring.is_empty());
        drop(guard);

        let sock_for_watcher = harness.socket_path.clone();
        let watcher = tokio::spawn(async move {
            execute_invocation(CliInvocation {
                socket_path: Some(sock_for_watcher),
                format: OutputFormat::Json,
                command: CliCommand::Events { limit: Some(2) },
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::PerfCycle).await;
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::IdleToggle).await;

        tokio::time::timeout(Duration::from_secs(2), watcher)
            .await
            .expect("events watcher completed in time")
            .expect("join ok")
            .expect("events command ok");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn full_5_stage_chaos_monkey_suite_passes_with_sni_tray_4_edges_2_locales_and_18_presets()
    {
        let harness = MockShellHarness::spawn(true, FaultInjection::default()).await;
        assert!(
            harness.dbus_address.is_some(),
            "private isolated dbus-daemon should start cleanly on Arch host"
        );

        let report_path = harness.temp_dir.join("monkey-report.json");
        let cfg = MonkeyConfig {
            socket_path: harness.socket_path.clone(),
            seed: 0x5E1A_4D1A_C0DE_2026,
            rounds: 1,
            warmup_ops: 50,
            jitter_max_ms: 0,
            dbus_address: harness.dbus_address.clone(),
            wayland_input: false,
            report_path: Some(report_path.clone()),
            thresholds: MonkeyThresholds::default(),
        };

        let report = run_monkey_suite(cfg).await.expect("monkey suite executed");
        assert!(
            report.passed,
            "expected all 5 monkey stages to pass, failures: {:?}",
            report.failures
        );
        assert_eq!(report.stages.len(), 5);
        assert!(
            report.stages[0].operations >= 600,
            "Stage 1 must run 600+ surface ops"
        );
        assert!(
            report.stages[1].operations >= 300,
            "Stage 2 must run 300+ input/focus ops"
        );
        assert_eq!(
            report.dbus_notifications_sent, 120,
            "Stage 3 must send 120 real zbus D-Bus Notify calls"
        );
        assert!(
            report.dbus_notifications_closed >= 40,
            "Stage 3 must exercise rapid CloseNotification calls"
        );
        assert_eq!(
            report.sni_tray_items_tested, 4,
            "Stage 3 must register & disconnect-prune 4 synthetic SNI + DBusMenu tray items"
        );
        assert!(
            report.stages[3].operations >= 50,
            "Stage 4 must fuzz 50+ clipboard payloads"
        );
        assert!(
            report.stages[4].operations >= 36,
            "Stage 5 must run 36+ theme/dock/locale hot-swaps"
        );
        assert_eq!(
            report.dock_edges_exercised.len(),
            4,
            "all 4 DockEdges (left, right, top, bottom) must be exercised"
        );
        assert_eq!(
            report.locales_exercised.len(),
            2,
            "both en_US and zh_CN locales must be exercised"
        );
        assert_eq!(
            report.presets_exercised.len(),
            18,
            "all 18 WCAG AAA presets must be exercised"
        );
        assert_eq!(
            report.corner_profiles_exercised.len(),
            3,
            "all 3 structural CornerProfiles (ArchitecturalCrisp, SoftTactile, TechnicalChamfer) must be exercised"
        );
        assert!(report.gtk_warnings.is_empty());
        assert!(report.rss_delta_kib <= 24 * 1024);
        assert!(report.fd_delta <= 4);
        assert!(report.overall_latency.p99_us < 16_000);

        let disk_json = fs::read_to_string(&report_path).expect("read monkey-report.json");
        let decoded: MonkeySuiteReport =
            serde_json::from_str(&disk_json).expect("deserialize monkey-report.json");
        assert_eq!(decoded, report);
    }

    #[tokio::test]
    async fn monkey_suite_catches_osd_focus_steal_css_warnings_and_resource_leaks() {
        let faults = FaultInjection {
            steal_focus_on_osd: true,
            emit_css_warning: true,
            synthetic_rss_leak_kib: 0,
            synthetic_fd_leak: 0,
        };
        let harness = MockShellHarness::spawn(false, faults).await;

        let state_ref = std::sync::Arc::clone(&harness.state);
        let leak_injector = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let mut guard = state_ref.lock().await;
            guard.faults.synthetic_rss_leak_kib = 30 * 1024;
            guard.faults.synthetic_fd_leak = 8;
        });

        let cfg = MonkeyConfig {
            socket_path: harness.socket_path.clone(),
            seed: 42,
            rounds: 1,
            warmup_ops: 10,
            jitter_max_ms: 1,
            dbus_address: None,
            wayland_input: false,
            report_path: None,
            thresholds: MonkeyThresholds::default(),
        };

        let report = run_monkey_suite(cfg)
            .await
            .expect("faulty monkey run completed");
        let _ = leak_injector.await;

        assert!(!report.passed, "faulty daemon MUST fail monkey suite");
        let joined_failures = report.failures.join(" | ");
        assert!(
            joined_failures.contains("FOCUS STEAL") || joined_failures.contains("focused_app_id"),
            "must detect OSD focus steal: {joined_failures}"
        );
        assert!(
            joined_failures.contains("warning"),
            "must detect GTK CSS warning: {joined_failures}"
        );
        assert!(
            joined_failures.contains("RSS delta"),
            "must detect >24 MiB RSS leak: {joined_failures}"
        );
        assert!(
            joined_failures.contains("FD delta"),
            "must detect >+4 FD leak: {joined_failures}"
        );
    }

    #[tokio::test]
    async fn oneshot_hotkey_rpc_executes_within_sub_millisecond_budget() {
        let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::Ping)
            .await
            .unwrap();

        let mut samples_us = Vec::with_capacity(50);
        for step in 0..50u32 {
            let args = match step % 6 {
                0 => ["launcher"],
                1 => ["ai"],
                2 => ["quick"],
                3 => ["perf-cycle"],
                4 => ["bar-toggle"],
                _ => ["appearance"],
            };
            let t0 = std::time::Instant::now();
            let req = parse_cli_request(args).unwrap();
            let _ = IpcClient::send_oneshot(&harness.socket_path, req)
                .await
                .unwrap();
            samples_us.push(u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX));
        }
        samples_us.sort_unstable();
        let median_us = samples_us[samples_us.len() / 2];
        let budget_us = if cfg!(debug_assertions) { 2_000 } else { 500 };
        assert!(
            median_us < budget_us,
            "expected median oneshot CLI+IPC dispatch < {budget_us} us, got {median_us} us"
        );
    }

    #[test]
    fn deterministic_prng_and_clipboard_corpus_are_seed_reproducible() {
        let mut rng_a = MonkeyRng::new(0x1234_5678_9ABC_DEF0);
        let mut rng_b = MonkeyRng::new(0x1234_5678_9ABC_DEF0);
        let corpus_a = build_clipboard_fuzz_corpus(&mut rng_a, 1);
        let corpus_b = build_clipboard_fuzz_corpus(&mut rng_b, 1);
        assert_eq!(corpus_a.len(), 56);
        assert_eq!(corpus_a, corpus_b);
        assert!(
            corpus_a.iter().any(|(_, b)| b.len() == 2 * 1024 * 1024),
            "corpus must include 2 MiB blob"
        );
        assert!(
            corpus_a
                .iter()
                .any(|(m, b)| m == "image/png" && b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() > 50),
            "corpus must include valid miniature PNG"
        );
    }
}
