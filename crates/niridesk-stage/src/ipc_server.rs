//! Pure non-blocking Unix-domain NDJSON IPC server for `niridesk-stage`.
//!
//! # Responsibilities
//! - Safely binds a private `0600` Unix stream socket (refusing symlinks, non-socket files, and
//!   already-listening daemons; atomically staging + renaming to avoid world-readable windows).
//! - Runs strictly non-blocking (`O_NONBLOCK`) `std::os::unix::net::UnixListener` + client streams
//!   so `wayland_host.rs` polls them right inside its single `libc::poll()` loop with ZERO `tokio`
//!   threads and `~0.00%` idle CPU.
//! - Caps connected clients (`MAX_CLIENTS = 16`), incoming line size (`MAX_STAGE_IPC_LINE_BYTES =
//!   64 KiB`), and per-client outbound queues (`MAX_WRITE_BUF_BYTES = 256 KiB`).
//! - Unlinks its own socket file on [`Drop`] ONLY when `(dev, ino)` still matches the bound inode.
//!
//! # Non-Responsibilities
//! - Does NOT spawn background threads, initialize `tokio`, or execute Wayland/EGL commands.
//! - Does NOT fall back to `/tmp` (callers pass an explicit path or
//!   `niridesk_ipc::stage::resolve_default_stage_socket_path()`).
//!
//! # Safety & Invariants
//! - Uses `symlink_metadata` before inspecting/unlinking existing paths so symlink attacks cannot
//!   delete arbitrary user files.
//! - Slow or stalled subscriber clients whose outbound buffer exceeds `MAX_WRITE_BUF_BYTES` are
//!   disconnected cleanly instead of blocking the render loop.

use std::collections::VecDeque;
use std::fs::{self, DirBuilder};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use niridesk_ipc::stage::{MAX_STAGE_IPC_LINE_BYTES, StageEvent, StageRequest, StageResponse};

/// Hard cap on simultaneous connected IPC clients (command + event subscribers).
pub const MAX_CLIENTS: usize = 16;

/// Hard cap on queued outbound bytes per client before disconnecting a stalled reader.
const MAX_WRITE_BUF_BYTES: usize = 256 * 1024;

/// Bounded timeout when probing whether an existing socket path belongs to a live daemon.
const STALE_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

static BIND_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

struct ClientConn {
    id: usize,
    stream: UnixStream,
    read_buf: Vec<u8>,
    write_buf: VecDeque<u8>,
    subscribed: bool,
    discarding_oversized: bool,
    close_after_flush: bool,
}

impl ClientConn {
    fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    fn queue_bytes(&mut self, bytes: &[u8]) -> bool {
        if self.write_buf.len().saturating_add(bytes.len()) > MAX_WRITE_BUF_BYTES {
            return false;
        }
        self.write_buf.extend(bytes.iter().copied());
        true
    }

    fn flush_nonblocking(&mut self) -> io::Result<bool> {
        let mut scratch = [0u8; 4096];
        while !self.write_buf.is_empty() {
            let mut n = 0usize;
            for &b in self.write_buf.iter().take(scratch.len()) {
                scratch[n] = b;
                n += 1;
            }
            match self.stream.write(&scratch[..n]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "client closed IPC socket during write",
                    ));
                }
                Ok(written) => {
                    self.write_buf.drain(..written);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(self.write_buf.is_empty())
    }
}

/// Pure non-blocking NDJSON Unix-domain socket server integrated into `libc::poll()`.
pub struct StageIpcServer {
    socket_path: PathBuf,
    bound_inode: Option<(u64, u64)>,
    listener: UnixListener,
    clients: Vec<ClientConn>,
    next_client_id: usize,
}

impl StageIpcServer {
    /// Bind a private owner-only (`0600`) non-blocking Unix stream listener at `socket_path`.
    ///
    /// Refuses symlinks, regular files/directories, permission errors without unlinking, and any
    /// socket path where a live daemon is listening.
    pub fn bind(socket_path: PathBuf) -> Result<Self, String> {
        if socket_path.as_os_str().is_empty() {
            return Err("IPC socket path cannot be empty".to_string());
        }
        let parent = socket_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|err| {
                    format!(
                        "failed to create IPC socket directory '{}': {err}",
                        parent.display()
                    )
                })?;
        }

        inspect_and_clear_stale_socket(&socket_path)?;

        let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_path = parent.join(format!(".niridesk-stage-{}-{seq}.sock", std::process::id()));
        let _ = fs::remove_file(&stage_path);

        let listener = match UnixListener::bind(&stage_path) {
            Ok(l) => l,
            Err(err) => {
                let _ = fs::remove_file(&stage_path);
                return Err(format!(
                    "failed to bind staging IPC socket '{}': {err}",
                    stage_path.display()
                ));
            }
        };

        if let Err(err) = fs::set_permissions(&stage_path, fs::Permissions::from_mode(0o600)) {
            drop(listener);
            let _ = fs::remove_file(&stage_path);
            return Err(format!(
                "failed to restrict staging IPC socket '{}' to 0600: {err}",
                stage_path.display()
            ));
        }

        if let Err(err) = fs::rename(&stage_path, &socket_path) {
            drop(listener);
            let _ = fs::remove_file(&stage_path);
            return Err(format!(
                "failed to atomically move IPC socket '{}' -> '{}': {err}",
                stage_path.display(),
                socket_path.display()
            ));
        }

        if let Err(err) = listener.set_nonblocking(true) {
            drop(listener);
            let _ = fs::remove_file(&socket_path);
            return Err(format!("failed to set IPC listener non-blocking: {err}"));
        }

        let bound_inode = fs::symlink_metadata(&socket_path)
            .ok()
            .map(|m| (m.dev(), m.ino()));

        Ok(Self {
            socket_path,
            bound_inode,
            listener,
            clients: Vec::with_capacity(4),
            next_client_id: 1,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn listener_fd(&self) -> RawFd {
        self.listener.as_raw_fd()
    }

    /// Return `(fd, wants_pollout)` pairs for all currently connected clients.
    pub fn client_fds(&self) -> Vec<(RawFd, bool)> {
        self.clients
            .iter()
            .map(|c| (c.fd(), !c.write_buf.is_empty()))
            .collect()
    }

    /// Accept all queued incoming connections (enforcing [`MAX_CLIENTS`] and `O_NONBLOCK`).
    pub fn accept_pending(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    if self.clients.len() >= MAX_CLIENTS {
                        let mut stream = stream;
                        let err_line = serialize_response(&StageResponse::Error {
                            message: format!("server client limit ({MAX_CLIENTS}) reached"),
                        });
                        let _ = stream.set_nonblocking(true);
                        let _ = stream.write_all(err_line.as_bytes());
                        continue;
                    }
                    if let Err(err) = stream.set_nonblocking(true) {
                        tracing::warn!(%err, "failed to set accepted IPC client non-blocking");
                        continue;
                    }
                    let id = self.next_client_id;
                    self.next_client_id = self.next_client_id.wrapping_add(1).max(1);
                    self.clients.push(ClientConn {
                        id,
                        stream,
                        read_buf: Vec::with_capacity(512),
                        write_buf: VecDeque::new(),
                        subscribed: false,
                        discarding_oversized: false,
                        close_after_flush: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    tracing::warn!(%e, "IPC listener accept error");
                    break;
                }
            }
        }
    }

    /// Flush queued outbound writes across all clients and drop broken/stalled sockets.
    pub fn flush_pending_writes(&mut self) {
        let mut idx = 0;
        while idx < self.clients.len() {
            let result = self.clients[idx].flush_nonblocking();
            match result {
                Ok(empty) => {
                    if empty && self.clients[idx].close_after_flush {
                        self.clients.swap_remove(idx);
                    } else {
                        idx += 1;
                    }
                }
                Err(_) => {
                    self.clients.swap_remove(idx);
                }
            }
        }
    }

    /// Read all available non-blocking NDJSON request lines from connected clients.
    ///
    /// Oversized lines (`> MAX_STAGE_IPC_LINE_BYTES`) and malformed JSON lines receive an
    /// immediate [`StageResponse::Error`] reply without disconnecting healthy sibling clients.
    pub fn read_pending_requests(&mut self) -> Vec<(usize, StageRequest)> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        let mut drop_ids = Vec::new();

        for client in &mut self.clients {
            if client.close_after_flush {
                continue;
            }
            let mut eof = false;
            loop {
                match client.stream.read(&mut buf) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) => {
                        let mut slice = &buf[..n];
                        while !slice.is_empty() {
                            if client.discarding_oversized {
                                if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                                    client.discarding_oversized = false;
                                    slice = &slice[nl + 1..];
                                } else {
                                    break;
                                }
                            } else if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                                let part = &slice[..nl];
                                slice = &slice[nl + 1..];
                                if client.read_buf.len().saturating_add(part.len())
                                    > MAX_STAGE_IPC_LINE_BYTES
                                {
                                    client.read_buf.clear();
                                    let err = serialize_response(&StageResponse::Error {
                                        message: format!(
                                            "IPC line exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"
                                        ),
                                    });
                                    if !client.queue_bytes(err.as_bytes()) {
                                        eof = true;
                                        break;
                                    }
                                    continue;
                                }
                                client.read_buf.extend_from_slice(part);
                                let raw_line = std::mem::take(&mut client.read_buf);
                                let trimmed = trim_ascii_whitespace(&raw_line);
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match serde_json::from_slice::<StageRequest>(trimmed) {
                                    Ok(req) => out.push((client.id, req)),
                                    Err(err) => {
                                        let msg = serialize_response(&StageResponse::Error {
                                            message: format!("invalid JSON request: {err}"),
                                        });
                                        if !client.queue_bytes(msg.as_bytes()) {
                                            eof = true;
                                            break;
                                        }
                                    }
                                }
                            } else {
                                if client.read_buf.len().saturating_add(slice.len())
                                    > MAX_STAGE_IPC_LINE_BYTES
                                {
                                    client.read_buf.clear();
                                    client.discarding_oversized = true;
                                    let err = serialize_response(&StageResponse::Error {
                                        message: format!(
                                            "IPC line exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"
                                        ),
                                    });
                                    if !client.queue_bytes(err.as_bytes()) {
                                        eof = true;
                                    }
                                } else {
                                    client.read_buf.extend_from_slice(slice);
                                }
                                break;
                            }
                        }
                        if eof {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
            if eof {
                drop_ids.push(client.id);
            }
        }

        if !drop_ids.is_empty() {
            self.clients.retain(|c| !drop_ids.contains(&c.id));
        }
        self.flush_pending_writes();
        out
    }

    /// Queue a JSON-encoded [`StageResponse`] line to `client_id` and attempt an immediate flush.
    pub fn send_response(&mut self, client_id: usize, response: &StageResponse) {
        let encoded = serialize_response(response);
        let mut disconnect = false;
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == client_id)
            && (!client.queue_bytes(encoded.as_bytes()) || client.flush_nonblocking().is_err())
        {
            disconnect = true;
        }
        if disconnect {
            self.clients.retain(|c| c.id != client_id);
        }
    }

    /// Mark `client_id` as an event subscriber receiving future [`Self::broadcast_event`] messages.
    pub fn mark_subscriber(&mut self, client_id: usize) {
        if let Some(client) = self.clients.iter_mut().find(|c| c.id == client_id) {
            client.subscribed = true;
        }
    }

    /// Broadcast a [`StageEvent`] NDJSON line to all subscribed clients, pruning stalled readers.
    pub fn broadcast_event(&mut self, event: &StageEvent) {
        let Ok(mut line) = serde_json::to_string(event) else {
            return;
        };
        line.push('\n');
        let bytes = line.as_bytes();
        let mut idx = 0;
        while idx < self.clients.len() {
            if !self.clients[idx].subscribed {
                idx += 1;
                continue;
            }
            if !self.clients[idx].queue_bytes(bytes)
                || self.clients[idx].flush_nonblocking().is_err()
            {
                self.clients.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
    }

    /// Returns `true` if any connected client still has buffered outbound bytes waiting on `POLLOUT`.
    pub fn has_pending_writes(&self) -> bool {
        self.clients.iter().any(|c| !c.write_buf.is_empty())
    }
}

impl Drop for StageIpcServer {
    fn drop(&mut self) {
        if let Some((expected_dev, expected_ino)) = self.bound_inode
            && let Ok(meta) = fs::symlink_metadata(&self.socket_path)
            && meta.file_type().is_socket()
            && meta.dev() == expected_dev
            && meta.ino() == expected_ino
        {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

fn serialize_response(response: &StageResponse) -> String {
    let mut line = serde_json::to_string(response)
        .unwrap_or_else(|_| r#"{"type":"error","message":"serialization failed"}"#.to_string());
    line.push('\n');
    line
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}

fn inspect_and_clear_stale_socket(socket_path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(socket_path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(format!(
                "failed to stat existing IPC socket path '{}': {err}",
                socket_path.display()
            ));
        }
    };

    if meta.file_type().is_symlink() {
        return Err(format!(
            "refusing to bind or unlink symlink at socket path '{}'",
            socket_path.display()
        ));
    }
    if !meta.file_type().is_socket() {
        return Err(format!(
            "refusing to replace non-socket file at '{}'",
            socket_path.display()
        ));
    }

    // Probe whether a live daemon owns the socket before removing it.
    match UnixStream::connect(socket_path) {
        Ok(mut stream) => {
            let _ = stream.set_read_timeout(Some(STALE_PROBE_TIMEOUT));
            let _ = stream.set_write_timeout(Some(STALE_PROBE_TIMEOUT));
            let _ = stream.write_all(b"{\"type\":\"ping\"}\n");
            let mut resp = [0u8; 256];
            let _ = stream.read(&mut resp);
            Err(format!(
                "another niridesk-stage instance is already listening at '{}'",
                socket_path.display()
            ))
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            fs::remove_file(socket_path).map_err(|rm_err| {
                format!(
                    "failed to unlink stale IPC socket '{}': {rm_err}",
                    socket_path.display()
                )
            })
        }
        Err(err) => Err(format!(
            "cannot verify existing IPC socket '{}': {err}",
            socket_path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    use niridesk_ipc::stage::StageRole;

    use super::*;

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
        assert!(dup_err.contains("already listening"), "unexpected err: {dup_err}");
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
}
