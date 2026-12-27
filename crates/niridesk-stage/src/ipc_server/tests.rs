//! Unit tests for `niridesk-stage::ipc_server` (permissions, framing, flood caps, eviction).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use niridesk_ipc::stage::{MAX_STAGE_IPC_LINE_BYTES, StageEvent, StageRequest, StageResponse, StageRole};

use super::connection::{MAX_REQUESTS_PER_CLIENT_TICK, MAX_WRITE_BUF_BYTES};
use super::{MAX_CLIENTS, StageIpcServer};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-stage-ipc-{tag}-{}-{seq}",
            std::process::id(),
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn read_json_line<R: BufRead>(reader: &mut R) -> String {
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read IPC response line");
    assert!(n > 0, "expected non-empty IPC response line");
    line
}

#[test]
fn binds_0600_serves_ping_subscribe_broadcast_and_unlinks_on_drop() {
    let dir = TempDirGuard::new("roundtrip");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).expect("bind stage IPC server");
    assert_eq!(server.socket_path(), sock.as_path());
    assert!(server.listener_fd() >= 0);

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

    let line = read_json_line(&mut reader);
    assert_eq!(
        serde_json::from_str::<StageResponse>(&line).unwrap(),
        StageResponse::Subscribed
    );
    let line = read_json_line(&mut reader);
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
    let line = read_json_line(&mut reader);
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
}

#[test]
fn refuses_empty_symlinks_non_sockets_dirs_and_creates_private_parent() {
    let err = StageIpcServer::bind(PathBuf::new()).err().unwrap();
    assert!(err.contains("empty"), "unexpected err: {err}");

    let dir = TempDirGuard::new("guards");
    let nested_parent = dir.join("nested").join("private");
    let nested_sock = nested_parent.join("stage.sock");
    let nested_server = StageIpcServer::bind(nested_sock.clone()).unwrap();
    let parent_mode = fs::metadata(&nested_parent).unwrap().permissions().mode() & 0o777;
    assert_eq!(parent_mode, 0o700, "created parent dir must be mode 0700");
    assert_eq!(
        fs::symlink_metadata(&nested_sock)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(nested_server);

    let victim = dir.join("victim.txt");
    let link = dir.join("stage.sock");
    fs::write(&victim, "keep me").unwrap();
    symlink(&victim, &link).unwrap();

    let err = StageIpcServer::bind(link).err().unwrap();
    assert!(err.contains("symlink"), "unexpected err: {err}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");

    // Regular file is also refused without deleting it.
    let reg = dir.join("regular.sock");
    fs::write(&reg, "not a socket").unwrap();
    let reg_err = StageIpcServer::bind(reg.clone()).err().unwrap();
    assert!(reg_err.contains("non-socket"), "unexpected err: {reg_err}");
    assert_eq!(fs::read_to_string(&reg).unwrap(), "not a socket");

    // Existing directory at socket path is refused without removing it.
    let sub = dir.join("dir.sock");
    fs::create_dir(&sub).unwrap();
    let dir_err = StageIpcServer::bind(sub.clone()).err().unwrap();
    assert!(dir_err.contains("non-socket"), "unexpected err: {dir_err}");
    assert!(sub.is_dir());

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

    let line = read_json_line(&mut reader);
    assert!(matches!(
        serde_json::from_str::<StageResponse>(&line).unwrap(),
        StageResponse::Error { .. }
    ));
}

#[test]
fn stale_socket_file_is_replaced_cleanly_on_bind() {
    let dir = TempDirGuard::new("stale");
    let sock = dir.join("stage.sock");
    {
        let _listener = UnixListener::bind(&sock).unwrap();
        // Dropped without unlinking, leaving a stale socket inode behind.
    }
    assert!(sock.exists());

    let mut server = StageIpcServer::bind(sock.clone()).expect("bind over stale socket");
    let mut client = UnixStream::connect(&sock).expect("connect replacement server");
    server.accept_pending();
    client.write_all(b"{\"type\":\"ping\"}\n").unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, StageRequest::Ping);
}

#[test]
fn drop_preserves_replaced_socket_inode() {
    let dir = TempDirGuard::new("inode");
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
    assert!(dir.path().exists());
}

#[test]
fn read_pending_requests_bounds_per_tick_flood_without_dropping_subsequent_requests() {
    let dir = TempDirGuard::new("flood");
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
    assert!(
        server.has_pending_writes(),
        "deferred pipelined input must signal pending work to poll loop"
    );

    let mut total = first.len();
    for _ in 0..8 {
        if total == 80 {
            break;
        }
        total += server.read_pending_requests().len();
    }
    assert_eq!(total, 80, "all pipelined requests must drain across ticks");
    assert!(!server.has_pending_writes());
}

#[test]
fn broadcast_evicts_stalled_subscriber_when_write_buffer_overflows() {
    let dir = TempDirGuard::new("stalled");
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
}

#[test]
fn handles_whitespace_malformed_utf8_bidi_controls_and_fragmented_lines() {
    let dir = TempDirGuard::new("malformed");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();
    let client = UnixStream::connect(&sock).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut writer = client.try_clone().unwrap();
    let mut reader = BufReader::new(client);
    server.accept_pending();

    // Pure ASCII whitespace lines are silently ignored.
    writer.write_all(b"\n   \t\r\n").unwrap();
    assert!(server.read_pending_requests().is_empty());

    // Invalid JSON, raw invalid UTF-8, and raw Bidi/control/Unicode-WS framing all yield Error.
    writer.write_all(b"{not-json}\n").unwrap();
    writer.write_all(b"\xff\xfe\xfd\n").unwrap();
    writer
        .write_all("\u{202E}\u{0007}\u{00A0}{\"type\":\"ping\"}\n".as_bytes())
        .unwrap();
    assert!(server.read_pending_requests().is_empty());
    for _ in 0..3 {
        let line = read_json_line(&mut reader);
        assert!(
            matches!(
                serde_json::from_str::<StageResponse>(&line).unwrap(),
                StageResponse::Error { .. }
            ),
            "expected Error for malformed line, got: {line}"
        );
    }

    // Fragmented valid line across two ticks decodes only once completed by newline.
    writer.write_all(b"  {\"type\":").unwrap();
    assert!(server.read_pending_requests().is_empty());
    writer.write_all(b"\"ping\"}\t\r\n").unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, StageRequest::Ping);
}

#[test]
fn multi_chunk_oversized_line_emits_single_error_and_recovers() {
    let dir = TempDirGuard::new("oversized-chunk");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();
    let client = UnixStream::connect(&sock).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut writer = client.try_clone().unwrap();
    let mut reader = BufReader::new(client);
    server.accept_pending();

    // First chunk exceeds MAX_STAGE_IPC_LINE_BYTES with no newline (enters discarding_oversized).
    let chunk1 = vec![b'x'; MAX_STAGE_IPC_LINE_BYTES + 16];
    writer.write_all(&chunk1).unwrap();
    assert!(server.read_pending_requests().is_empty());

    // Second chunk still has no newline; must be discarded without emitting a duplicate error.
    let chunk2 = vec![b'y'; 4096];
    writer.write_all(&chunk2).unwrap();
    assert!(server.read_pending_requests().is_empty());

    // Terminating newline ends discard mode; following Ping decodes normally.
    writer.write_all(b"\n{\"type\":\"ping\"}\n").unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, StageRequest::Ping);
    server.send_response(
        reqs[0].0,
        &StageResponse::Ok {
            message: Some("pong".to_string()),
        },
    );

    let err_line = read_json_line(&mut reader);
    assert!(matches!(
        serde_json::from_str::<StageResponse>(&err_line).unwrap(),
        StageResponse::Error { .. }
    ));
    let ok_line = read_json_line(&mut reader);
    assert_eq!(
        serde_json::from_str::<StageResponse>(&ok_line).unwrap(),
        StageResponse::Ok {
            message: Some("pong".to_string()),
        }
    );
}

#[test]
fn enforces_max_clients_and_isolates_unsubscribed_broadcasts() {
    let dir = TempDirGuard::new("clients");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();

    let mut clients = Vec::with_capacity(MAX_CLIENTS);
    for _ in 0..MAX_CLIENTS {
        let s = UnixStream::connect(&sock).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(120)))
            .unwrap();
        clients.push(s);
    }
    server.accept_pending();
    assert_eq!(server.client_fds().len(), MAX_CLIENTS);

    // Extra client beyond MAX_CLIENTS receives an error line and is not tracked.
    let mut extra = UnixStream::connect(&sock).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    server.accept_pending();
    assert_eq!(server.client_fds().len(), MAX_CLIENTS);
    let mut extra_buf = String::new();
    extra.read_to_string(&mut extra_buf).unwrap();
    let err: StageResponse = serde_json::from_str(&extra_buf).unwrap();
    assert!(matches!(err, StageResponse::Error { message } if message.contains("limit")));

    // Subscribe only client 0; client 1 must not receive broadcast events.
    clients[0].write_all(b"{\"type\":\"subscribe\"}\n").unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    server.mark_subscriber(reqs[0].0);
    server.broadcast_event(&StageEvent::WallpaperLoaded {
        path: "/a.png".to_string(),
        width: 1,
        height: 1,
    });

    let mut sub_reader = BufReader::new(clients[0].try_clone().unwrap());
    let ev_line = read_json_line(&mut sub_reader);
    assert!(matches!(
        serde_json::from_str::<StageEvent>(&ev_line).unwrap(),
        StageEvent::WallpaperLoaded { .. }
    ));

    let mut unsub_buf = [0u8; 64];
    assert!(clients[1].read(&mut unsub_buf).is_err());

    // Unknown client IDs are safe no-ops.
    server.mark_subscriber(usize::MAX);
    server.send_response(
        usize::MAX,
        &StageResponse::Ok {
            message: Some("ignored".to_string()),
        },
    );

    // Disconnecting a client prunes it on the next read tick.
    drop(clients.pop());
    let _ = server.read_pending_requests();
    assert_eq!(server.client_fds().len(), MAX_CLIENTS - 1);
}

#[test]
fn half_close_after_valid_request_delivers_response_before_pruning() {
    let dir = TempDirGuard::new("half-close");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();
    let mut client = UnixStream::connect(&sock).unwrap();
    client
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    server.accept_pending();

    client.write_all(b"{\"type\":\"ping\"}\n").unwrap();
    client.shutdown(Shutdown::Write).unwrap();

    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, StageRequest::Ping);
    assert_eq!(
        server.client_fds().len(),
        1,
        "half-closed client must remain tracked until caller sends its response"
    );

    server.send_response(
        reqs[0].0,
        &StageResponse::Ok {
            message: Some("pong".to_string()),
        },
    );
    let mut reader = BufReader::new(client);
    let resp_line = read_json_line(&mut reader);
    assert_eq!(
        serde_json::from_str::<StageResponse>(&resp_line).unwrap(),
        StageResponse::Ok {
            message: Some("pong".to_string()),
        }
    );

    // Subsequent poll tick prunes the half-closed client once its write buffer is empty.
    assert!(server.read_pending_requests().is_empty());
    assert!(server.client_fds().is_empty());

    // Invalid JSON followed immediately by half-close also flushes its Error line before pruning.
    let mut bad = UnixStream::connect(&sock).unwrap();
    bad.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    server.accept_pending();
    bad.write_all(b"{bad}\n").unwrap();
    bad.shutdown(Shutdown::Write).unwrap();
    assert!(server.read_pending_requests().is_empty());
    let mut bad_reader = BufReader::new(bad);
    let err_line = read_json_line(&mut bad_reader);
    assert!(matches!(
        serde_json::from_str::<StageResponse>(&err_line).unwrap(),
        StageResponse::Error { .. }
    ));
    assert!(server.read_pending_requests().is_empty());
    assert!(server.client_fds().is_empty());
}

#[test]
fn half_closed_stalled_writer_omits_pollin_and_keeps_pollout() {
    let dir = TempDirGuard::new("half-close-poll");
    let sock = dir.join("stage.sock");
    let mut server = StageIpcServer::bind(sock.clone()).unwrap();

    // Case 1: half-closed after Ping with empty write_buf omits fd from client_poll_fds entirely.
    let mut pinger = UnixStream::connect(&sock).unwrap();
    server.accept_pending();
    pinger.write_all(b"{\"type\":\"ping\"}\n").unwrap();
    pinger.shutdown(Shutdown::Write).unwrap();
    let reqs = server.read_pending_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(server.client_fds().len(), 1);
    assert!(
        server.client_poll_fds().is_empty(),
        "half-closed client with empty write_buf must not register POLLIN"
    );
    server.send_response(reqs[0].0, &StageResponse::Ok { message: None });
    assert!(server.read_pending_requests().is_empty());
    assert!(server.client_fds().is_empty());

    // Case 2: half-closed subscriber with stalled non-empty write_buf keeps POLLOUT only.
    let mut stalled = UnixStream::connect(&sock).unwrap();
    server.accept_pending();
    stalled.write_all(b"{\"type\":\"subscribe\"}\n").unwrap();
    let sub_reqs = server.read_pending_requests();
    assert_eq!(sub_reqs.len(), 1);
    server.mark_subscriber(sub_reqs[0].0);

    let big_event = StageEvent::WallpaperLoaded {
        path: "x".repeat(16 * 1024),
        width: 3840,
        height: 2160,
    };
    let mut buffered = false;
    for _ in 0..64 {
        server.broadcast_event(&big_event);
        if server.client_fds().iter().any(|&(_, wants_out)| wants_out) {
            buffered = true;
            break;
        }
    }
    assert!(buffered, "expected kernel send buffer to fill and leave queued bytes");
    let before = server.client_poll_fds();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].1, libc::POLLIN | libc::POLLOUT);

    stalled.shutdown(Shutdown::Write).unwrap();
    assert!(server.read_pending_requests().is_empty());
    let after = server.client_poll_fds();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].1, libc::POLLOUT);

    let mut pfd = libc::pollfd {
        fd: after[0].0,
        events: after[0].1,
        revents: 0,
    };
    // SAFETY: `pfd.fd` is owned by `server` for the duration of this poll call.
    let rc = unsafe { libc::poll(&mut pfd, 1, 20) };
    assert_eq!(rc, 0, "stalled half-closed writer must sleep instead of spinning POLLIN");
}
