//! Async Unix-domain NDJSON server listener, bounded framing helpers, and per-client handler
//! for `niridesk-wallpaperd`.
//!
//! Enforces `0o600` private socket creation (staged inside a `0o700` sibling directory when the
//! parent is shared), symlink/UID/inode checks, connection caps, and read/write timeouts.

use crate::PrivateListener;
use niridesk_fs::sockets::{BindPolicy, BoundSocket, bind_owner_socket};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;

use super::paths_and_types::{
    IncomingIpcCommand, IpcError, IpcRequest, IpcResponse, MAX_IPC_LINE_BYTES, WallpaperEvent,
};

/// Maximum simultaneous connected IPC clients (command + subscriber) to prevent unbounded task growth.
const MAX_CONCURRENT_IPC_CLIENTS: usize = 32;

/// Per-request read timeout for non-subscribed IPC connections so idle/stalled clients release slots.
const IPC_CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Write timeout so a slow/stalled reader cannot wedge IPC handlers or subscriber tasks.
const IPC_CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Preserve wallpaper-specific errors while sharing the listener with Shell and Stage.
pub(super) fn bind_with_policy(path: &Path, policy: BindPolicy) -> Result<BoundSocket, IpcError> {
    match bind_owner_socket(path, policy, |_| {}) {
        Ok(bound) => Ok(bound),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            Err(IpcError::AlreadyRunning(path.to_owned()))
        }
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) =>
        {
            Err(IpcError::RefusedSymlink(path.to_owned()))
        }
        Err(e) => Err(IpcError::Io(e)),
    }
}

/// Keep blocking directory operations off the Tokio reactor.
pub async fn bind_private_socket(socket_path: &Path) -> Result<PrivateListener, IpcError> {
    bind_async(socket_path, BindPolicy::RecoverStale).await
}

/// Diagnostic peers use freshly allocated names. Even a stale listener
/// under that name belongs to another owner and must survive this probe.
pub async fn bind_new_private_socket(socket_path: &Path) -> Result<PrivateListener, IpcError> {
    bind_async(socket_path, BindPolicy::CreateNew).await
}

async fn bind_async(socket_path: &Path, policy: BindPolicy) -> Result<PrivateListener, IpcError> {
    let path = socket_path.to_owned();
    let listener = tokio::task::spawn_blocking(move || bind_with_policy(&path, policy))
        .await
        .map_err(io::Error::other)??;
    Ok(PrivateListener::from_bound(listener)?)
}

/// The daemon creates this pipe with O_NONBLOCK. Holding the write end
/// prevents an outstanding task from writing to a recycled descriptor. If
/// the pipe is full there is already a pending wakeup for the event loop.
fn trigger_wakeup_fd(fd: Option<&fs::File>) {
    if let Some(mut writer) = fd {
        let _ = writer.write(&[1]);
    }
}

/// The server has a dedicated watch sender. Its disappearance also ends
/// the session. A bare changed() loop would spin forever on RecvError.
async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|value| *value).await;
}

/// Run the NDJSON Unix socket accept loop until `shutdown_rx` signals `true`.
/// Enforces a hard cap of `MAX_CONCURRENT_IPC_CLIENTS` simultaneous connections and removes the
/// socket path on exit only if its `(dev, ino)` still matches the bound socket.
pub async fn run_ipc_server(
    listener: PrivateListener,
    socket_path: PathBuf,
    cmd_tx: mpsc::Sender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<Arc<fs::File>>,
) {
    let (listener, cleanup) = listener.split(Some(&socket_path));
    let mut clients = JoinSet::new();
    let owner = niridesk_fs::effective_uid();
    let client_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_IPC_CLIENTS));

    loop {
        while clients.try_join_next().is_some() {}
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        if !stream.peer_cred().is_ok_and(|cred| cred.uid() == owner) {
                            tracing::warn!("rejected wallpaper client without matching credentials");
                            continue;
                        }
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
                        let wakeup_fd = wakeup_fd.clone();
                        clients.spawn(async move {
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

    if let Some(owned) = cleanup {
        let _ = tokio::task::spawn_blocking(move || drop(owned)).await;
    }
    // Give subscribers a brief chance to receive ShuttingDown. JoinSet
    // then aborts blocked writers and pending requests on all exit paths.
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        while clients.join_next().await.is_some() {}
    })
    .await;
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
    if bytes.len() > MAX_IPC_LINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oversized wallpaper IPC frame",
        ));
    }
    tokio::time::timeout(IPC_CLIENT_WRITE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC write timed out"))?
}

async fn handle_ipc_connection(
    stream: UnixStream,
    cmd_tx: mpsc::Sender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<Arc<fs::File>>,
) {
    let caller = crate::renderer::RendererPeer::accepted(&stream).ok();
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(512);

    loop {
        let packet = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
            packet = tokio::time::timeout(
                IPC_CLIENT_READ_TIMEOUT,
                read_bounded_line(&mut reader, &mut line_buf),
            ) => packet,
        };
        let line = match packet {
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
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_rx) => {
                            let _ = write_ndjson(&mut writer, &WallpaperEvent::ShuttingDown).await;
                            return;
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
                let managed = matches!(&other, IpcRequest::Managed { request } if request.expected().is_some());
                let (reply_tx, reply_rx) = oneshot::channel();
                // Limit pending work even when the render loop is waiting on
                // a decoder. Failed requests must never be enqueued for later.
                if let Err(err) = cmd_tx.try_send(IncomingIpcCommand {
                    request: other,
                    caller: caller.clone(),
                    reply_tx,
                }) {
                    let message = match err {
                        mpsc::error::TrySendError::Full(_) => "daemon event loop busy",
                        mpsc::error::TrySendError::Closed(_) => "daemon event loop unavailable",
                    };
                    let _ = write_ndjson(
                        &mut writer,
                        &IpcResponse::Error {
                            message: message.to_owned(),
                        },
                    )
                    .await;
                    return;
                }
                trigger_wakeup_fd(wakeup_fd.as_deref());

                // Managed mutations have one full-duplex exchange per
                // connection. Cancellation must close the reply channel
                // while a command is still queued on the Wayland thread.
                // Legacy NDJSON clients retain their pipelining semantics.
                let reply = tokio::select! {
                    biased;
                    _ = reader.fill_buf(), if managed => return,
                    reply = tokio::time::timeout(Duration::from_secs(5), reply_rx) => reply,
                };
                let resp = match reply {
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
