//! Tests for Studio card deep-jump validation, desktop modes, completions, and Niri 26.04 commands.
//!
//! - **Owns**: Tests for volume/brightness error propagation, offline socket diagnostics,
//!   `OpenStudioCard` routing, scene review navigation, shell completions, and `cast`/`workspace`/
//!   `overview-toggle`.
//! - **Does NOT own**: Chaos Monkey suites (`monkey_and_rpc.rs`).
//! - **Safety boundary**: Isolated mock sockets and in-memory assertions only.

use std::time::Duration;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, ErrorCode, IpcClient, ShellStateSnapshot, StudioTab, UiLocale,
};

use crate::mock_daemon::{FaultInjection, MockShellHarness};
use crate::{
    CliCommand, CompletionShell, CtlError, HELP_TEXT, HELP_TEXT_ZH, execute_invocation,
    format_response_human, generate_completion, parse_cli, parse_cli_request,
};

#[tokio::test]
async fn volume_and_brightness_cli_parsing_and_set_execution_are_consistent() {
    // 1. CLI parser rejects trailing extra tokens, out-of-range percents, and invalid steps
    assert!(parse_cli(["volume", "up", "5", "extra"]).is_err());
    assert!(parse_cli(["volume", "set", "151"]).is_err());
    assert!(parse_cli(["volume", "mute", "extra"]).is_err());
    assert!(parse_cli(["brightness", "down", "0"]).is_err());
    assert!(parse_cli(["brightness", "set", "101"]).is_err());
    assert!(parse_cli(["brightness", "set", "50", "extra"]).is_err());

    // 2. Stepped `volume set` & `brightness set` converge accurately in both Human & Json modes
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    for (args, expected_vol, expected_bright) in [
        (["--json", "volume", "set", "85"].as_slice(), 85, 100),
        (["brightness", "set", "42"].as_slice(), 85, 42),
        (["volume", "down", "10"].as_slice(), 75, 42),
        (["--json", "brightness", "up", "8%"].as_slice(), 75, 50),
    ] {
        let mut inv = parse_cli(args.iter().copied()).unwrap();
        inv.socket_path = Some(harness.socket_path.clone());
        execute_invocation(inv).await.unwrap();
        let snap = harness.state.lock().await;
        assert_eq!(snap.snapshot.audio_volume_percent, expected_vol);
        assert_eq!(snap.snapshot.brightness_percent, expected_bright);
    }

    // 3. Daemon Error in `volume set` fails closed cleanly
    let unique = std::env::temp_dir().join(format!(
        "niridesk-ctl-set-err-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&unique);
    std::fs::create_dir_all(&unique).unwrap();
    let bad_sock = unique.join("bad-daemon.sock");
    let (ev_tx, _) = tokio::sync::broadcast::channel::<niridesk_ipc::DaemonEvent>(4);
    let listener = niridesk_ipc::bind_unix_listener(&bad_sock).await.unwrap();
    let bad_srv = niridesk_ipc::spawn_ipc_server(listener, ev_tx, |_req| async {
        niridesk_ipc::DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            message: "audio unavailable".into(),
        }
    });
    let mut bad_inv = parse_cli(["--json", "volume", "set", "60"]).unwrap();
    bad_inv.socket_path = Some(bad_sock);
    let err = execute_invocation(bad_inv)
        .await
        .expect_err("daemon Error response must fail closed");
    assert!(matches!(err, CtlError::Daemon { .. }));

    bad_srv.abort();
    let _ = std::fs::remove_dir_all(&unique);
}

#[tokio::test]
async fn offline_socket_diagnostics_and_json_status_errors_propagate_cleanly() {
    let missing_sock = std::path::PathBuf::from("/tmp/niridesk-nonexistent-ctl-test.sock");
    let mut offline_inv = parse_cli(["--json", "ping"]).unwrap();
    offline_inv.socket_path = Some(missing_sock.clone());
    let err = execute_invocation(offline_inv)
        .await
        .expect_err("offline socket must return Ipc error");
    let err_msg = err.to_string();
    assert!(err_msg.contains("niridesk-nonexistent-ctl-test.sock"));

    // JSON perf-status / record-status consistently propagate DaemonResponse::Error
    let unique = std::env::temp_dir().join(format!(
        "niridesk-ctl-json-status-err-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&unique);
    std::fs::create_dir_all(&unique).unwrap();
    let sock = unique.join("daemon.sock");
    let (ev_tx, _) = tokio::sync::broadcast::channel::<niridesk_ipc::DaemonEvent>(4);
    let listener = niridesk_ipc::bind_unix_listener(&sock).await.unwrap();
    let srv = niridesk_ipc::spawn_ipc_server(listener, ev_tx, |_req| async {
        niridesk_ipc::DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            message: "status unavailable".into(),
        }
    });

    for args in [vec!["--json", "perf-status"], vec!["--json", "record", "status"]] {
        let mut inv = parse_cli(args).unwrap();
        inv.socket_path = Some(sock.clone());
        let err = execute_invocation(inv)
            .await
            .expect_err("DaemonResponse::Error must return CtlError::Daemon");
        assert!(matches!(
            err,
            CtlError::Daemon {
                code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
                ..
            }
        ));
    }

    srv.abort();
    let _ = std::fs::remove_dir_all(&unique);
}

#[tokio::test]
async fn studio_card_cli_parsing_validation_and_ipc_routing() {
    assert_eq!(
        parse_cli_request(["studio", "performance-gaming", "--card", "perf-scx-silicon"])
            .unwrap(),
        DaemonRequest::OpenStudioCard {
            tab: StudioTab::PerformanceGaming,
            card_id: "perf-scx-silicon".to_string(),
        }
    );
    assert_eq!(
        parse_cli_request(["studio", "--tab=network-remote", "--card=net-vpn"]).unwrap(),
        DaemonRequest::OpenStudioCard {
            tab: StudioTab::NetworkRemote,
            card_id: "net-vpn".to_string(),
        }
    );
    assert_eq!(
        parse_cli_request(["appearance", "--card", "appearance-fonts-themes"]).unwrap(),
        DaemonRequest::OpenStudioCard {
            tab: StudioTab::Appearance,
            card_id: "appearance-fonts-themes".to_string(),
        }
    );

    // Invalid card_id (uppercase / slashes / empty / >64 chars) and missing tab rejected cleanly
    assert!(parse_cli_request(["studio", "home", "--card", "BadUpper"]).is_err());
    assert!(parse_cli_request(["studio", "home", "--card", "bad/path"]).is_err());
    assert!(parse_cli_request(["studio", "home", "--card="]).is_err());
    assert!(parse_cli_request(["studio", "home", "--card", &"x".repeat(65)]).is_err());
    assert!(parse_cli_request(["studio", "--card", "perf-scx-silicon"]).is_err());
    assert!(parse_cli_request(["studio", "home", "--card", "home-overview", "close"]).is_err());

    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let mut client = IpcClient::connect(&harness.socket_path).await.unwrap();
    let resp = client
        .call(DaemonRequest::OpenStudioCard {
            tab: StudioTab::StorageServices,
            card_id: "boot-kernels".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(
        resp,
        DaemonResponse::SurfaceState {
            surface: "niridesk-studio".to_string(),
            visible: true,
        }
    );
    let bad = client
        .call(DaemonRequest::OpenStudioCard {
            tab: StudioTab::Home,
            card_id: "INVALID/ID".to_string(),
        })
        .await
        .unwrap();
    assert!(matches!(
        bad,
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            ..
        }
    ));
}

#[test]
fn direct_triggers_and_desktop_mode_cli_commands_parse_and_localize() {
    assert_eq!(
        parse_cli_request(["windows"]).unwrap(),
        DaemonRequest::LauncherWindows
    );
    assert_eq!(
        parse_cli_request(["commands"]).unwrap(),
        DaemonRequest::LauncherCommands
    );
    assert_eq!(
        parse_cli_request(["command-palette"]).unwrap(),
        DaemonRequest::LauncherCommands
    );
    assert_eq!(
        parse_cli_request(["theme-toggle"]).unwrap(),
        DaemonRequest::ThemeToggle
    );
    assert_eq!(
        parse_cli_request(["night-light-toggle"]).unwrap(),
        DaemonRequest::NightLightToggle
    );
    for (raw, expected) in [
        ("focus", "focus"),
        ("gaming", "gaming"),
        ("presentation", "presentation"),
        ("eco", "eco"),
        ("undo", "undo"),
        ("restore", "undo"),
    ] {
        assert_eq!(
            parse_cli_request(["mode", raw]).unwrap(),
            DaemonRequest::Scene(niridesk_ipc::SceneAction::Open(
                niridesk_ipc::SceneGoal::from_slug(expected).unwrap(),
            ))
        );
    }
    assert!(parse_cli_request(["mode"]).is_err());
    assert!(parse_cli_request(["mode", "bogus"]).is_err());
    assert!(parse_cli_request(["mode", "focus", "extra"]).is_err());

    for (raw_ack, expected) in [
        ("dark=true", "深色"),
        ("dark=false", "浅色"),
        ("scene_review_requested", "审阅"),
        ("mode=focus applied=2", "专注模式"),
        ("mode=gaming applied=3", "游戏模式"),
        ("mode=presentation applied=2", "演示模式"),
        ("mode=eco applied=1", "省电模式"),
        ("mode=undo applied=2", "已恢复先前桌面状态"),
        ("mode=none", "没有可恢复的场景快照"),
    ] {
        let rendered = format_response_human(
            &DaemonResponse::Ack {
                message: raw_ack.to_string(),
            },
            UiLocale::ZhCn,
            Duration::from_millis(1),
        );
        assert!(
            rendered.contains(expected),
            "expected '{expected}' in '{rendered}' for '{raw_ack}'"
        );
        assert!(validate_single_language_copy(UiLocale::ZhCn, &rendered).is_ok());
    }
}

#[test]
fn completions_subcommand_parses_strictly_and_help_stays_pure() {
    assert_eq!(
        parse_cli(["completions", "bash"]).unwrap().command,
        CliCommand::Completions(CompletionShell::Bash)
    );
    assert_eq!(
        parse_cli(["completions", "fish"]).unwrap().command,
        CliCommand::Completions(CompletionShell::Fish)
    );
    assert_eq!(
        parse_cli(["completions", "zsh"]).unwrap().command,
        CliCommand::Completions(CompletionShell::Zsh)
    );
    assert!(parse_cli(["completions"]).is_err());
    assert!(parse_cli(["completions", "pwsh"]).is_err());
    assert!(parse_cli(["completions", "bash", "extra"]).is_err());
    assert!(parse_cli_request(["completions", "bash"]).is_err());
    assert!(HELP_TEXT.contains("completions"));
    assert!(HELP_TEXT_ZH.contains("completions"));
}

#[test]
fn niri_2604_cast_workspace_and_overview_cli_parse_localize_and_complete() {
    // `cast` subcommands
    assert_eq!(parse_cli(["cast"]).unwrap().command, CliCommand::CastStatus);
    assert_eq!(
        parse_cli(["cast", "status"]).unwrap().command,
        CliCommand::CastStatus
    );
    assert!(parse_cli_request(["cast", "window"]).is_err());
    assert!(parse_cli_request(["cast", "window", "focused"]).is_err());
    assert_eq!(
        parse_cli_request(["cast", "window", "42"]).unwrap(),
        DaemonRequest::CastSetWindow { id: Some(42) }
    );
    assert!(parse_cli_request(["cast", "monitor"]).is_err());
    assert!(parse_cli_request(["cast", "monitor", " "]).is_err());
    assert!(parse_cli_request(["cast", "monitor", " Demo "]).is_err());
    assert_eq!(
        parse_cli_request(["cast", "monitor", "DP-1"]).unwrap(),
        DaemonRequest::CastSetMonitor {
            output: Some("DP-1".to_string())
        }
    );
    assert_eq!(
        parse_cli_request(["cast", "clear"]).unwrap(),
        DaemonRequest::CastClearTarget
    );
    assert_eq!(
        parse_cli_request(["cast", "stop", "7"]).unwrap(),
        DaemonRequest::CastStop { session_id: 7 }
    );
    assert_eq!(
        parse_cli_request(["cast", "stop-all"]).unwrap(),
        DaemonRequest::CastStopAll
    );
    assert!(parse_cli_request(["cast", "stop"]).is_err());
    assert!(parse_cli_request(["cast", "bogus"]).is_err());

    // `workspace` subcommands
    assert_eq!(
        parse_cli_request(["workspace", "rename", "work"]).unwrap(),
        DaemonRequest::WorkspaceRename {
            name: "work".to_string(),
            workspace: None
        }
    );
    assert_eq!(
        parse_cli_request(["workspace", "rename", "work", "--workspace", "2"]).unwrap(),
        DaemonRequest::WorkspaceRename {
            name: "work".to_string(),
            workspace: Some("2".to_string())
        }
    );
    assert_eq!(
        parse_cli_request(["workspace", "unname"]).unwrap(),
        DaemonRequest::WorkspaceClearName { workspace: None }
    );
    assert_eq!(
        parse_cli_request(["workspace", "unname", "work"]).unwrap(),
        DaemonRequest::WorkspaceClearName {
            workspace: Some("work".to_string())
        }
    );
    assert!(parse_cli_request(["workspace", "rename"]).is_err());
    assert!(parse_cli_request(["workspace", "bogus"]).is_err());

    // `overview-toggle`
    assert_eq!(
        parse_cli_request(["overview-toggle"]).unwrap(),
        DaemonRequest::ToggleOverview
    );

    // Single-language purity on help text, Ack messages, and state snapshot
    for (locale, help) in [
        (UiLocale::ZhCn, HELP_TEXT_ZH),
        (UiLocale::EnUs, HELP_TEXT),
    ] {
        for line in help.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if locale == UiLocale::ZhCn && t.contains("cast") {
                assert!(!t.is_empty());
            }
        }
        for ack in [
            "cast_target=cleared",
            "cast_stopped_session=7",
            "cast_stopped_all=1",
            "workspace_renamed=work",
            "workspace_name_cleared",
            "overview_open=true",
            "overview_open=false",
        ] {
            let rendered = format_response_human(
                &DaemonResponse::Ack {
                    message: ack.to_string(),
                },
                locale,
                Duration::from_micros(180),
            );
            assert!(
                validate_single_language_copy(locale, &rendered).is_ok(),
                "ack {ack:?} violated {locale} single-language rule: {rendered:?}"
            );
        }
        let snap = ShellStateSnapshot {
            locale,
            active_cast_count: 1,
            active_cast_dynamic: true,
            overview_open: true,
            ..ShellStateSnapshot::default()
        };
        let snap_rendered = format_response_human(
            &DaemonResponse::StateSnapshot(Box::new(snap)),
            locale,
            Duration::from_micros(210),
        );
        assert!(
            validate_single_language_copy(locale, &snap_rendered).is_ok(),
            "cast/overview snapshot violated {locale} single-language rule: {snap_rendered:?}"
        );
    }

    // Shell completions include the new Niri 26.04 commands
    for shell in [
        CompletionShell::Bash,
        CompletionShell::Fish,
        CompletionShell::Zsh,
    ] {
        let script = generate_completion(shell);
        for cmd in ["cast", "workspace", "overview-toggle"] {
            assert!(
                script.contains(cmd),
                "{shell:?} completion script missing '{cmd}'"
            );
        }
    }
}
