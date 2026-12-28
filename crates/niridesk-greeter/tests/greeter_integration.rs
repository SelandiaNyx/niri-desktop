//! Integration test suite for `niridesk-greeter` using isolated temp sockets and synthetic XDG dirs.
//!
//! Verifies `MockGreetdServer` Unix-socket auth/retry/OTP-challenge/cancellation and secret zeroization,
//! `.desktop` `Exec` quoting & Wayland/X11 session discovery, fallback config loading with WCAG AAA
//! contrast checks, and 4K offscreen PNG rendering.
//! Does NOT connect to any live system `greetd` socket or modify host configuration directories.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, EyeCareMode, WCAG_AAA_NORMAL, default_preset};
use niridesk_greeter::{
    AuthFlowOutcome, AuthMessageType, ClockSnapshot, DesktopSession, ErrorType,
    GreeterAuthVisualState, GreeterConfigOptions, GreeterFocus, GreeterFrameParams,
    GreetdClient, GreetdRequest, GreetdResponse, HoveredTarget, MockGreetdConfig, MockGreetdServer,
    PamBanner, PowerAction, SecretPasswordBuffer, SessionKind, cancel_active_session,
    default_session_index, discover_sessions_in_dirs, drive_challenge_response,
    drive_initial_login, load_greeter_config, parse_desktop_exec, render_greeter_preview_png,
    resolve_sessions_with_override,
};
use niridesk_ipc::UiLocale;

fn unique_tmp_path(tag: &str, ext: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    env::temp_dir().join(format!(
        "niridesk-greeter-int-{tag}-{}-{nanos}{ext}",
        std::process::id()
    ))
}

#[test]
fn mock_greetd_socket_full_login_and_wrong_password_retry() {
    let work = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let sock = work.join("mock-login.sock");
    let server = MockGreetdServer::spawn(
        sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "nd-wayland-4k!".to_string(),
            info_banner: None,
            expected_otp: None,
        },
    )
    .expect("spawn mock greetd Unix socket server");

    // 1. Wrong password triggers auth_error followed by clean cancel_session.
    let mut bad_buf = SecretPasswordBuffer::new();
    assert!(bad_buf.push_utf8("wrong-password"));
    let mut bad_bytes = bad_buf.take_secret_bytes();
    assert!(bad_buf.is_empty());

    let niri = DesktopSession::default_niri();
    let failed = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut bad_bytes,
        niri.command.clone(),
        niri.session_env(),
    )
    .expect("IPC roundtrip on wrong password");
    assert!(
        bad_bytes.iter().all(|&b| b == 0),
        "secret buffer must be zeroized after failed login"
    );
    assert!(matches!(
        failed,
        AuthFlowOutcome::Failed {
            error_type: ErrorType::AuthError,
            ..
        }
    ));

    // 2. Clean retry with correct password completes create_session -> secret -> start_session.
    let mut good_buf = SecretPasswordBuffer::new();
    assert!(good_buf.push_utf8("nd-wayland-4k!"));
    let mut good_bytes = good_buf.take_secret_bytes();

    let ok = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut good_bytes,
        niri.command.clone(),
        niri.session_env(),
    )
    .expect("IPC roundtrip on retry");
    assert!(
        good_bytes.iter().all(|&b| b == 0),
        "secret buffer must be zeroized after successful login"
    );
    assert!(matches!(ok, AuthFlowOutcome::SessionStarted));

    let transcript = server.transcript();
    assert_eq!(transcript.auth_errors_returned, 1);
    assert_eq!(transcript.cancelled_count, 1);
    assert_eq!(transcript.started_cmd, Some(vec!["niri-session".to_string()]));
    assert!(
        transcript
            .started_env
            .as_ref()
            .is_some_and(|env| env.contains(&"XDG_SESSION_TYPE=wayland".to_string())
                && env.contains(&"XDG_CURRENT_DESKTOP=niri".to_string()))
    );
}

#[test]
fn mock_greetd_socket_raw_protocol_and_mid_challenge_cancel() {
    let work = niridesk_sys::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let sock = work.join("raw-proto.sock");
    let server = MockGreetdServer::spawn(
        sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "pw".to_string(),
            info_banner: Some("PAM notice".to_string()),
            expected_otp: Some("998877".to_string()),
        },
    )
    .expect("spawn mock greetd");

    // Verify raw step-by-step client calls (`create_session` -> `info` -> `secret` -> `visible` -> `cancel_session`).
    let mut client = GreetdClient::connect(server.socket_path()).unwrap();
    assert_eq!(
        client.create_session("alice").unwrap(),
        GreetdResponse::AuthMessage {
            auth_message_type: AuthMessageType::Info,
            auth_message: "PAM notice".to_string(),
        }
    );
    assert_eq!(
        client.post_auth_message_response(None).unwrap(),
        GreetdResponse::AuthMessage {
            auth_message_type: AuthMessageType::Secret,
            auth_message: "Password:".to_string(),
        }
    );
    let mut pw = b"pw".to_vec();
    assert_eq!(
        client.post_secret_response(&mut pw).unwrap(),
        GreetdResponse::AuthMessage {
            auth_message_type: AuthMessageType::Visible,
            auth_message: "Verification code:".to_string(),
        }
    );
    assert!(pw.iter().all(|&b| b == 0));

    // Abort mid-challenge cleanly via `cancel_active_session`.
    cancel_active_session(client);
    assert_eq!(server.transcript().cancelled_count, 1);

    // Follow up with full multi-step driver completing the OTP flow.
    let mut pw2 = b"pw".to_vec();
    let step1 = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut pw2,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .unwrap();
    let active = match step1 {
        AuthFlowOutcome::NeedsPrompt {
            client,
            prompt_type: AuthMessageType::Visible,
            ..
        } => client,
        _ => panic!("expected visible OTP challenge"),
    };
    let mut otp = b"998877".to_vec();
    let step2 = drive_challenge_response(
        active,
        &mut otp,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .unwrap();
    assert!(matches!(step2, AuthFlowOutcome::SessionStarted));
    assert!(
        server
            .transcript()
            .requests
            .iter()
            .any(|r| matches!(r, GreetdRequest::CancelSession))
    );
}

#[test]
fn desktop_session_parser_quotes_field_codes_and_fallback_discovery() {
    let argv = parse_desktop_exec(
        r#""/opt/NiriDesk Desktop/niri-session" --config '/etc/niri/main config.kdl' --title="NiriDesk \"4K\"" %U %f %%100"#,
    )
    .expect("valid Exec command");
    assert_eq!(
        argv,
        vec![
            "/opt/NiriDesk Desktop/niri-session",
            "--config",
            "/etc/niri/main config.kdl",
            "--title=NiriDesk \"4K\"",
            "%100",
        ]
    );

    let root = unique_tmp_path("desktop-dirs", "");
    let wl = root.join("wayland-sessions");
    let x11 = root.join("xsessions");
    fs::create_dir_all(&wl).unwrap();
    fs::create_dir_all(&x11).unwrap();

    fs::write(
        wl.join("a-sway.desktop"),
        "[Desktop Entry]\nName=Sway\nExec=sway %U\nDesktopNames=sway\n",
    )
    .unwrap();
    fs::write(
        wl.join("z-niri.desktop"),
        "[Desktop Entry]\nName=Niri\nExec=niri-session\nDesktopNames=niri\n",
    )
    .unwrap();
    fs::write(
        x11.join("i3.desktop"),
        "[Desktop Entry]\nName=i3\nExec=/usr/bin/i3\nDesktopNames=i3\n",
    )
    .unwrap();

    let sessions = discover_sessions_in_dirs(&[&wl], &[&x11], false);
    assert_eq!(sessions.len(), 3);
    assert_eq!(default_session_index(&sessions), 1);
    assert_eq!(sessions[1].name, "Niri");
    assert_eq!(sessions[2].kind, SessionKind::X11);

    let (with_custom, idx) =
        resolve_sessions_with_override(sessions, Some("env FOO=1 niri-session")).unwrap();
    assert_eq!(idx, 0);
    assert_eq!(with_custom[0].command, vec!["env", "FOO=1", "niri-session"]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn offscreen_4k_preview_png_and_safe_fallback_config_render_cleanly() {
    let missing_dir = unique_tmp_path("no-config", "");
    let fallback_cfg = load_greeter_config(&GreeterConfigOptions {
        config_dir: Some(missing_dir.clone()),
        locale_override: Some(UiLocale::ZhCn),
        ..Default::default()
    });
    assert_eq!(fallback_cfg.theme.preset_id, default_preset().id);
    assert!(
        fallback_cfg
            .theme
            .roles
            .ink
            .contrast_ratio(fallback_cfg.theme.roles.surface_card)
            >= WCAG_AAA_NORMAL
    );

    let cfg = load_greeter_config(&GreeterConfigOptions {
        config_dir: Some(missing_dir),
        preset_override: Some("miku_blueprint".to_string()),
        mode_override: Some(ColorMode::Dark),
        locale_override: Some(UiLocale::ZhCn),
        ..Default::default()
    });
    assert_eq!(cfg.theme.preset_id, "miku_blueprint");
    assert!(
        cfg.theme
            .roles
            .ink
            .contrast_ratio(cfg.theme.roles.surface_card)
            >= WCAG_AAA_NORMAL
    );

    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
    let out_png = unique_tmp_path("4k-preview", ".png");

    let params = GreeterFrameParams {
        theme: &theme,
        username: "alice",
        multiple_users: false,
        session_name: "Niri",
        session_kind: SessionKind::Wayland,
        multiple_sessions: false,
        clock: &clock,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::TypingSecret { char_count: 10 },
        pam_banner: Some(PamBanner {
            kind: AuthMessageType::Info,
            message: "NiriDesk",
        }),
        pending_power_confirm: Some(PowerAction::Reboot),
        hovered: Some(HoveredTarget::SubmitButton),
        caps_lock_active: true,
        layout_short_name: Some("EN"),
        battery: Some(niridesk_greeter::BatteryStatus::from_percent(82, true)),
        scale_factor: 1.25,
        locale: UiLocale::ZhCn,
    };

    let hit = render_greeter_preview_png(&out_png, 3840, 2160, None, &params)
        .expect("4K offscreen PNG preview must render cleanly");
    assert!(hit.user_pill.w > 100.0);
    assert!(hit.session_pill.w > 100.0);
    assert!(hit.input_capsule.w > 300.0);
    assert!(hit.submit_button.w > 20.0);
    assert!(hit.reboot_pill.w > 50.0);
    assert!(hit.poweroff_pill.w > 50.0);

    let png_bytes = fs::read(&out_png).unwrap();
    assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    assert!(png_bytes.len() > 20_000, "4K preview PNG should be substantial");
    let _ = fs::remove_file(&out_png);
}
