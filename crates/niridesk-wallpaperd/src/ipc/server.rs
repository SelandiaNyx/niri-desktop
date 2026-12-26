//! Async Unix-domain NDJSON server listener, bounded framing helpers, and per-client handler
//! for `niridesk-wallpaperd`.
//!
//! Enforces `0o600` private socket creation (staged inside a `0o700` sibling directory when the
//! parent is shared), symlink/UID/inode checks, connection caps, and read/write timeouts.

use std::ffi::CString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};

use super::paths_and_types::{
    BIND_STAGE_SEQ, IncomingIpcCommand, IpcError, IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES,
    WallpaperEvent, current_uid,
};

/// Maximum simultaneous connected IPC clients (command + subscriber) to prevent unbounded task growth.
const MAX_CONCURRENT_IPC_CLIENTS: usize = 32;

/// Per-request read timeout for non-subscribed IPC connections so idle/stalled clients release slots.
const IPC_CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Write timeout so a slow/stalled reader cannot wedge IPC handlers or subscriber tasks.
const IPC_CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout when probing whether an existing socket path belongs to a live daemon.
const STALE_SOCKET_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// Atomically move `src` to `dst` only if `dst` does not exist (refusing to overwrite any
/// raced-in regular file, symlink, dangling symlink, FIFO, or replacement socket).
#[cfg(target_os = "linux")]
fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "source path contains NUL"))?;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination path contains NUL",
        )
    })?;
    // SAFETY: `src_c` and `dst_c` are valid NUL-terminated C strings passed to `renameat2` with
    // `AT_FDCWD` and `RENAME_NOREPLACE`; the kernel does not retain either pointer after return.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            src_c.as_ptr(),
            libc::AT_FDCWD,
            dst_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Bind a `0o600` socket inside a private `0o700` sibling directory and atomically publish it to
/// `socket_path` via `renameat2(RENAME_NOREPLACE)` so no concurrent file/symlink race can be
/// clobbered and no local user can connect between `bind()` and `chmod(0600)`.
pub(super) fn publish_staged_socket(
    parent: &Path,
    socket_path: &Path,
) -> Result<UnixListener, IpcError> {
    let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = parent.join(format!(
        ".niridesk-wp-bind-{}-{seq}",
        std::process::id()
    ));
    DirBuilder::new().mode(0o700).create(&stage_dir)?;
    let staged_sock = stage_dir.join("s");
    let res = (|| -> Result<UnixListener, IpcError> {
        let listener = UnixListener::bind(&staged_sock)?;
        fs::set_permissions(&staged_sock, fs::Permissions::from_mode(0o600))?;
        match rename_noreplace(&staged_sock, socket_path) {
            Ok(()) => Ok(listener),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if fs::symlink_metadata(socket_path)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    Err(IpcError::RefusedSymlink(socket_path.to_path_buf()))
                } else {
                    Err(IpcError::Io(err))
                }
            }
            Err(err) => Err(IpcError::Io(err)),
        }
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    res
}

/// Prepare and bind a private (`0o600`) Unix socket listener without a permission race:
/// - creates missing parent directories with `0o700`,
/// - refuses symlinks, non-socket files, and sockets owned by another UID,
/// - only unlinks a stale socket when `connect` returns `ConnectionRefused`/`NotFound`
///   (never on transient timeout under load),
/// - stages the bind inside a `0o700` sibling directory and atomically renames into place if the
///   target parent directory is group/world-accessible (zero `umask` mutation, zero race window).
pub async fn bind_private_socket(socket_path: &Path) -> Result<UnixListener, IpcError> {
    let uid = current_uid();
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }

    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() {
            return Err(IpcError::RefusedSymlink(socket_path.to_path_buf()));
        }
        if !meta.file_type().is_socket() {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to unlink non-socket path {}",
                    socket_path.display()
                ),
            )));
        }
        if meta.uid() != uid {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to unlink socket owned by another UID at {}",
                    socket_path.display()
                ),
            )));
        }
        // Probe if a live daemon is listening; ONLY treat `ConnectionRefused`/`NotFound` as stale.
        match tokio::time::timeout(STALE_SOCKET_PROBE_TIMEOUT, UnixStream::connect(socket_path))
            .await
        {
            Ok(Ok(_)) | Err(_) => {
                return Err(IpcError::AlreadyRunning(socket_path.to_path_buf()));
            }
            Ok(Err(err))
                if err.kind() == io::ErrorKind::ConnectionRefused
                    || err.kind() == io::ErrorKind::NotFound =>
            {
                fs::remove_file(socket_path)?;
            }
            Ok(Err(err)) => return Err(IpcError::Io(err)),
        }
    }

    let parent_meta = fs::metadata(parent)?;
    let parent_is_private = parent_meta.uid() == uid && (parent_meta.mode() & 0o077) == 0;
    if parent_is_private {
        let listener = UnixListener::bind(socket_path)?;
        fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
        return Ok(listener);
    }

    // Shared parent dir (e.g., explicit `--socket /tmp/custom.sock`): bind inside a private
    // `0o700` sibling directory, set `0o600`, then atomically publish via `RENAME_NOREPLACE`.
    publish_staged_socket(parent, socket_path)
}

/// Remove `socket_path` on shutdown only if it still refers to the exact `(dev, ino)` socket
/// inode we bound at startup (prevents deleting a replacement daemon's socket).
fn remove_owned_socket_if_matching(socket_path: &Path, expected_id: Option<(u64, u64)>) {
    let Some((exp_dev, exp_ino)) = expected_id else {
        return;
    };
    if let Ok(meta) = fs::symlink_metadata(socket_path)
        && meta.file_type().is_socket()
        && meta.dev() == exp_dev
        && meta.ino() == exp_ino
    {
        let _ = fs::remove_file(socket_path);
    }
}

/// Wake a `poll(2)`-driven daemon loop by writing a single non-blocking byte to a pipe fd.
fn trigger_wakeup_fd(fd: Option<RawFd>) {
    if let Some(raw_fd) = fd {
        let byte = [1_u8];
        // SAFETY: Writing 1 byte to a non-blocking pipe owned by the daemon lifecycle.
        unsafe {
            let _ = libc::write(raw_fd, byte.as_ptr().cast::<libc::c_void>(), 1);
        }
    }
}

/// Run the NDJSON Unix socket accept loop until `shutdown_rx` signals `true`.
/// Enforces a hard cap of `MAX_CONCURRENT_IPC_CLIENTS` simultaneous connections and removes the
/// socket path on exit only if its `(dev, ino)` still matches the bound socket.
pub async fn run_ipc_server(
    listener: UnixListener,
    socket_path: PathBuf,
    cmd_tx: mpsc::UnboundedSender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<RawFd>,
) {
    let bound_id = fs::symlink_metadata(&socket_path)
        .ok()
        .filter(|m| m.file_type().is_socket())
        .map(|m| (m.dev(), m.ino()));
    let client_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_IPC_CLIENTS));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let Ok(permit) = Arc::clone(&client_slots).try_acquire_owned() else {
                            tracing::warn!(
                                cap = MAX_CONCURRENT_IPC_CLIENTS,
                                "rejecting excess wallpaperd IPC client connection"
                            );
                            drop(stream);
                            continue;
                        };
                        let cmd_tx = cmd_tx.clone();
                        let event_tx = event_tx.clone();
                        let conn_shutdown = shutdown_rx.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            handle_ipc_connection(
                                stream,
                                cmd_tx,
                                event_tx,
                                conn_shutdown,
                                wakeup_fd,
                            )
                            .await;
                        });
                    }
                    Err(err) => {
                        tracing::warn!("wallpaperd IPC accept error: {err}");
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        }
    }

    remove_owned_socket_if_matching(&socket_path, bound_id);
}

pub(super) async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<Option<String>, IpcError> {
    buf.clear();
    let mut total = 0_usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if total == 0 {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > MAX_IPC_LINE_BYTES {
                return Err(IpcError::LineTooLong);
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        }
        let len = available.len();
        if total + len > MAX_IPC_LINE_BYTES {
            return Err(IpcError::LineTooLong);
        }
        buf.extend_from_slice(available);
        total += len;
        reader.consume(len);
    }

    let text = std::str::from_utf8(buf)
        .map_err(|err| {
            IpcError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("IPC frame contains invalid UTF-8: {err}"),
            ))
        })?
        .trim()
        .to_string();
    Ok(Some(text))
}

pub(super) async fn write_ndjson<W: AsyncWriteExt + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    bytes.push(b'\n');
    tokio::time::timeout(IPC_CLIENT_WRITE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC write timed out"))?
}

async fn handle_ipc_connection(
    stream: UnixStream,
    cmd_tx: mpsc::UnboundedSender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<RawFd>,
) {
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(512);

    loop {
        let line = match tokio::time::timeout(
            IPC_CLIENT_READ_TIMEOUT,
            read_bounded_line(&mut reader, &mut line_buf),
        )
        .await
        {
            Ok(Ok(Some(line))) if line.is_empty() => continue,
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => return,
            Ok(Err(err)) => {
                let _ = write_ndjson(
                    &mut writer,
                    &IpcResponse::Error {
                        message: err.to_string(),
                    },
                )
                .await;
                return;
            }
            Err(_) => {
                let _ = write_ndjson(
                    &mut writer,
                    &IpcResponse::Error {
                        message: "IPC client read timed out".to_string(),
                    },
                )
                .await;
                return;
            }
        };

        let request: IpcRequest = match serde_json::from_str(&line) {
            Ok(req) => req,
            Err(err) => {
                let _ = write_ndjson(
                    &mut writer,
                    &IpcResponse::Error {
                        message: format!("invalid NDJSON request: {err}"),
                    },
                )
                .await;
                continue;
            }
        };

        match request {
            IpcRequest::Subscribe => {
                // Subscribe BEFORE sending ack so zero events can race past the subscriber.
                let mut rx = event_tx.subscribe();
                if write_ndjson(&mut writer, &IpcResponse::Subscribed)
                    .await
                    .is_err()
                {
                    return;
                }
                loop {
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                let _ = write_ndjson(&mut writer, &WallpaperEvent::ShuttingDown).await;
                                return;
                            }
                        }
                        recv = rx.recv() => {
                            match recv {
                                Ok(event) => {
                                    let is_shutdown = matches!(event, WallpaperEvent::ShuttingDown);
                                    if write_ndjson(&mut writer, &event).await.is_err() || is_shutdown {
                                        return;
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                    tracing::warn!("wallpaperd subscriber lagged by {skipped} events");
                                }
                                Err(broadcast::error::RecvError::Closed) => return,
                            }
                        }
                    }
                }
            }
            IpcRequest::Ping => {
                let resp = IpcResponse::Pong {
                    pid: std::process::id(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                };
                if write_ndjson(&mut writer, &resp).await.is_err() {
                    return;
                }
            }
            other => {
                let (reply_tx, reply_rx) = oneshot::channel();
                if cmd_tx
                    .send(IncomingIpcCommand {
                        request: other,
                        reply_tx,
                    })
                    .is_err()
                {
                    let _ = write_ndjson(
                        &mut writer,
                        &IpcResponse::Error {
                            message: "daemon event loop unavailable".to_string(),
                        },
                    )
                    .await;
                    return;
                }
                trigger_wakeup_fd(wakeup_fd);

                let resp = match tokio::time::timeout(Duration::from_secs(5), reply_rx).await {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(_)) => IpcResponse::Error {
                        message: "daemon dropped reply channel".to_string(),
                    },
                    Err(_) => IpcResponse::Error {
                        message: "daemon timed out processing request".to_string(),
                    },
                };
                if write_ndjson(&mut writer, &resp).await.is_err() {
                    return;
                }
            }
        }
    }
}
