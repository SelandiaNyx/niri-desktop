//! Unit tests for `niridesk-greeter` IPC framing, malformed-frame rejection, login/OTP flows,
//! RAII secret zeroization, and symlink-refusing `0o600` mock socket binding.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{env, fs, io::{self, Write}, thread};

use super::*;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

/// RAII temporary directory using `PID + AtomicU64` so test sockets never leak or collide.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("niridesk-greeter-ipc-{tag}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create RAII temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FailingWriter;
impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "mock broken pipe"))
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

fn mock_cfg(pw: &str, banner: Option<&str>, otp: Option<&str>) -> MockGreetdConfig {
    MockGreetdConfig {
        expected_username: "alice".to_string(),
        expected_password: pw.to_string(),
        info_banner: banner.map(str::to_string),
        expected_otp: otp.map(str::to_string),
    }
}

#[test]
fn wire_codec_matches_official_greetd_native_endian_u32_and_json_schema() {
    let all_requests = [
        GreetdRequest::CreateSession { username: "alice".to_string() },
        GreetdRequest::PostAuthMessageResponse { response: Some("pw".to_string()) },
        GreetdRequest::PostAuthMessageResponse { response: None },
        GreetdRequest::StartSession {
            cmd: vec!["niri-session".to_string()],
            env: vec!["XDG_SESSION_TYPE=wayland".to_string()],
        },
        GreetdRequest::CancelSession,
    ];
    for req in &all_requests {
        let mut wire = Vec::new();
        write_wire_message(&mut wire, req).unwrap();
        let len = u32::from_ne_bytes(wire[0..4].try_into().unwrap()) as usize;
        assert_eq!(len, wire.len() - 4);
        assert_eq!(&read_wire_message::<_, GreetdRequest>(&mut &wire[..]).unwrap(), req);
    }

    // `PostAuthMessageResponse { response: None }` omits the `response` field on the wire.
    let mut none_wire = Vec::new();
    write_wire_message(&mut none_wire, &GreetdRequest::PostAuthMessageResponse { response: None }).unwrap();
    assert!(!std::str::from_utf8(&none_wire[4..]).unwrap().contains("\"response\""));

    for (raw, expected) in [
        (r#"{"type":"success"}"#, GreetdResponse::Success),
        (
            r#"{"type":"error","error_type":"auth_error","description":"bad pass"}"#,
            GreetdResponse::Error { error_type: ErrorType::AuthError, description: "bad pass".to_string() },
        ),
        (
            r#"{"type":"error","error_type":"error","description":"ipc fail"}"#,
            GreetdResponse::Error { error_type: ErrorType::Error, description: "ipc fail".to_string() },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#,
            GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Secret, auth_message: "Password:".to_string() },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"visible","auth_message":"OTP:"}"#,
            GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Visible, auth_message: "OTP:".to_string() },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"info","auth_message":"Welcome"}"#,
            GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Info, auth_message: "Welcome".to_string() },
        ),
        (
            r#"{"type":"auth_message","auth_message_type":"error","auth_message":"Expired"}"#,
            GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Error, auth_message: "Expired".to_string() },
        ),
    ] {
        assert_eq!(serde_json::from_str::<GreetdResponse>(raw).unwrap(), expected);
    }

    let omitted: GreetdRequest = serde_json::from_str(r#"{"type":"post_auth_message_response"}"#).unwrap();
    let explicit_null: GreetdRequest = serde_json::from_str(r#"{"type":"post_auth_message_response","response":null}"#).unwrap();
    assert_eq!(omitted, GreetdRequest::PostAuthMessageResponse { response: None });
    assert_eq!(omitted, explicit_null);

    let no_env: GreetdRequest = serde_json::from_str(r#"{"type":"start_session","cmd":["niri"]}"#).unwrap();
    assert_eq!(no_env, GreetdRequest::StartSession { cmd: vec!["niri".to_string()], env: Vec::new() });
}

#[test]
fn wire_codec_rejects_malformed_lengths_truncated_frames_and_bad_json() {
    for bad_len in [0_u32, (MAX_FRAME_BYTES as u32) + 1, u32::MAX] {
        let frame = bad_len.to_ne_bytes();
        let err = read_wire_message::<_, GreetdResponse>(&mut &frame[..]).unwrap_err();
        assert!(matches!(err, GreetdIpcError::InvalidFrameLength(n) if n == bad_len as usize));
    }

    assert!(matches!(read_wire_message::<_, GreetdResponse>(&mut &[1_u8, 2][..]), Err(GreetdIpcError::Io(_))));
    let mut short_body = (10_u32).to_ne_bytes().to_vec();
    short_body.extend_from_slice(b"{\"a\":");
    assert!(matches!(read_wire_message::<_, GreetdResponse>(&mut &short_body[..]), Err(GreetdIpcError::Io(_))));

    for bad_payload in [b"{not valid json".as_slice(), &[0xFF, 0xFE, 0xFD], br#"{"type":"unknown_variant"}"#.as_slice()] {
        let mut frame = (bad_payload.len() as u32).to_ne_bytes().to_vec();
        frame.extend_from_slice(bad_payload);
        assert!(matches!(read_wire_message::<_, GreetdResponse>(&mut &frame[..]), Err(GreetdIpcError::Json(_))));
    }

    let huge = GreetdRequest::CreateSession { username: "x".repeat(MAX_FRAME_BYTES) };
    let mut out = Vec::new();
    let err = write_wire_message(&mut out, &huge).unwrap_err();
    assert!(matches!(err, GreetdIpcError::InvalidFrameLength(n) if n > MAX_FRAME_BYTES));
    assert!(out.is_empty(), "oversized frame must write zero bytes");

    assert!(matches!(
        write_wire_message(&mut FailingWriter, &GreetdRequest::CancelSession),
        Err(GreetdIpcError::Io(_))
    ));
}

#[test]
fn wire_codec_preserves_unicode_17_bidi_65_controls_and_18_ws_losslessly() {
    let mut payload = String::new();
    payload.extend(ALL_17_BIDI);
    payload.extend('\u{0000}'..='\u{001F}');
    payload.extend('\u{007F}'..='\u{009F}');
    payload.extend(ALL_18_NON_CONTROL_UNICODE_WS);
    payload.push_str("你好🚀");

    let req = GreetdRequest::CreateSession { username: payload };
    let mut wire = Vec::new();
    write_wire_message(&mut wire, &req).unwrap();
    assert_eq!(read_wire_message::<_, GreetdRequest>(&mut &wire[..]).unwrap(), req);
}

#[test]
fn post_secret_response_zeroizes_on_invalid_utf8_empty_success_and_io_error() {
    let (client_end, _server_end) = UnixStream::pair().unwrap();
    let mut client = GreetdClient::from_stream(client_end);
    let mut bad_utf8 = vec![0xFF, 0xFE, b's', b'e', b'c'];
    assert!(matches!(client.post_secret_response(&mut bad_utf8), Err(GreetdIpcError::InvalidUtf8Secret)));
    assert!(bad_utf8.iter().all(|&b| b == 0));

    let (client_end, mut server_end) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || {
        let req: GreetdRequest = read_wire_message(&mut server_end).unwrap();
        assert_eq!(req, GreetdRequest::PostAuthMessageResponse { response: Some(String::new()) });
        write_wire_message(&mut server_end, &GreetdResponse::Success).unwrap();
    });
    let mut empty = Vec::new();
    assert_eq!(GreetdClient::from_stream(client_end).post_secret_response(&mut empty).unwrap(), GreetdResponse::Success);
    server.join().unwrap();

    let (client_end, server_end) = UnixStream::pair().unwrap();
    drop(server_end);
    let mut secret = b"top-secret-password".to_vec();
    assert!(matches!(GreetdClient::from_stream(client_end).post_secret_response(&mut secret), Err(GreetdIpcError::Io(_))));
    assert!(secret.iter().all(|&b| b == 0));
}

#[test]
fn mock_greetd_server_full_login_and_wrong_password_cancel_retry_flow() {
    let tmp = TempDir::new("login-retry");
    let server = MockGreetdServer::spawn(tmp.join("greetd.sock"), mock_cfg("correct-horse-battery", None, None))
        .expect("spawn mock greetd");

    // 1. Wrong password -> auth_error -> cancel_session -> zeroized.
    let mut wrong_pw = b"wrong-secret".to_vec();
    let outcome = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut wrong_pw,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string()],
    )
    .expect("IPC roundtrip must succeed");
    assert!(wrong_pw.iter().all(|&b| b == 0));
    assert!(matches!(
        outcome,
        AuthFlowOutcome::Failed { error_type: ErrorType::AuthError, ref description }
            if description.contains("Authentication failure")
    ));

    // 2. Wrong username with correct password -> auth_error + cancel_session.
    let mut bad_user_pw = b"correct-horse-battery".to_vec();
    let bad_user = drive_initial_login(server.socket_path(), "mallory", &mut bad_user_pw, vec!["niri-session".into()], vec![])
        .expect("IPC roundtrip must succeed");
    assert!(bad_user_pw.iter().all(|&b| b == 0));
    assert!(matches!(bad_user, AuthFlowOutcome::Failed { error_type: ErrorType::AuthError, .. }));

    let mid = server.transcript();
    assert_eq!((mid.auth_errors_returned, mid.cancelled_count), (2, 2));
    assert!(mid.started_cmd.is_none());

    // 3. Retry with valid credentials -> SessionStarted.
    let mut right_pw = b"correct-horse-battery".to_vec();
    let ok = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut right_pw,
        vec!["niri-session".to_string()],
        vec!["XDG_SESSION_TYPE=wayland".to_string(), "XDG_CURRENT_DESKTOP=niri".to_string()],
    )
    .expect("retry IPC roundtrip must succeed");
    assert!(right_pw.iter().all(|&b| b == 0));
    assert!(matches!(ok, AuthFlowOutcome::SessionStarted));

    let fin = server.transcript();
    assert_eq!(fin.started_cmd, Some(vec!["niri-session".to_string()]));
    assert_eq!(
        fin.started_env,
        Some(vec!["XDG_SESSION_TYPE=wayland".to_string(), "XDG_CURRENT_DESKTOP=niri".to_string()])
    );
}

#[test]
fn mock_greetd_server_handles_info_banner_and_visible_otp_challenge_flow() {
    let tmp = TempDir::new("otp-flow");
    let server = MockGreetdServer::spawn(
        tmp.join("greetd.sock"),
        mock_cfg("nd-pass", Some("Welcome to NiriDesk"), Some("424242")),
    )
    .expect("spawn mock greetd");

    let mut pw = b"nd-pass".to_vec();
    let step1 = drive_initial_login(
        server.socket_path(), "alice", &mut pw, vec!["niri-session".into()], vec!["XDG_SESSION_TYPE=wayland".into()],
    ).unwrap();
    assert!(pw.iter().all(|&b| b == 0));
    let (client, prompt_type, prompt, banner) = match step1 {
        AuthFlowOutcome::NeedsPrompt { client, prompt_type, prompt, banner } => (client, prompt_type, prompt, banner),
        _ => panic!("expected visible OTP challenge"),
    };
    assert_eq!(prompt_type, AuthMessageType::Visible);
    assert_eq!(prompt, "Verification code:");
    assert_eq!(banner.as_deref(), Some("Welcome to NiriDesk"));

    let mut wrong_otp = b"000000".to_vec();
    let bad = drive_challenge_response(client, &mut wrong_otp, vec!["niri-session".into()], vec![]).unwrap();
    assert!(wrong_otp.iter().all(|&b| b == 0));
    assert!(matches!(bad, AuthFlowOutcome::Failed { error_type: ErrorType::AuthError, .. }));

    let mut pw2 = b"nd-pass".to_vec();
    let step1_ok = drive_initial_login(
        server.socket_path(), "alice", &mut pw2, vec!["niri-session".into()], vec!["XDG_SESSION_TYPE=wayland".into()],
    ).unwrap();
    let client2 = match step1_ok {
        AuthFlowOutcome::NeedsPrompt { client, .. } => client,
        _ => panic!("expected visible OTP challenge"),
    };
    let mut otp = b"424242".to_vec();
    let step2 = drive_challenge_response(client2, &mut otp, vec!["niri-session".into()], vec!["XDG_SESSION_TYPE=wayland".into()]).unwrap();
    assert!(otp.iter().all(|&b| b == 0));
    assert!(matches!(step2, AuthFlowOutcome::SessionStarted));
}

#[test]
fn drive_pam_loop_handles_exact_round_limit_blank_banners_and_start_session_errors() {
    let tmp = TempDir::new("pam-edge");

    // 1. `MAX_PAM_ROUNDS - 1` banners followed by `Success` succeeds cleanly.
    let ok_sock = tmp.join("ok-limit.sock");
    let listener = UnixListener::bind(&ok_sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
        for i in 0..(MAX_PAM_ROUNDS - 1) {
            let info = GreetdResponse::AuthMessage {
                auth_message_type: if i % 2 == 0 { AuthMessageType::Info } else { AuthMessageType::Error },
                auth_message: if i == 0 { "First notice" } else { "   \t\n" }.to_string(),
            };
            write_wire_message(&mut stream, &info).unwrap();
            let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
        }
        write_wire_message(&mut stream, &GreetdResponse::Success).unwrap();
        assert!(matches!(read_wire_message::<_, GreetdRequest>(&mut stream).unwrap(), GreetdRequest::StartSession { .. }));
        write_wire_message(&mut stream, &GreetdResponse::Success).unwrap();
    });
    let mut pw = b"ok-secret".to_vec();
    let outcome = drive_initial_login(&ok_sock, "alice", &mut pw, vec!["niri".into()], vec![]).unwrap();
    assert!(pw.iter().all(|&b| b == 0));
    assert!(matches!(outcome, AuthFlowOutcome::SessionStarted));
    server.join().unwrap();

    // 2. Unexpected `AuthMessage` during `StartSession` -> Failed(Error) + cancel.
    let start_sock = tmp.join("start-unexpected.sock");
    let listener = UnixListener::bind(&start_sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
        write_wire_message(&mut stream, &GreetdResponse::Success).unwrap();
        let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
        write_wire_message(
            &mut stream,
            &GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Visible, auth_message: "surprise".into() },
        ).unwrap();
        assert!(matches!(read_wire_message::<_, GreetdRequest>(&mut stream).unwrap(), GreetdRequest::CancelSession));
        write_wire_message(&mut stream, &GreetdResponse::Success).unwrap();
    });
    let mut pw2 = b"secret".to_vec();
    let failed = drive_initial_login(&start_sock, "alice", &mut pw2, vec!["niri".into()], vec![]).unwrap();
    assert!(pw2.iter().all(|&b| b == 0));
    assert!(matches!(
        failed,
        AuthFlowOutcome::Failed { error_type: ErrorType::Error, ref description }
            if description.contains("unexpected auth_message during start_session")
    ));
    server.join().unwrap();

    // 3. `cancel_active_session` sends CancelSession cleanly.
    let (client_end, mut server_end) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || {
        assert!(matches!(read_wire_message::<_, GreetdRequest>(&mut server_end).unwrap(), GreetdRequest::CancelSession));
        write_wire_message(&mut server_end, &GreetdResponse::Success).unwrap();
    });
    cancel_active_session(GreetdClient::from_stream(client_end));
    server.join().unwrap();
}

#[test]
fn drive_pam_loop_prompts_for_second_secret_and_preserves_banner() {
    let tmp = TempDir::new("second-secret");
    let sock = tmp.join("second-secret.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        for (kind, msg) in [
            (AuthMessageType::Info, "Keep this banner"),
            // Whitespace-only follow-up banner must NOT overwrite `Keep this banner`.
            (AuthMessageType::Error, "   "),
            (AuthMessageType::Secret, "Password:"),
            (AuthMessageType::Secret, "Hardware PIN:"),
        ] {
            let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
            write_wire_message(
                &mut stream,
                &GreetdResponse::AuthMessage { auth_message_type: kind, auth_message: msg.into() },
            ).unwrap();
        }
        let _ = read_wire_message::<_, GreetdRequest>(&mut stream).unwrap();
    });

    let mut pw = b"first-secret".to_vec();
    let outcome = drive_initial_login(&sock, "alice", &mut pw, vec!["niri".into()], vec![]).unwrap();
    assert!(pw.iter().all(|&b| b == 0));
    match outcome {
        AuthFlowOutcome::NeedsPrompt { client, prompt_type, prompt, banner } => {
            assert_eq!(prompt_type, AuthMessageType::Secret);
            assert_eq!(prompt, "Hardware PIN:");
            assert_eq!(banner.as_deref(), Some("Keep this banner"));
            cancel_active_session(client);
        }
        _ => panic!("expected second Secret prompt"),
    }
    server.join().unwrap();
}

#[test]
fn drive_initial_login_zeroizes_secret_on_connect_error_and_pam_round_limit() {
    let tmp = TempDir::new("connect-loop");

    let mut pw_missing = b"super-secret-pw".to_vec();
    assert!(matches!(
        drive_initial_login(&tmp.join("missing.sock"), "alice", &mut pw_missing, vec!["niri-session".into()], vec![]),
        Err(GreetdIpcError::Connect { .. })
    ));
    assert!(pw_missing.iter().all(|&b| b == 0));

    let loop_sock = tmp.join("pam-loop.sock");
    let listener = UnixListener::bind(&loop_sock).unwrap();
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            while let Ok(req) = read_wire_message::<_, GreetdRequest>(&mut stream) {
                if matches!(req, GreetdRequest::CancelSession) {
                    let _ = write_wire_message(&mut stream, &GreetdResponse::Success);
                    break;
                }
                let info = GreetdResponse::AuthMessage { auth_message_type: AuthMessageType::Info, auth_message: "spam".into() };
                if write_wire_message(&mut stream, &info).is_err() {
                    break;
                }
            }
        }
    });
    let mut pw_loop = b"loop-secret-pw".to_vec();
    assert!(matches!(
        drive_initial_login(&loop_sock, "alice", &mut pw_loop, vec!["niri-session".into()], vec![]),
        Err(GreetdIpcError::TooManyPamRounds)
    ));
    assert!(pw_loop.iter().all(|&b| b == 0));
    let _ = server.join();
}

#[test]
fn mock_greetd_server_refuses_symlink_and_regular_file_and_sets_0600_mode() {
    let tmp = TempDir::new("socket-perms");
    let target = tmp.join("target-file");
    let link = tmp.join("symlink.sock");
    fs::write(&target, b"preserve-me").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let cfg = mock_cfg("pw", None, None);
    assert!(MockGreetdServer::spawn(link, cfg.clone()).is_err(), "symlink socket path must be rejected");
    assert_eq!(fs::read(&target).unwrap(), b"preserve-me");
    assert!(MockGreetdServer::spawn(target.clone(), cfg.clone()).is_err(), "regular file must be rejected");
    assert_eq!(fs::read(&target).unwrap(), b"preserve-me");

    let server = MockGreetdServer::spawn(tmp.join("mode-0600.sock"), cfg).expect("normal mock greetd socket");
    let mode = fs::symlink_metadata(server.socket_path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn wire_codec_exact_max_frame_bytes_boundary() {
    // JSON envelope `{"type":"create_session","username":"..."}` has fixed overhead.
    let empty_req = GreetdRequest::CreateSession { username: String::new() };
    let mut empty_wire = Vec::new();
    write_wire_message(&mut empty_wire, &empty_req).unwrap();
    let overhead = empty_wire.len() - 4;
    let max_username_len = MAX_FRAME_BYTES - overhead;

    let exact_req = GreetdRequest::CreateSession { username: "a".repeat(max_username_len) };
    let mut exact_wire = Vec::new();
    write_wire_message(&mut exact_wire, &exact_req).unwrap();
    assert_eq!(exact_wire.len() - 4, MAX_FRAME_BYTES);
    assert_eq!(read_wire_message::<_, GreetdRequest>(&mut &exact_wire[..]).unwrap(), exact_req);

    let over_by_one = GreetdRequest::CreateSession { username: "a".repeat(max_username_len + 1) };
    let mut out = Vec::new();
    let err = write_wire_message(&mut out, &over_by_one).unwrap_err();
    assert!(matches!(err, GreetdIpcError::InvalidFrameLength(n) if n == MAX_FRAME_BYTES + 1));
    assert!(out.is_empty());
}

#[test]
fn cancel_active_session_and_drive_challenge_handle_dropped_peer_gracefully() {
    let (client_end, server_end) = UnixStream::pair().unwrap();
    drop(server_end);
    // Must not panic when peer closed before CancelSession.
    cancel_active_session(GreetdClient::from_stream(client_end));

    let (client_end2, server_end2) = UnixStream::pair().unwrap();
    drop(server_end2);
    let mut otp = b"987654".to_vec();
    let err = drive_challenge_response(
        GreetdClient::from_stream(client_end2),
        &mut otp,
        vec!["niri-session".into()],
        vec![],
    );
    assert!(matches!(err, Err(GreetdIpcError::Io(_))));
    assert!(otp.iter().all(|&b| b == 0), "OTP secret must be zeroized on dropped peer");
}

#[test]
fn greetd_ipc_error_display_is_non_empty_for_all_variants() {
    let cases = [
        GreetdIpcError::InvalidFrameLength(0),
        GreetdIpcError::InvalidUtf8Secret,
        GreetdIpcError::TooManyPamRounds,
        GreetdIpcError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe broke")),
        GreetdIpcError::Connect {
            path: PathBuf::from("/run/nonexistent.sock"),
            source: io::Error::new(io::ErrorKind::NotFound, "missing"),
        },
    ];
    for err in cases {
        let msg = err.to_string();
        assert!(!msg.trim().is_empty(), "empty Display for {err:?}");
    }
}

#[test]
fn mock_greetd_server_handles_unicode_banner_and_empty_start_env() {
    let tmp = TempDir::new("unicode-banner");
    let banner_text = format!("欢迎 {} 🔑", ALL_17_BIDI[0]);
    let server = MockGreetdServer::spawn(
        tmp.join("greetd.sock"),
        mock_cfg("pässwörd-🚀", Some(&banner_text), None),
    )
    .expect("spawn mock greetd");

    let mut pw = "pässwörd-🚀".as_bytes().to_vec();
    let outcome = drive_initial_login(
        server.socket_path(),
        "alice",
        &mut pw,
        vec!["niri-session".to_string()],
        Vec::new(),
    )
    .expect("login roundtrip");
    assert!(pw.iter().all(|&b| b == 0));
    assert!(matches!(outcome, AuthFlowOutcome::SessionStarted));

    let transcript = server.transcript();
    assert_eq!(transcript.started_cmd, Some(vec!["niri-session".to_string()]));
    assert_eq!(transcript.started_env, Some(Vec::new()));
}
