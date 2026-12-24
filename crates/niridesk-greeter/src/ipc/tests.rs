//! Unit tests for `niridesk-greeter` IPC framing, login/OTP flows, RAII secret zeroization,
//! and symlink-refusing `0o600` mock socket binding.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

fn unique_sock_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    env::temp_dir().join(format!(
        "niridesk-greeter-{tag}-{}-{nanos}.sock",
        std::process::id()
    ))
}

#[test]
fn wire_codec_matches_official_greetd_native_endian_u32_and_json_schema() {
    let mut wire = Vec::new();
    let req = GreetdRequest::CreateSession {
        username: "alice".to_string(),
    };
    write_wire_message(&mut wire, &req).unwrap();

    let len = u32::from_ne_bytes(wire[0..4].try_into().unwrap()) as usize;
    assert_eq!(len, wire.len() - 4);
    let json_str = std::str::from_utf8(&wire[4..]).unwrap();
    assert!(json_str.contains(r#""type":"create_session""#));
    assert!(json_str.contains(r#""username":"alice""#));

    let decoded: GreetdRequest = read_wire_message(&mut &wire[..]).unwrap();
    assert_eq!(decoded, req);

    // Verify all official `greetd` response variants deserialize cleanly.
    for (raw, expected) in [
        (r#"{"type":"success"}"#, GreetdResponse::Success),
        (
            r#"{"type":"error","error_type":"auth_error","description":"bad pass"}"#,
            GreetdResponse::Error {
                error_type: ErrorType::AuthError,
                description: "bad pass".to_string(),
            },
        ),
        (
            r#"{"type":"error","error_type":"error","description":"ipc fail"}"#,
            GreetdResponse::Error {
                error_type: ErrorType::Error,
                description: "ipc fail".to_string(),
            },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#,
            GreetdResponse::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password:".to_string(),
            },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"visible","auth_message":"OTP:"}"#,
            GreetdResponse::AuthMessage {
                auth_message_type: AuthMessageType::Visible,
                auth_message: "OTP:".to_string(),
            },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"info","auth_message":"Welcome"}"#,
            GreetdResponse::AuthMessage {
                auth_message_type: AuthMessageType::Info,
                auth_message: "Welcome".to_string(),
            },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"error","auth_message":"Expired"}"#,
            GreetdResponse::AuthMessage {
                auth_message_type: AuthMessageType::Error,
                auth_message: "Expired".to_string(),
            },
        ),
    ] {
        let parsed: GreetdResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
    }

    // Verify PostAuthMessageResponse accepts both omitted and null `response`.
    let omitted: GreetdRequest =
        serde_json::from_str(r#"{"type":"post_auth_message_response"}"#).unwrap();
    let explicit_null: GreetdRequest =
        serde_json::from_str(r#"{"type":"post_auth_message_response","response":null}"#).unwrap();
    assert_eq!(
        omitted,
        GreetdRequest::PostAuthMessageResponse { response: None }
    );
    assert_eq!(omitted, explicit_null);
}

#[test]
fn mock_greetd_server_full_login_and_wrong_password_cancel_retry_flow() {
    let sock = unique_sock_path("login-retry");
    let server = MockGreetdServer::spawn(
        sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "correct-horse-battery".to_string(),
            info_banner: None,
            expected_otp: None,
        },
    )
    .expect("spawn mock greetd");

    // 1. Wrong password -> auth_error -> automatic cancel_session -> secret zeroized!
    let mut wrong_pw = b"wrong-secret".to_vec();
    let outcome = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut wrong_pw,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .expect("IPC roundtrip must succeed");
    assert!(
        wrong_pw.iter().all(|&b| b == 0),
        "wrong password bytes must be volatile-zeroized"
    );
    match outcome {
        AuthFlowOutcome::Failed {
            error_type,
            description,
        } => {
            assert_eq!(error_type, ErrorType::AuthError);
            assert!(description.contains("Authentication failure"));
        }
        _ => panic!("expected AuthError failure on wrong password"),
    }

    let mid_transcript = server.transcript();
    assert_eq!(mid_transcript.auth_errors_returned, 1);
    assert_eq!(mid_transcript.cancelled_count, 1);
    assert!(mid_transcript.started_cmd.is_none());

    // 2. Retry with correct password -> create_session -> secret -> start_session -> Success!
    let mut right_pw = b"correct-horse-battery".to_vec();
    let ok_outcome = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut right_pw,
        vec!["niri-session".to_string()],
        vec![
            "XDG_SESSION_TYPE=wayland".to_string(),
            "XDG_CURRENT_DESKTOP=niri".to_string(),
        ],
    )
    .expect("retry IPC roundtrip must succeed");
    assert!(
        right_pw.iter().all(|&b| b == 0),
        "correct password bytes must be volatile-zeroized"
    );
    assert!(matches!(ok_outcome, AuthFlowOutcome::SessionStarted));

    let final_transcript = server.transcript();
    assert_eq!(
        final_transcript.started_cmd,
        Some(vec!["niri-session".to_string()])
    );
    assert_eq!(
        final_transcript.started_env,
        Some(vec![
            "XDG_SESSION_TYPE=wayland".to_string(),
            "XDG_CURRENT_DESKTOP=niri".to_string(),
        ])
    );
}

#[test]
fn mock_greetd_server_handles_info_banner_and_visible_otp_challenge_flow() {
    let sock = unique_sock_path("otp-flow");
    let server = MockGreetdServer::spawn(
        sock,
        MockGreetdConfig {
            expected_username: "alice".to_string(),
            expected_password: "nd-pass".to_string(),
            info_banner: Some("Welcome to NiriDesk".to_string()),
            expected_otp: Some("424242".to_string()),
        },
    )
    .expect("spawn mock greetd");

    let mut pw = b"nd-pass".to_vec();
    let step1 = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut pw,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .unwrap();
    assert!(pw.iter().all(|&b| b == 0));

    let (client, prompt_type, prompt, banner) = match step1 {
        AuthFlowOutcome::NeedsPrompt {
            client,
            prompt_type,
            prompt,
            banner,
        } => (client, prompt_type, prompt, banner),
        _ => panic!("expected visible OTP challenge"),
    };
    assert_eq!(prompt_type, AuthMessageType::Visible);
    assert_eq!(prompt, "Verification code:");
    assert_eq!(banner.as_deref(), Some("Welcome to NiriDesk"));

    let mut otp = b"424242".to_vec();
    let step2 = drive_challenge_response(
        client,
        &mut otp,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .unwrap();
    assert!(otp.iter().all(|&b| b == 0));
    assert!(matches!(step2, AuthFlowOutcome::SessionStarted));
}

#[test]
fn drive_initial_login_zeroizes_secret_on_connect_error_and_pam_round_limit() {
    // 1. Missing socket connect error -> secret zeroized via Drop guard.
    let missing_sock = unique_sock_path("missing");
    let mut pw_missing = b"super-secret-pw".to_vec();
    assert!(matches!(
        drive_initial_login(
            &missing_sock,
            "alice",
            &mut pw_missing,
            vec!["niri-session".into()],
            vec![],
        ),
        Err(GreetdIpcError::Connect { .. })
    ));
    assert!(pw_missing.iter().all(|&b| b == 0));

    // 2. Hostile server emitting >MAX_PAM_ROUNDS consecutive Info banners -> TooManyPamRounds + zeroized!
    let loop_sock = unique_sock_path("pam-loop");
    let _ = fs::remove_file(&loop_sock);
    let listener = UnixListener::bind(&loop_sock).unwrap();
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            while let Ok(req) = read_wire_message::<_, GreetdRequest>(&mut stream) {
                if matches!(req, GreetdRequest::CancelSession) {
                    let _ = write_wire_message(&mut stream, &GreetdResponse::Success);
                    break;
                }
                let info = GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Info,
                    auth_message: "spam banner".into(),
                };
                if write_wire_message(&mut stream, &info).is_err() {
                    break;
                }
            }
        }
    });

    let mut pw_loop = b"loop-secret-pw".to_vec();
    assert!(matches!(
        drive_initial_login(
            &loop_sock,
            "alice",
            &mut pw_loop,
            vec!["niri-session".into()],
            vec![],
        ),
        Err(GreetdIpcError::TooManyPamRounds)
    ));
    assert!(pw_loop.iter().all(|&b| b == 0));
    let _ = server.join();
    let _ = fs::remove_file(&loop_sock);
}

#[test]
fn mock_greetd_server_refuses_symlink_socket_path_and_sets_0600_mode() {
    let target = unique_sock_path("target-file");
    let link = unique_sock_path("symlink");
    let _ = fs::remove_file(&target);
    let _ = fs::remove_file(&link);
    fs::write(&target, b"preserve-me").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let err = MockGreetdServer::spawn(
        link.clone(),
        MockGreetdConfig {
            expected_username: "alice".into(),
            expected_password: "pw".into(),
            info_banner: None,
            expected_otp: None,
        },
    );
    assert!(err.is_err(), "symlink socket path must be rejected");
    assert_eq!(fs::read(&target).unwrap(), b"preserve-me");
    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&target);

    let normal_sock = unique_sock_path("mode-0600");
    let server = MockGreetdServer::spawn(
        normal_sock,
        MockGreetdConfig {
            expected_username: "alice".into(),
            expected_password: "pw".into(),
            info_banner: None,
            expected_otp: None,
        },
    )
    .expect("normal mock greetd socket");
    let mode = fs::symlink_metadata(server.socket_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}
