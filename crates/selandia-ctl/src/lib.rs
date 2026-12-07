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
    execute_invocation, find_executable_in_path, parse_niri_picked_color,
    prepare_lock_with_fallback, resolve_launch_plan, resolve_lock_fallback_binary,
};
pub use cli::{
    CliCommand, CliInvocation, CliParseError, ColorFormat, HELP_TEXT, LaunchCategory,
    MonkeyCliArgs, OutputFormat, parse_cli, parse_cli_request, resolve_studio_tab_alias,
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

    use selandia_ipc::{
        DaemonEvent, DaemonRequest, IpcClient, MediaCommand, MonkeyAction, OsdPayload, PerfMode,
        ShellSurface, StudioTab, SurfaceAction,
    };

    use super::*;
    use crate::mock_daemon::{FaultInjection, MockShellHarness};

    #[test]
    fn parses_all_modern_subcommands_and_desktop_script_aliases() {
        // Core surfaces & legacy `niri/scripts/desktop` + `binds/*.kdl` aliases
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
        assert_eq!(
            parse_cli_request(["studio", "audio"]).unwrap(),
            DaemonRequest::Studio(Some(StudioTab::AudioStreams))
        );

        // Direct Studio tab subcommand aliases required by Deliverable 1
        let tab_aliases = [
            ("appearance", StudioTab::VisualThemes),
            ("wallpapers", StudioTab::VisualThemes),
            ("displays", StudioTab::DisplayLayout),
            ("sound", StudioTab::AudioStreams),
            ("network", StudioTab::NetworkBluetooth),
            ("bluetooth", StudioTab::NetworkBluetooth),
            ("performance", StudioTab::PerformanceHardware),
            ("shortcuts", StudioTab::KeybindsConfig),
            ("configs", StudioTab::KeybindsConfig),
            ("backup", StudioTab::KeybindsConfig),
            ("ai", StudioTab::KeybindsConfig),
        ];
        for (alias, expected_tab) in tab_aliases {
            assert_eq!(
                parse_cli_request([alias]).unwrap(),
                DaemonRequest::Studio(Some(expected_tab)),
                "direct tab alias '{alias}' mismatch"
            );
            assert_eq!(
                parse_cli_request(["studio", alias]).unwrap(),
                DaemonRequest::Studio(Some(expected_tab)),
                "studio tab arg '{alias}' mismatch"
            );
        }

        // Notifications, DND, Power, Bar, OSD
        assert_eq!(
            parse_cli_request(["notifications"]).unwrap(),
            DaemonRequest::Notifications
        );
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

        // Hardware, Media, Perf, Idle, Wallpaper, Theme Reload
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

        assert_eq!(
            parse_cli_request(["theme-reload", "--preset", "miku_blueprint", "--light"]).unwrap(),
            DaemonRequest::ReloadTheme {
                preset: Some("nyx_architectural".to_string()),
                dark: Some(false),
            }
        );
        assert_eq!(
            parse_cli_request(["reload-theme", "obsidian_chamfer", "dark"]).unwrap(),
            DaemonRequest::ReloadTheme {
                preset: Some("obsidian_chamfer".to_string()),
                dark: Some(true),
            }
        );

        // Lock, Launch, Color-Pick, Global Flags & Monkey CLI parsing
        assert_eq!(
            parse_cli_request(["lock"]).unwrap(),
            DaemonRequest::LockSession
        );
        assert_eq!(
            parse_cli(["launch", "audio"]).unwrap().command,
            CliCommand::Rpc(DaemonRequest::Studio(Some(StudioTab::AudioStreams)))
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
            "--report",
            "/tmp/monkey.json",
        ])
        .unwrap();
        assert_eq!(inv.format, OutputFormat::Json);
        assert_eq!(inv.socket_path.as_deref(), Some(Path::new("/tmp/custom.sock")));
        assert_eq!(
            inv.command,
            CliCommand::Monkey(MonkeyCliArgs {
                seed: 0xCAFE_BABE,
                rounds: 2,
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

        // Direct GUI app lookup
        let browser = resolve_launch_plan(LaunchCategory::Browser, &[], Some(path_str), false).unwrap();
        assert_eq!(browser.program, firefox_path);

        // TUI `yazi` & `nvim` from Niri hotkey (`stdin_is_tty == false`) automatically wrap in terminal!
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

        // Inside an interactive TTY (`stdin_is_tty == true`), `nvim` execs directly!
        let editor_tty =
            resolve_launch_plan(LaunchCategory::Editor, &[], Some(path_str), true).unwrap();
        assert_eq!(editor_tty.program, nvim_path);

        // Once GUI `antigravity` is installed in PATH, it takes precedence over `nvim`.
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

        // 1. Online daemon locks over IPC in <0.5ms.
        let online = prepare_lock_with_fallback(
            &harness.socket_path,
            Some(fake_bin_dir.to_str().unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(online, LockOutcome::LockedViaDaemon);

        // 2. Unreachable socket falls back directly to `selandia-lock` so Mod+L NEVER fails!
        let dead_sock = harness.temp_dir.join("nonexistent-daemon.sock");
        let fallback =
            prepare_lock_with_fallback(&dead_sock, Some(fake_bin_dir.to_str().unwrap()))
                .await
                .unwrap();
        assert_eq!(fallback, LockOutcome::ExecFallback(fake_locker));
    }

    #[tokio::test]
    async fn color_pick_parses_niri_json_and_dispatches_clipboard_plus_swatch_osd() {
        // Test both unwrapped `niri msg --json pick-color` and raw `$NIRI_SOCKET` envelope formats.
        let picked = parse_niri_picked_color(r#"{"rgb": [0.22352941, 0.77254903, 0.73333335]}"#)
            .expect("parse normalized RGB");
        assert_eq!(picked, PickedColor { r: 57, g: 197, b: 187 });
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
        assert!(matches!(ev1, DaemonEvent::ClipboardUpdated { preview, .. } if preview == "#39C5BB"));
        assert!(matches!(
            ev2,
            DaemonEvent::OsdTriggered(OsdPayload::Custom { icon, label, .. })
            if icon == "color-swatch:#39C5BB" && label.contains("#39C5BB")
        ));
    }

    #[tokio::test]
    async fn volume_set_brightness_set_and_event_stream_execute_cleanly() {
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

        let guard = harness.state.lock().await;
        assert_eq!(guard.snapshot.audio_volume_percent, 92);
        assert_eq!(guard.snapshot.brightness_percent, 44);
        drop(guard);

        // Verify `events --count 2` live stream watcher terminates cleanly after receiving 2 events.
        let sock_for_watcher = harness.socket_path.clone();
        let watcher = tokio::spawn(async move {
            execute_invocation(CliInvocation {
                socket_path: Some(sock_for_watcher),
                format: OutputFormat::Json,
                command: CliCommand::Events { limit: Some(2) },
            })
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::PerfCycle).await;
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::IdleToggle).await;

        tokio::time::timeout(std::time::Duration::from_secs(2), watcher)
            .await
            .expect("events watcher completed in time")
            .expect("join ok")
            .expect("events command ok");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn full_5_stage_chaos_monkey_suite_passes_against_mock_shell_and_private_dbus() {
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
            jitter_max_ms: 0, // Zero artificial sleep in unit test while running full 1,100+ op workload!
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
        assert!(report.stages[0].operations >= 600, "Stage 1 must run 600+ surface ops");
        assert!(report.stages[1].operations >= 300, "Stage 2 must run 300+ input/focus ops");
        assert_eq!(
            report.dbus_notifications_sent, 120,
            "Stage 3 must send 120 real zbus D-Bus Notify calls"
        );
        assert!(
            report.dbus_notifications_closed >= 40,
            "Stage 3 must exercise rapid CloseNotification calls"
        );
        assert!(report.stages[3].operations >= 50, "Stage 4 must fuzz 50+ clipboard payloads");
        assert!(report.stages[4].operations >= 30, "Stage 5 must run 30+ theme hot-swaps");
        assert_eq!(report.presets_exercised.len(), 6, "all 6 presets must be exercised");
        assert_eq!(
            report.corner_profiles_exercised.len(),
            3,
            "all 3 structural CornerProfiles (ArchitecturalCrisp, SoftTactile, TechnicalChamfer) must be exercised"
        );
        assert!(report.gtk_warnings.is_empty());
        assert!(report.rss_delta_kib <= 24 * 1024);
        assert!(report.fd_delta <= 4);
        assert!(report.overall_latency.p99_us < 16_000);

        // Verify JSON report was written atomically and deserializes cleanly.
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
            synthetic_rss_leak_kib: 32 * 1024, // +32 MiB > +24 MiB budget
            synthetic_fd_leak: 9,              // +9 FDs > +4 FD budget
        };
        let harness = MockShellHarness::spawn(false, faults).await;
        // Inject leaks AFTER baseline? Note if synthetic leak is constant from start, delta would be 0,
        // so let's mutate synthetic leaks mid-run or verify focus-steal + CSS warning first, then dynamic leak!
        {
            let mut guard = harness.state.lock().await;
            guard.faults.synthetic_rss_leak_kib = 0;
            guard.faults.synthetic_fd_leak = 0;
        }

        let state_ref = std::sync::Arc::clone(&harness.state);
        let leak_injector = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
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

        let report = run_monkey_suite(cfg).await.expect("faulty monkey run completed");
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
        // Warm up listener once.
        let _ = IpcClient::send_oneshot(&harness.socket_path, DaemonRequest::Ping)
            .await
            .unwrap();

        let mut samples_us = Vec::with_capacity(50);
        for step in 0..50u32 {
            let args = match step % 5 {
                0 => ["launcher"],
                1 => ["quick"],
                2 => ["perf-cycle"],
                3 => ["bar-toggle"],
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
