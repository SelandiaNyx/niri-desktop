//! Async Unix socket transport stress, bind/inode safety, partial frame reads, lagged event
//! recovery, graceful shutdown, and slow-client timeout isolation tests for `niridesk-ipc`.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, broadcast, watch};

use crate::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_64_client_stress_and_event_broadcast() {
    let unique_dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-stress-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&unique_dir).unwrap();
    let sock_path = unique_dir.join("niridesk-shell.sock");

    let listener = bind_unix_listener(&sock_path).await.expect("bind socket");
    let mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "IPC socket must be owner-only 0600");

    // Second bind on live socket must fail with AddrInUse rather than unlinking active socket.
    assert!(bind_unix_listener(&sock_path).await.is_err());

    let (event_tx, _) = broadcast::channel::<DaemonEvent>(256);
    let state = Arc::new(Mutex::new(ShellStateSnapshot::default()));
    let total_handled = Arc::new(AtomicU64::new(0));

    let server_state = Arc::clone(&state);
    let server_counter = Arc::clone(&total_handled);
    let server_events = event_tx.clone();
    let server_handle = spawn_ipc_server(listener, event_tx.clone(), move |req| {
        let state = Arc::clone(&server_state);
        let counter = Arc::clone(&server_counter);
        let events = server_events.clone();
        async move {
            let count = counter.fetch_add(1, Ordering::Relaxed) + 1;
            match req {
                DaemonRequest::Ping => DaemonResponse::Pong {
                    pid: std::process::id(),
                    protocol_version: PROTOCOL_VERSION,
                    timestamp_ns: count,
                },
                DaemonRequest::PerfCycle => {
                    let mut guard = state.lock().await;
                    guard.perf_mode = guard.perf_mode.next();
                    let mode = guard.perf_mode;
                    let auto_enabled = guard.perf_auto;
                    let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
                    DaemonResponse::PerfState { mode, auto_enabled }
                }
                DaemonRequest::BarToggle => {
                    let mut guard = state.lock().await;
                    guard.rail_visible = !guard.rail_visible;
                    DaemonResponse::BarState {
                        visible: guard.rail_visible,
                    }
                }
                DaemonRequest::GetStateSnapshot => {
                    let guard = state.lock().await;
                    DaemonResponse::StateSnapshot(Box::new(guard.clone()))
                }
                DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics) => {
                    DaemonResponse::MonkeyReport(MonkeyProbeReport {
                        ok: true,
                        rss_kib: 16_384,
                        open_fds: 24,
                        mapped_surfaces: vec!["niridesk-rail".to_string()],
                        widget_count: 64,
                        last_dispatch_latency_us: 42,
                        dropped_frames: 0,
                        warnings: Vec::new(),
                    })
                }
                _ => DaemonResponse::Ack {
                    message: "ok".to_string(),
                },
            }
        }
    });

    // Subscribe an event listener client concurrently.
    let mut subscriber = IpcClient::connect_with_codec(&sock_path, WireCodec::Json)
        .await
        .expect("connect subscriber")
        .subscribe_events()
        .await
        .expect("subscribe events");

    let mut client_tasks = Vec::with_capacity(64);
    for client_idx in 0..64usize {
        let path = sock_path.clone();
        client_tasks.push(tokio::spawn(async move {
            let codec = if client_idx % 2 == 0 {
                WireCodec::Bincode
            } else {
                WireCodec::Json
            };
            let mut client = IpcClient::connect_with_codec(&path, codec)
                .await
                .expect("client connect");
            for step in 0..50usize {
                let req = match step % 5 {
                    0 => DaemonRequest::Ping,
                    1 => DaemonRequest::PerfCycle,
                    2 => DaemonRequest::BarToggle,
                    3 => DaemonRequest::GetStateSnapshot,
                    _ => DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics),
                };
                let resp = client.call(req).await.expect("RPC call succeeded");
                match step % 5 {
                    0 => assert!(matches!(resp, DaemonResponse::Pong { .. })),
                    1 => assert!(matches!(resp, DaemonResponse::PerfState { .. })),
                    2 => assert!(matches!(resp, DaemonResponse::BarState { .. })),
                    3 => assert!(matches!(resp, DaemonResponse::StateSnapshot(_))),
                    _ => assert!(matches!(
                        resp,
                        DaemonResponse::MonkeyReport(MonkeyProbeReport { ok: true, .. })
                    )),
                }
            }
        }));
    }

    for task in client_tasks {
        task.await.expect("stress client finished cleanly");
    }

    // Verify all 64 * 50 = 3,200 concurrent RPC calls were processed cleanly.
    assert_eq!(total_handled.load(Ordering::Relaxed), 3_200);

    // Verify event subscriber received live broadcasts.
    let ev = tokio::time::timeout(
        Duration::from_secs(2),
        subscriber.next_event(),
    )
    .await
    .expect("event did not time out")
    .expect("event decode ok")
    .expect("event present");
    assert!(matches!(ev, DaemonEvent::PerfModeChanged { .. }));

    server_handle.abort();
    let _ = std::fs::remove_dir_all(&unique_dir);
}

#[tokio::test]
async fn bind_unix_listener_preserves_socket_on_non_refused_errors_and_cleans_stale() {
    let unique_dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-bind-guard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let sock_dir = unique_dir.join("sockdir");
    let sock_path = sock_dir.join("test.sock");

    // 1. Live listener protects socket with AddrInUse
    let live_listener = bind_unix_listener(&sock_path).await.expect("initial bind");
    assert_eq!(
        std::fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let second_err = bind_unix_listener(&sock_path)
        .await
        .expect_err("live socket must return AddrInUse");
    assert!(matches!(
        second_err,
        IpcError::Io(ref e) if e.kind() == std::io::ErrorKind::AddrInUse
    ));

    // 2. Non-refused error (EACCES via 0o000 mode when non-root) must NOT unlink socket!
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let perm_res = bind_unix_listener(&sock_path).await;
    if let Err(IpcError::Io(e)) = perm_res {
        assert!(
            matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AddrInUse
            ),
            "unexpected bind error: {e}"
        );
        assert!(
            std::fs::symlink_metadata(&sock_path).is_ok(),
            "socket file must not be unlinked on non-ConnectionRefused errors"
        );
    }

    // 3. Genuinely stale socket (ConnectionRefused after listener dropped) IS cleaned and rebound
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    drop(live_listener);
    let rebound = bind_unix_listener(&sock_path)
        .await
        .expect("stale socket with ConnectionRefused must rebind cleanly");
    drop(rebound);
    let _ = std::fs::remove_dir_all(&unique_dir);
}

#[tokio::test]
async fn read_frame_handles_partial_chunks_and_capped_large_header_eof() {
    // 1. Valid frame written in 1-byte / partial chunks decodes cleanly
    let frame = encode_frame_to_vec(WireCodec::Json, &DaemonRequest::Ping).unwrap();
    let (mut w, mut r) = tokio::io::duplex(256);
    let split_at = frame.len() / 2;
    tokio::spawn(async move {
        w.write_all(&frame[..split_at]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        w.write_all(&frame[split_at..]).await.unwrap();
    });
    let (decoded, codec) = read_frame::<_, DaemonRequest>(&mut r)
        .await
        .unwrap()
        .expect("frame present");
    assert_eq!(codec, WireCodec::Json);
    assert_eq!(decoded, DaemonRequest::Ping);

    // 2. Claimed 8 MiB header followed by immediate EOF returns UnexpectedEof without OOM
    let mut fake_hdr = [0_u8; FRAME_HEADER_LEN];
    fake_hdr[..2].copy_from_slice(&FRAME_MAGIC);
    fake_hdr[2] = PROTOCOL_VERSION;
    fake_hdr[3] = WireCodec::Bincode as u8;
    fake_hdr[4..8].copy_from_slice(&(MAX_FRAME_BYTES as u32).to_le_bytes());

    let (mut w2, mut r2) = tokio::io::duplex(64);
    tokio::spawn(async move {
        w2.write_all(&fake_hdr).await.unwrap();
        w2.write_all(b"partial").await.unwrap();
        let _ = w2.shutdown().await;
    });
    let err = read_frame::<_, DaemonRequest>(&mut r2).await.unwrap_err();
    assert!(matches!(err, IpcError::UnexpectedEof));
}

#[tokio::test]
async fn server_recovers_from_lagged_event_stream_and_replies_to_malformed_frames() {
    let unique_dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-fault-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&unique_dir).unwrap();
    let sock_path = unique_dir.join("daemon.sock");

    // Intentionally tiny broadcast capacity (4) to force `RecvError::Lagged`
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(4);
    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let server_handle = spawn_ipc_server(listener, event_tx.clone(), |req| async move {
        match req {
            DaemonRequest::Ping => DaemonResponse::Pong {
                pid: 1,
                protocol_version: PROTOCOL_VERSION,
                timestamp_ns: 1,
            },
            _ => DaemonResponse::Ack {
                message: "ok".into(),
            },
        }
    });

    // 1. Subscribe, flood >4 events so subscriber lags, verify subscriber recovers cleanly
    let mut subscriber = IpcClient::connect_with_codec(&sock_path, WireCodec::Bincode)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();

    for i in 0..16i64 {
        let _ = event_tx.send(DaemonEvent::ClipboardUpdated {
            entry_id: i,
            mime_type: "text/plain".into(),
            preview: format!("item-{i}"),
        });
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _ = event_tx.send(DaemonEvent::ClipboardUpdated {
        entry_id: 99,
        mime_type: "text/plain".into(),
        preview: "latest".into(),
    });

    let mut saw_99 = false;
    for _ in 0..8 {
        let ev = tokio::time::timeout(
            Duration::from_secs(1),
            subscriber.next_event(),
        )
        .await
        .expect("lagged subscriber did not hang")
        .expect("event decode ok")
        .expect("lagged subscriber did not disconnect");
        if matches!(ev, DaemonEvent::ClipboardUpdated { entry_id: 99, .. }) {
            saw_99 = true;
            break;
        }
    }
    assert!(saw_99, "subscriber must survive RecvError::Lagged and receive latest event");
    drop(subscriber);

    // 2. Malformed magic bytes + oversized frame header receive `DaemonResponse::Error`
    let mut bad_stream = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
    bad_stream.write_all(b"BADMAGIC").await.unwrap();
    let (resp1, _) = read_frame::<_, RpcResponseEnvelope>(&mut bad_stream)
        .await
        .unwrap()
        .expect("malformed frame must receive Error envelope");
    assert!(matches!(
        resp1.response,
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            ..
        }
    ));

    let mut oversized_stream = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
    let mut oversized_hdr = [0_u8; FRAME_HEADER_LEN];
    oversized_hdr[..2].copy_from_slice(&FRAME_MAGIC);
    oversized_hdr[2] = PROTOCOL_VERSION;
    oversized_hdr[3] = WireCodec::Json as u8;
    oversized_hdr[4..8].copy_from_slice(&((MAX_FRAME_BYTES as u32) + 1024).to_le_bytes());
    oversized_stream.write_all(&oversized_hdr).await.unwrap();
    let (resp2, _) = read_frame::<_, RpcResponseEnvelope>(&mut oversized_stream)
        .await
        .unwrap()
        .expect("oversized frame must receive Error envelope");
    assert!(matches!(
        resp2.response,
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            ..
        }
    ));

    server_handle.abort();
    let _ = std::fs::remove_dir_all(&unique_dir);
}

#[tokio::test]
async fn client_timeout_and_graceful_server_shutdown_preserve_replaced_socket() {
    let unique_dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-shutdown-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&unique_dir);
    std::fs::create_dir_all(&unique_dir).unwrap();

    // 1. Wedged server that accepts but never replies triggers TimedOut on `send_oneshot_with_timeout`
    let wedged_sock = unique_dir.join("wedged.sock");
    let wedged_listener = bind_unix_listener(&wedged_sock).await.unwrap();
    let wedged_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = wedged_listener.accept().await {
            held.push(stream);
        }
    });
    let err = IpcClient::send_oneshot_with_timeout(
        &wedged_sock,
        DaemonRequest::Ping,
        Duration::from_millis(80),
    )
    .await
    .expect_err("wedged IPC server must time out cleanly");
    assert!(matches!(
        err,
        IpcError::Io(ref e) if e.kind() == std::io::ErrorKind::TimedOut
    ));
    wedged_task.abort();

    // 2. Managed `IpcServerHandle::shutdown` stops active subscribers and unlinks owned socket
    let live_sock = unique_dir.join("live.sock");
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(8);
    let live_listener = bind_unix_listener(&live_sock).await.unwrap();
    let srv_handle =
        spawn_ipc_server_with_shutdown(live_listener, Some(&live_sock), event_tx, |_| async {
            DaemonResponse::Ack {
                message: "ok".into(),
            }
        });
    let mut sub = IpcClient::connect(&live_sock)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();
    srv_handle.shutdown().await;
    assert!(!live_sock.exists(), "owned socket must be removed on clean shutdown");
    // Subscriber observes clean EOF without server panic
    assert!(matches!(sub.next_event().await, Ok(None) | Err(_)));

    // 3. Shutdown must NOT unlink a newer socket path whose `(dev, ino)` changed!
    let replaced_sock = unique_dir.join("replaced.sock");
    let (ev_tx2, _) = broadcast::channel::<DaemonEvent>(8);
    let l1 = bind_unix_listener(&replaced_sock).await.unwrap();
    let h1 = spawn_ipc_server_with_shutdown(l1, Some(&replaced_sock), ev_tx2, |_| async {
        DaemonResponse::Ack {
            message: "v1".into(),
        }
    });
    std::fs::remove_file(&replaced_sock).unwrap();
    let _l2 = tokio::net::UnixListener::bind(&replaced_sock).unwrap();
    h1.shutdown().await;
    assert!(
        replaced_sock.exists(),
        "shutdown must never unlink a newer daemon socket with different inode"
    );

    let _ = std::fs::remove_dir_all(&unique_dir);
}

#[tokio::test]
async fn slow_stalled_ipc_clients_timeout_without_starving_healthy_pings() {
    let unique_dir = std::env::temp_dir().join(format!(
        "niridesk-ipc-slow-dos-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&unique_dir);
    std::fs::create_dir_all(&unique_dir).unwrap();
    let sock_path = unique_dir.join("slow.sock");

    let listener = bind_unix_listener(&sock_path).await.unwrap();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(8);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Cap at 4 concurrent clients with a short 80ms read timeout to verify slot reclamation
    let srv = transport::spawn_ipc_server_loop_with_limits(
        listener,
        event_tx,
        |req| async move {
            match req {
                DaemonRequest::Ping => DaemonResponse::Pong {
                    pid: 1,
                    protocol_version: PROTOCOL_VERSION,
                    timestamp_ns: 1,
                },
                _ => DaemonResponse::Ack {
                    message: "ok".into(),
                },
            }
        },
        shutdown_rx,
        4,
        Duration::from_millis(80),
        Duration::from_millis(80),
    );

    // 1. Open 3 half-frame stalled clients (never finish 8-byte header)
    let mut stalled = Vec::new();
    for _ in 0..3 {
        let mut s = tokio::net::UnixStream::connect(&sock_path).await.unwrap();
        s.write_all(&FRAME_MAGIC).await.unwrap();
        stalled.push(s);
    }

    // 2. Healthy concurrent Ping must succeed immediately (<100ms) despite stalled peers
    let ping_res = tokio::time::timeout(
        Duration::from_millis(100),
        IpcClient::send_oneshot(&sock_path, DaemonRequest::Ping),
    )
    .await
    .expect("healthy Ping starved by stalled clients")
    .unwrap();
    assert!(matches!(ping_res, DaemonResponse::Pong { .. }));

    // 3. Stalled clients are dropped once read_timeout (80ms) elapses, freeing all slots for fresh clients
    tokio::time::sleep(Duration::from_millis(120)).await;
    for s in &mut stalled {
        let mut tmp = [0_u8; 8];
        let n = tokio::time::timeout(Duration::from_millis(100), s.read(&mut tmp))
            .await
            .expect("stalled socket should close on server timeout")
            .unwrap_or(0);
        assert_eq!(n, 0, "server must close stalled client connection on read timeout");
    }
    for _ in 0..4 {
        let r = IpcClient::send_oneshot(&sock_path, DaemonRequest::Ping)
            .await
            .unwrap();
        assert!(matches!(r, DaemonResponse::Pong { .. }));
    }

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_millis(350), srv).await;
    let _ = std::fs::remove_dir_all(&unique_dir);
}
