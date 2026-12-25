//! Focused unit tests for `transport` edge cases not covered by `tests/transport_and_events.rs`.
//!
//! Verifies shutdown signal helper semantics, non-socket bind refusal, client `request_id`
//! mismatch detection, `subscribe_events` error/unexpected reply handling, and `IpcServerHandle`
//! drop cleanup. Does NOT duplicate the 64-client stress or slow-DoS tests in `crate::tests`.

use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, watch};

use super::server::wait_for_shutdown;
use super::{IpcClient, bind_unix_listener, spawn_ipc_server_with_shutdown};
use crate::framing::{IpcError, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RpcRequestEnvelope, RpcResponseEnvelope,
};

fn unique_test_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-trans-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
    let dir = unique_test_dir("regular-file");
    let path = dir.join("not-a-socket.sock");
    std::fs::write(&path, b"preserve-me").unwrap();

    let err = bind_unix_listener(&path)
        .await
        .expect_err("bind must refuse overwriting a regular file");
    assert!(matches!(
        err,
        IpcError::Io(ref e) if e.kind() == ErrorKind::AlreadyExists
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"preserve-me");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ipc_client_detects_request_id_mismatch() {
    let dir = unique_test_dir("id-mismatch");
    let sock_path = dir.join("server.sock");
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
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ipc_client_subscribe_events_reports_error_and_unexpected_response() {
    let dir = unique_test_dir("subscribe-err");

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
        let sock_path = dir.join(name);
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

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn server_handle_drop_unlinks_owned_socket() {
    let dir = unique_test_dir("drop-cleanup");
    let sock_path = dir.join("owned.sock");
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

    let _ = std::fs::remove_dir_all(&dir);
}
