//! CLI argument parser, Studio alias, theme-reload, and XKB/evdev keymap tests.
//!
//! - **Owns**: Tests for `parse_cli`, `parse_cli_request`, Studio domain/alias mapping, and
//!   virtual keyboard keymap coverage.
//! - **Does NOT own**: Live daemon execution (`monkey_and_rpc.rs`, `ipc_and_v020.rs`).
//! - **Safety boundary**: Strictly pure in-memory assertions.

use std::path::Path;

use niridesk_ipc::{
    DaemonRequest, DockEdge, MediaCommand, MonkeyAction, OsdPayload, PerfMode, ShellSurface,
    StudioTab, SurfaceAction, UiLocale,
};

use crate::wayland_input::{
    EVDEV_KEY_A, EVDEV_KEY_D, EVDEV_KEY_DOWN, EVDEV_KEY_ESC, EVDEV_KEY_L, EVDEV_KEY_RIGHT,
    EVDEV_KEY_TAB, EVDEV_KEY_UP, MINIMAL_XKB_KEYMAP, gdk_keyval_to_evdev,
};
use crate::{
    CliCommand, LaunchCategory, MonkeyCliArgs, OutputFormat, parse_cli, parse_cli_request,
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

    // `home` overview + all 10 canonical `StudioTab` domains (11 pages)
    assert_eq!(StudioTab::ALL.len(), 11);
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

    // All 25+ legacy subcommand aliases mapped to the 10 StudioTab domains + `home` overview
    let direct_legacy_aliases = [
        ("home", StudioTab::Home),
        ("overview", StudioTab::Home),
        ("dashboard", StudioTab::Home),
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
    // `start` is too generic as a top-level verb, but resolves to Home as a Studio argument.
    assert!(parse_cli_request(["start"]).is_err());
    assert_eq!(
        parse_cli_request(["studio", "start"]).unwrap(),
        DaemonRequest::Studio(Some(StudioTab::Home))
    );
    // Bare `studio` keeps opening Studio with no explicit page (Studio lands on Home).
    assert_eq!(
        parse_cli_request(["studio"]).unwrap(),
        DaemonRequest::Studio(None)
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
        parse_cli_request(["osd", "brightness", "65", "--output", "DP-1"]).unwrap(),
        DaemonRequest::Osd(OsdPayload::Brightness {
            percent: 65,
            output_name: Some("DP-1".to_string()),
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
            mode: PerfMode::Gaming,
            auto_enabled: Some(false),
        }
    );
    assert_eq!(
        parse_cli_request(["perf-set", "balanced", "auto"]).unwrap(),
        DaemonRequest::PerfSet {
            mode: PerfMode::Balanced,
            auto_enabled: Some(true),
        }
    );
    assert_eq!(
        parse_cli_request(["perf-toggle-auto"]).unwrap(),
        DaemonRequest::PerfToggleAuto
    );
    assert_eq!(
        parse_cli_request(["perf-restore-auto"]).unwrap(),
        DaemonRequest::PerfSetAuto { enabled: true }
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
        parse_cli_request(["wallpaper", "set", "/tmp/niridesk.png"]).unwrap(),
        DaemonRequest::WallpaperSet {
            path: "/tmp/niridesk.png".to_string()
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
            reduced_motion: None,
            clear_opacity_override: false,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        }
    );
    assert_eq!(
        parse_cli_request(["reload-theme", "obsidian_chamfer", "dark"]).unwrap(),
        DaemonRequest::reload_theme_simple(Some("obsidian_hud".to_string()), Some(true))
    );
    assert!(parse_cli_request(["theme-reload", "--opacity", "0.30"]).is_err());
    assert!(parse_cli_request(["theme-reload", "--font-scale", "2.0"]).is_err());
    assert_eq!(
        parse_cli_request(["rail-reload"]).unwrap(),
        DaemonRequest::ReloadRailLayout
    );
    assert_eq!(
        parse_cli_request(["reload-rail-layout"]).unwrap(),
        DaemonRequest::ReloadRailLayout
    );
    assert!(parse_cli_request(["rail-reload", "extra"]).is_err());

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
fn theme_reload_positional_dark_and_light_parse_polarity_without_preset() {
    let dark_req = parse_cli_request(["theme-reload", "dark"]).unwrap();
    assert_eq!(
        dark_req,
        DaemonRequest::reload_theme_simple(None, Some(true))
    );

    let light_req = parse_cli_request(["theme-reload", "light"]).unwrap();
    assert_eq!(
        light_req,
        DaemonRequest::reload_theme_simple(None, Some(false))
    );

    let both_req = parse_cli_request(["theme-reload", "niridesk-architectural", "light"]).unwrap();
    assert_eq!(
        both_req,
        DaemonRequest::reload_theme_simple(Some("niridesk_architectural".into()), Some(false))
    );
}

#[test]
fn subcommand_parsers_reject_empty_workspace_flag_trailing_media_args_and_invalid_deck_iters() {
    assert!(parse_cli(["workspace", "rename", "foo", "--workspace="]).is_err());
    assert!(parse_cli(["workspace", "rename", "bad\u{0007}name"]).is_err());
    assert!(parse_cli(["media", "play", "extra"]).is_err());
    assert!(parse_cli(["perf-set", "balanced", "manual", "extra"]).is_err());
    assert!(parse_cli(["wallpaper", "cycle", "extra"]).is_err());
    assert!(parse_cli(["wallpaper", "set", "/tmp/a.png", "extra"]).is_err());
    assert!(parse_cli(["monkey-toggle-deck", "0"]).is_err());
    assert!(parse_cli(["monkey-toggle-deck", "99999"]).is_err());
    assert!(parse_cli(["monkey-toggle-deck", "10", "extra"]).is_err());

    let doc = parse_cli(["doctor", "--bundle=/tmp/x.tar.gz", "--journal-lines=50"]).unwrap();
    match doc.command {
        CliCommand::Doctor(args) => {
            assert_eq!(args.bundle_path, Some(std::path::PathBuf::from("/tmp/x.tar.gz")));
            assert_eq!(args.journal_lines, 50);
            assert!(args.include_journal);
        }
        other => panic!("expected Doctor command, got {other:?}"),
    }
}

#[test]
fn absolute_brightness_requires_a_visible_level() {
    for level in ["0","0%","101","255%"] {
        assert!(parse_cli_request(["brightness", "set", level]).is_err());
    }
    for level in ["1%","100"] {
        assert!(parse_cli_request(["brightness", "set", level]).is_ok());
    }
}
