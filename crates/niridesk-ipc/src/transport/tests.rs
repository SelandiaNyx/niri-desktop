//! Focused unit tests for `transport` edge cases not covered by `tests/transport_and_events.rs`.
//!
//! Verifies shutdown signal helper semantics, symlink/non-socket/directory/active-socket bind
//! refusal, stale socket replacement, `0o700` parent creation and `0o600` staged binding,
//! `(dev, ino)`-guarded `IpcServerHandle` cleanup on drop and shutdown, client `request_id`
//! monotonicity & mismatch detection, `WireCodec::Json` RPC/event streaming (including lag and
//! EOF), timeout and corrupt-frame handling, and Bidi(17)/controls(65)/Unicode-ws(18) payload
//! fidelity. Does NOT duplicate the 64-client stress or slow-DoS tests in `crate::tests`.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::{broadcast, watch};

use super::server::wait_for_shutdown;
use super::{
    IpcClient, bind_unix_listener, spawn_ipc_server_loop_with_limits,
    spawn_ipc_server_with_shutdown,
};
use crate::framing::{IpcError, WireCodec, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RpcRequestEnvelope, RpcResponseEnvelope,
};

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-ipc-trans-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 17 Unicode Bidi/invisible formatting characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// 18 Unicode whitespace characters.
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2009}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{3000}',
];

fn all_control_chars() -> String {
    let mut s = String::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        s.push(b as char);
    }
    s.push(0x7Fu8 as char);
    for b in 0x80u8..=0x9Fu8 {
        s.push(char::from_u32(u32::from(b)).unwrap());
    }
    assert_eq!(s.chars().count(), 65);
    s
}

#[tokio::test]
async fn wait_for_shutdown_handles_immediate_transition_and_dropped_sender() {
    let (_tx_now, mut rx_now) = watch::channel(true);
    tokio::time::timeout(Duration::from_millis(50), wait_for_shutdown(&mut rx_now))
        .await
        .expect("already-true shutdown signal must resolve immediately");

    let (tx_later, mut rx_later) = watch::channel(false);
    let notifier = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _ = tx_later.send(true);
    });
    tokio::time::timeout(Duration::from_millis(200), wait_for_shutdown(&mut rx_later))
        .await
        .expect("shutdown signal transition to true must wake waiter");
    notifier.await.unwrap();

    let (tx_drop, mut rx_drop) = watch::channel(false);
    drop(tx_drop);
    let dropped_res =
        tokio::time::timeout(Duration::from_millis(30), wait_for_shutdown(&mut rx_drop)).await;
    assert!(
        dropped_res.is_err(),
        "dropped shutdown sender must remain pending rather than returning early"
    );
}

#[tokio::test]
async fn bind_unix_listener_refuses_non_socket_regular_file() {
    let dir = TempTestDir::new("regular-file");
    let path = dir.path().join("not-a-socket.sock");
    fs::write(&path, b"preserve-me").unwrap();

    let err = bind_unix_listener(&path)
        .await
        .expect_err("bind must refuse overwriting a regular file");
    assert!(matches!(err, IpcError::Io(ref e) if e.kind() == ErrorKind::AlreadyExists));
    assert_eq!(fs::read(&path).unwrap(), b"preserve-me");
}

#[tokio::test]
async fn bind_unix_listener_refuses_symlink_and_stages_shared_dir_with_0600() {
    let dir = TempTestDir::new("symlink-and-shared");
    let target = dir.path().join("target-file");
    fs::write(&target, b"keep").unwrap();
    let link_path = dir.path().join("link.sock");
    symlink(&target, &link_path).unwrap();

    let err = bind_unix_listener(&link_path)
        .await
        .expect_err("bind must refuse following a symlink");
    assert!(matches!(err, IpcError::Io(ref e) if e.kind() == ErrorKind::AlreadyExists));
    assert_eq!(fs::read(&target).unwrap(), b"keep");

    let shared_dir = dir.path().join("shared");
    fs::create_dir_all(&shared_dir).unwrap();
    fs::set_permissions(&shared_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let staged_sock = shared_dir.join("shell.sock");
    let listener = bind_unix_listener(&staged_sock)
        .await
        .expect("staged bind in non-private dir must succeed");
    let mode = fs::metadata(&staged_sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "staged socket must be owner-only 0600");
    let entries: Vec<_> = fs::read_dir(&shared_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["shell.sock".to_string()],
        "staging directory must be cleaned up after rename"
    );
    drop(listener);
}

#[tokio::test]
async fn bind_unix_listener_refuses_directory_and_active_socket_and_replaces_stale_socket() {
    let dir = TempTestDir::new("dir-active-stale");

    // Existing directory must be rejected without deletion.
    let sub_dir = dir.path().join("is-a-dir.sock");
    fs::create_dir_all(&sub_dir).unwrap();
    let err = bind_unix_listener(&sub_dir)
        .await
        .expect_err("bind must refuse overwriting a directory");
    assert!(matches!(err, IpcError::Io(ref e) if e.kind() == ErrorKind::AlreadyExists));
    assert!(sub_dir.is_dir());

    // Actively listening socket must fail with AddrInUse.
    let active_path = dir.path().join("active.sock");
    let active_listener = bind_unix_listener(&active_path).await.unwrap();
    let err = bind_unix_listener(&active_path)
        .await
        .expect_err("bind must refuse replacing an active socket");
    assert!(matches!(err, IpcError::Io(ref e) if e.kind() == ErrorKind::AddrInUse));
    drop(active_listener);

    // Dead socket file left behind by dropped listener must be replaced cleanly.
    let rebound = bind_unix_listener(&active_path)
        .await
        .expect("bind must replace a stale socket returning ConnectionRefused");
    let mode = fs::metadata(&active_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    drop(rebound);
}

#[tokio::test]
async fn bind_unix_listener_creates_private_parent_and_rejects_oversized_sun_path() {
    let dir = TempTestDir::new("parent-and-long");
    let nested_parent = dir.path().join("a").join("b");
    let sock_path = nested_parent.join("shell.sock");
    let listener = bind_unix_listener(&sock_path)
        .await
        .expect("bind must create missing parent dirs");
    let parent_mode = fs::metadata(&nested_parent).unwrap().permissions().mode() & 0o777;
    let sock_mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(parent_mode, 0o700);
    assert_eq!(sock_mode, 0o600);
    drop(listener);

    // In a private dir (0o700), `UnixListener::bind` uses the path directly so >sun_path fails cleanly.
    let long_parent = dir.path().join("priv-long");
    fs::create_dir_all(&long_parent).unwrap();
    fs::set_permissions(&long_parent, fs::Permissions::from_mode(0o700)).unwrap();
    let long_path = long_parent.join(format!("{}.sock", "x".repeat(140)));
    let err = bind_unix_listener(&long_path)
        .await
        .expect_err("oversized direct Unix socket path must fail cleanly");
    assert!(matches!(err, IpcError::Io(_)));
    assert_eq!(fs::read_dir(&long_parent).unwrap().count(), 0);
}

#[tokio::test]
async fn ipc_client_detects_request_id_mismatch() {
    let dir = TempTestDir::new("id-mismatch");
    let sock_path = dir.path().join("server.sock");
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (req, codec) = read_frame::<_, RpcRequestEnvelope>(&mut stream)
            .await
            .unwrap()
            .expect("request envelope present");
        let reply = RpcResponseEnvelope {
            request_id: req.request_id + 1,
            response: DaemonResponse::Ack {
                message: "wrong-id".to_string(),
            },
        };
        write_frame(&mut stream, codec, &reply).await.unwrap();
    });

    let mut client = IpcClient::connect(&sock_path).await.unwrap();
    let err = client
        .call(DaemonRequest::Ping)
        .await
        .expect_err("mismatched request_id must fail");
    assert!(matches!(
        err,
        IpcError::RequestIdMismatch {
            expected: 1,
            actual: 2
        }
    ));

    server.await.unwrap();
}

#[tokio::test]
async fn ipc_client_json_codec_monotonic_ids_and_unexpected_eof() {
    let dir = TempTestDir::new("json-ids-eof");
    let sock_path = dir.path().join("server.sock");
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut seen = Vec::new();
        for _ in 0..3 {
            let (req, codec) = read_frame::<_, RpcRequestEnvelope>(&mut stream)
                .await
                .unwrap()
                .expect("request envelope present");
            assert_eq!(codec, WireCodec::Json);
            seen.push(req.request_id);
            let reply = RpcResponseEnvelope {
                request_id: req.request_id,
                response: DaemonResponse::Ack {
                    message: format!("id={}", req.request_id),
                },
            };
            write_frame(&mut stream, WireCodec::Json, &reply)
                .await
                .unwrap();
        }
        assert_eq!(seen, vec![1, 2, 3]);
        // Read the 4th request and close cleanly without replying -> UnexpectedEof on client.
        let _ = read_frame::<_, RpcRequestEnvelope>(&mut stream).await;
    });

    let mut client = IpcClient::connect_with_codec(&sock_path, WireCodec::Json)
        .await
        .unwrap();
    for expected in 1..=3 {
        let resp = client.call(DaemonRequest::Ping).await.unwrap();
        assert_eq!(
            resp,
            DaemonResponse::Ack {
                message: format!("id={expected}"),
            }
        );
    }
    let eof_err = client
        .call(DaemonRequest::Ping)
        .await
        .expect_err("clean server close before response must yield UnexpectedEof");
    assert!(matches!(eof_err, IpcError::UnexpectedEof));

    server.await.unwrap();
}

#[tokio::test]
async fn ipc_client_timeouts_and_missing_socket() {
    let dir = TempTestDir::new("timeouts");
    let missing = dir.path().join("does-not-exist.sock");
    let err = match IpcClient::connect_with_codec_timeout(
        &missing,
        WireCodec::Bincode,
        Duration::from_millis(100),
    )
    .await
    {
        Ok(_) => panic!("missing socket connect must fail"),
        Err(err) => err,
    };
    assert!(matches!(err, IpcError::Io(ref e) if e.kind() == ErrorKind::NotFound));

    let sock_path = dir.path().join("stalled.sock");
    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let server = tokio::spawn(async move {
        let (_s1, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    });

    let mut client = IpcClient::connect(&sock_path).await.unwrap();
    let call_err = client
        .call_with_timeout(DaemonRequest::Ping, Duration::from_millis(40))
        .await
        .expect_err("stalled server must trigger call_with_timeout");
    assert!(matches!(call_err, IpcError::Io(ref e) if e.kind() == ErrorKind::TimedOut));

    let oneshot_err = IpcClient::send_oneshot_with_timeout(
        &sock_path,
        DaemonRequest::Ping,
        Duration::from_millis(40),
    )
    .await
    .expect_err("stalled server must trigger send_oneshot_with_timeout");
    assert!(matches!(oneshot_err, IpcError::Io(ref e) if e.kind() == ErrorKind::TimedOut));

    server.abort();
}

#[tokio::test]
async fn ipc_client_subscribe_events_reports_error_and_unexpected_response() {
    let dir = TempTestDir::new("subscribe-err");

    for (name, response, expected_substr) in [
        (
            "err.sock",
            DaemonResponse::Error {
                code: ErrorCode::SubsystemUnavailable,
                message: "event bus offline".to_string(),
            },
            "event bus offline",
        ),
        (
            "unexpected.sock",
            DaemonResponse::Ack {
                message: "not subscribed".to_string(),
            },
            "unexpected subscribe response",
        ),
    ] {
        let sock_path = dir.path().join(name);
        let listener = bind_unix_listener(&sock_path).await.unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (req, codec) = read_frame::<_, RpcRequestEnvelope>(&mut stream)
                .await
                .unwrap()
                .expect("subscribe request present");
            let reply = RpcResponseEnvelope {
                request_id: req.request_id,
                response,
            };
            write_frame(&mut stream, codec, &reply).await.unwrap();
        });

        let err = match IpcClient::connect(&sock_path)
            .await
            .unwrap()
            .subscribe_events()
            .await
        {
            Ok(_) => panic!("subscribe_events must reject invalid reply for {name}"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, IpcError::Io(e) if e.to_string().contains(expected_substr)),
            "unexpected error for {name}: {err}"
        );

        server.await.unwrap();
    }
}

#[tokio::test]
async fn server_handle_drop_unlinks_owned_socket() {
    let dir = TempTestDir::new("drop-cleanup");
    let sock_path = dir.path().join("owned.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(4);
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    let handle = spawn_ipc_server_with_shutdown(listener, Some(&sock_path), event_tx, |_| async {
        DaemonResponse::Ack {
            message: "ok".to_string(),
        }
    });
    assert!(sock_path.exists());
    drop(handle);
    assert!(
        !sock_path.exists(),
        "dropping IpcServerHandle must unlink its owned socket"
    );
}

#[tokio::test]
async fn server_handle_preserves_replaced_inode_and_unowned_path() {
    let dir = TempTestDir::new("inode-guard");

    // Replacing the socket with a new socket inode must prevent drop from unlinking the replacement.
    let sock_path = dir.path().join("replaced-sock.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(4);
    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let handle = spawn_ipc_server_with_shutdown(listener, Some(&sock_path), event_tx, |_| async {
        DaemonResponse::Ack {
            message: "ok".to_string(),
        }
    });
    fs::remove_file(&sock_path).unwrap();
    let replacement = bind_unix_listener(&sock_path).await.unwrap();
    drop(handle);
    assert!(
        sock_path.exists(),
        "drop must not unlink socket whose (dev, ino) no longer matches ownership"
    );
    drop(replacement);

    // Replacing the socket path with a regular file must prevent shutdown() from removing it.
    let reg_path = dir.path().join("replaced-reg.sock");
    let (event_tx2, _) = broadcast::channel::<DaemonEvent>(4);
    let listener2 = bind_unix_listener(&reg_path).await.unwrap();
    let handle2 = spawn_ipc_server_with_shutdown(listener2, Some(&reg_path), event_tx2, |_| async {
        DaemonResponse::Ack {
            message: "ok".to_string(),
        }
    });
    fs::remove_file(&reg_path).unwrap();
    fs::write(&reg_path, b"do-not-delete").unwrap();
    handle2.shutdown().await;
    assert_eq!(fs::read(&reg_path).unwrap(), b"do-not-delete");

    // `socket_path: None` owns nothing and leaves files untouched.
    let unowned_path = dir.path().join("unowned.sock");
    let (event_tx3, _) = broadcast::channel::<DaemonEvent>(4);
    let listener3 = bind_unix_listener(&unowned_path).await.unwrap();
    let handle3 = spawn_ipc_server_with_shutdown(listener3, None, event_tx3, |_| async {
        DaemonResponse::Ack {
            message: "ok".to_string(),
        }
    });
    handle3.shutdown().await;
    assert!(unowned_path.exists());
}

#[tokio::test]
async fn ipc_server_sends_json_error_on_corrupt_frame_and_clamps_zero_max_clients() {
    let dir = TempTestDir::new("corrupt-and-clamp");
    let sock_path = dir.path().join("server.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(4);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let listener = bind_unix_listener(&sock_path).await.unwrap();

    // `max_clients = 0` must clamp to 1 rather than deadlocking on semaphore acquire.
    let server = spawn_ipc_server_loop_with_limits(
        listener,
        event_tx,
        |_| async {
            DaemonResponse::Ack {
                message: "alive".to_string(),
            }
        },
        shutdown_rx,
        0,
        Duration::from_secs(2),
        Duration::from_secs(2),
    );

    // Send malformed frame magic -> server replies with JSON InvalidArgument error, request_id 0.
    let mut raw = UnixStream::connect(&sock_path).await.unwrap();
    raw.write_all(b"XX\x01\x02\x00\x00\x00\x00").await.unwrap();
    raw.flush().await.unwrap();
    let (reply, codec) = read_frame::<_, RpcResponseEnvelope>(&mut raw)
        .await
        .unwrap()
        .expect("server must send structured error frame before closing");
    assert_eq!(codec, WireCodec::Json);
    assert_eq!(reply.request_id, 0);
    assert!(matches!(
        reply.response,
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            ..
        }
    ));
    assert!(
        read_frame::<_, RpcResponseEnvelope>(&mut raw)
            .await
            .unwrap()
            .is_none(),
        "server must close connection after frame decode error"
    );

    // Server remains healthy and serves normal RPC with clamped max_clients == 1.
    let resp = IpcClient::send_oneshot(&sock_path, DaemonRequest::Ping)
        .await
        .unwrap();
    assert_eq!(
        resp,
        DaemonResponse::Ack {
            message: "alive".to_string(),
        }
    );

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(1), server).await;
}

#[tokio::test]
async fn ipc_event_stream_roundtrips_json_and_handles_lag_and_close() {
    let dir = TempTestDir::new("event-lag-close");
    let sock_path = dir.path().join("events.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(2);
    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let handle =
        spawn_ipc_server_with_shutdown(listener, Some(&sock_path), event_tx.clone(), |_| async {
            DaemonResponse::Ack {
                message: "ok".to_string(),
            }
        });

    let mut events = IpcClient::connect_with_codec(&sock_path, WireCodec::Json)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();

    // Overflow broadcast buffer (cap = 2) so subscriber encounters RecvError::Lagged without dropping.
    for i in 0..8 {
        let _ = event_tx.send(DaemonEvent::IdleInhibitChanged { inhibited: i % 2 == 0 });
    }
    let _ = event_tx.send(DaemonEvent::ThemeReloaded {
        preset: "sentinel".to_string(),
        dark: true,
    });

    let mut saw_sentinel = false;
    for _ in 0..10 {
        let ev = tokio::time::timeout(Duration::from_millis(200), events.next_event())
            .await
            .expect("subscriber must remain alive after lag")
            .unwrap()
            .expect("stream must stay open while event_tx lives");
        if matches!(ev, DaemonEvent::ThemeReloaded { ref preset, dark: true } if preset == "sentinel")
        {
            saw_sentinel = true;
            break;
        }
    }
    assert!(saw_sentinel, "subscriber must recover from Lagged and deliver subsequent events");

    // Server holds its own clone of `event_tx`, so shutting down the server closes the stream.
    drop(event_tx);
    handle.shutdown().await;
    let closed = tokio::time::timeout(Duration::from_millis(200), events.next_event())
        .await
        .expect("server shutdown must close subscriber stream")
        .unwrap();
    assert!(closed.is_none());
}

#[tokio::test]
async fn ipc_transport_roundtrips_bidi_controls_and_unicode_whitespace() {
    assert_eq!(BIDI_CHARS.len(), 17);
    assert_eq!(UNICODE_WS_CHARS.len(), 18);

    let mut payload = String::new();
    payload.extend(BIDI_CHARS);
    payload.push_str(&all_control_chars());
    payload.extend(UNICODE_WS_CHARS);

    let dir = TempTestDir::new("unicode-payload");
    let sock_path = dir.path().join("unicode.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(4);
    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let expected = payload.clone();
    let handle =
        spawn_ipc_server_with_shutdown(listener, Some(&sock_path), event_tx.clone(), move |_| {
            let msg = expected.clone();
            async move { DaemonResponse::Ack { message: msg } }
        });

    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let mut client = IpcClient::connect_with_codec(&sock_path, codec)
            .await
            .unwrap();
        let resp = client.call(DaemonRequest::Ping).await.unwrap();
        assert_eq!(
            resp,
            DaemonResponse::Ack {
                message: payload.clone(),
            },
            "RPC payload must round-trip losslessly under {codec:?}"
        );

        let mut stream = client.subscribe_events().await.unwrap();
        let ev = DaemonEvent::NotificationAdded {
            id: 42,
            app_name: payload.clone(),
            summary: payload.clone(),
            urgency: 2,
        };
        event_tx.send(ev.clone()).unwrap();
        let received = tokio::time::timeout(Duration::from_millis(200), stream.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, Some(ev), "event payload must round-trip under {codec:?}");
    }

    handle.shutdown().await;
}
