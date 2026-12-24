//! Unit tests for `niridesk-stage::ipc_server` (permissions, framing, flood caps, eviction).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_ipc::stage::{MAX_STAGE_IPC_LINE_BYTES, StageEvent, StageRequest, StageResponse, StageRole};

use super::StageIpcServer;
use super::connection::{MAX_REQUESTS_PER_CLIENT_TICK, MAX_WRITE_BUF_BYTES};

fn unique_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-stage-ipc-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn binds_0600_serves_ping_subscribe_broadcast_and_unlinks_on_drop() {
    let dir = unique_test_dir("roundtrip");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).expect("bind stage IPC server");

    let mode = fs::symlink_metadata(&sock).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "stage socket must be owner-only 0600");

    // Second bind on active socket fails cleanly without unlinking live daemon socket.
    let dup_err = StageIpcServer::bind(sock.clone()).err().unwrap();
    assert!(
        dup_err.contains("already listening"),
        "unexpected err: {dup_err}"
    );
    // Drain the live-instance probe connection queued in the listener backlog.
    server.accept_pending();
    let probe_reqs = server.read_pending_requests();
    assert_eq!(probe_reqs.len(), 1);
    assert_eq!(probe_reqs[0].1, StageRequest::Ping);

    let client = UnixStream::connect(&sock).expect("connect client");
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut writer = client.try_clone().unwrap();
    let mut reader = BufReader::new(client);

    server.accept_pending();
    writer
        .write_all(b"{\"type\":\"subscribe\"}\n{\"type\":\"ping\"}\n")
        .unwrap();

    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 2);
    let (cid, r0) = &reqs[0];
    assert_eq!(*r0, StageRequest::Subscribe);
    server.mark_subscriber(*cid);
    server.send_response(*cid, &StageResponse::Subscribed);

    let (cid2, r1) = &reqs[1];
    assert_eq!(*r1, StageRequest::Ping);
    server.send_response(
        *cid2,
        &StageResponse::Pong {
            pid: 42,
            role: StageRole::Wallpaper,
            bound_render_node: Some("/dev/dri/renderD128".to_string()),
            main_device_matches: true,
            swap_interval: 0,
            active_wallpaper: None,
            window_adjacent: false,
            adaptive_fade: 1.0,
            wallpaper_visible: true,
            rail_visible: false,
            rail_style: "floating_islands".to_string(),
            dock_edge: "left".to_string(),
            output_scale_120: 120,
            osd_visible: false,
            tooltip_visible: false,
            output_policy: niridesk_ipc::stage::StageRailOutputPolicy::Primary,
            outputs: Vec::new(),
        },
    );

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<StageResponse>(&line).unwrap(),
        StageResponse::Subscribed
    );
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert!(matches!(
        serde_json::from_str::<StageResponse>(&line).unwrap(),
        StageResponse::Pong {
            pid: 42,
            role: StageRole::Wallpaper,
            swap_interval: 0,
            ..
        }
    ));

    // Broadcast event reaches subscribed client.
    server.broadcast_event(&StageEvent::WallpaperLoaded {
        path: "/w.png".to_string(),
        width: 64,
        height: 64,
    });
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<StageEvent>(&line).unwrap(),
        StageEvent::WallpaperLoaded {
            path: "/w.png".to_string(),
            width: 64,
            height: 64,
        }
    );

    drop(server);
    assert!(
        fs::symlink_metadata(&sock).is_err(),
        "socket file must be unlinked on Drop"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn refuses_symlinks_and_rejects_oversized_lines() {
    let dir = unique_test_dir("guards");
    let victim = dir.join("victim.txt");
    let link = dir.join("stage.sock");
    fs::write(&victim, "keep me").unwrap();
    symlink(&victim, &link).unwrap();

    let err = StageIpcServer::bind(link.clone()).err().unwrap();
    assert!(err.contains("symlink"), "unexpected err: {err}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");

    // Regular file is also refused.
    let reg = dir.join("regular.sock");
    fs::write(&reg, "not a socket").unwrap();
    let reg_err = StageIpcServer::bind(reg.clone()).err().unwrap();
    assert!(reg_err.contains("non-socket"), "unexpected err: {reg_err}");

    // Oversized NDJSON line returns Error without breaking subsequent Ping.
    let real_sock = dir.join("real.sock");
    let mut server = StageIpcServer::bind(real_sock.clone()).unwrap();
    let client = UnixStream::connect(&real_sock).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut writer = client.try_clone().unwrap();
    let mut reader = BufReader::new(client);
    server.accept_pending();

    let huge = vec![b'a'; MAX_STAGE_IPC_LINE_BYTES + 128];
    writer.write_all(&huge).unwrap();
    writer.write_all(b"\n{\"type\":\"ping\"}\n").unwrap();

    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, StageRequest::Ping);

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(matches!(
        serde_json::from_str::<StageResponse>(&line).unwrap(),
        StageResponse::Error { .. }
    ));

    drop(server);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn drop_preserves_replaced_socket_inode() {
    let dir = unique_test_dir("inode");
    let sock = dir.join("stage.sock");
    let server = StageIpcServer::bind(sock.clone()).unwrap();
    let _ = fs::remove_file(&sock);
    let replacement = UnixListener::bind(&sock).unwrap();
    drop(server);
    assert!(
        fs::symlink_metadata(&sock).is_ok(),
        "Drop must not unlink a newer socket with a different inode"
    );
    drop(replacement);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_pending_requests_bounds_per_tick_flood_without_dropping_subsequent_requests() {
    let dir = unique_test_dir("flood");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();
    let mut client = UnixStream::connect(&sock).unwrap();
    server.accept_pending();

    let payload = "{\"type\":\"ping\"}\n".repeat(80);
    client.write_all(payload.as_bytes()).unwrap();

    let first = server.read_pending_requests();
    assert!(
        !first.is_empty() && first.len() <= MAX_REQUESTS_PER_CLIENT_TICK,
        "first tick must cap decoded requests at {MAX_REQUESTS_PER_CLIENT_TICK}, got {}",
        first.len()
    );

    let mut total = first.len();
    for _ in 0..8 {
        if total == 80 {
            break;
        }
        total += server.read_pending_requests().len();
    }
    assert_eq!(total, 80, "all pipelined requests must drain across ticks");

    drop(server);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn broadcast_evicts_stalled_subscriber_when_write_buffer_overflows() {
    let dir = unique_test_dir("stalled");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();
    let mut stalled = UnixStream::connect(&sock).unwrap();
    let _keep_open = stalled.try_clone().unwrap();
    server.accept_pending();

    stalled.write_all(b"{\"type\":\"subscribe\"}\n").unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    server.mark_subscriber(reqs[0].0);

    // Emit large events until both the kernel send buffer and the server's write_buf saturate.
    let big_event = StageEvent::WallpaperLoaded {
        path: "x".repeat(16 * 1024),
        width: 3840,
        height: 2160,
    };
    let max_iters = (MAX_WRITE_BUF_BYTES / (16 * 1024)) + 64;
    for _ in 0..max_iters {
        server.broadcast_event(&big_event);
        if server.client_fds().is_empty() {
            break;
        }
    }
    assert!(
        server.client_fds().is_empty(),
        "stalled subscriber must be evicted when write buffer overflows"
    );

    drop(server);
    let _ = fs::remove_dir_all(&dir);
}
