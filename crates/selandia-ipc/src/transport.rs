use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::framing::{IpcError, WireCodec, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, RpcRequestEnvelope, RpcResponseEnvelope,
};

/// Persistent async RPC client over `$XDG_RUNTIME_DIR/selandia-shell.sock`.
pub struct IpcClient {
    stream: UnixStream,
    codec: WireCodec,
    next_id: AtomicU64,
}

impl IpcClient {
    /// Connect to `path` using the default fast `WireCodec::Bincode` framing.
    pub async fn connect(path: impl AsRef<Path>) -> Result<Self, IpcError> {
        Self::connect_with_codec(path, WireCodec::Bincode).await
    }

    /// Connect to `path` using an explicit `WireCodec` (`Bincode` or `Json`).
    pub async fn connect_with_codec(
        path: impl AsRef<Path>,
        codec: WireCodec,
    ) -> Result<Self, IpcError> {
        let stream = UnixStream::connect(path.as_ref()).await?;
        Ok(Self {
            stream,
            codec,
            next_id: AtomicU64::new(1),
        })
    }

    /// Send a single correlated `DaemonRequest` and await its `DaemonResponse`.
    pub async fn call(&mut self, request: DaemonRequest) -> Result<DaemonResponse, IpcError> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let envelope = RpcRequestEnvelope {
            request_id,
            request,
        };
        write_frame(&mut self.stream, self.codec, &envelope).await?;
        let (reply, _reply_codec): (RpcResponseEnvelope, WireCodec) =
            read_frame(&mut self.stream)
                .await?
                .ok_or(IpcError::UnexpectedEof)?;
        if reply.request_id != request_id {
            return Err(IpcError::RequestIdMismatch {
                expected: request_id,
                actual: reply.request_id,
            });
        }
        Ok(reply.response)
    }

    /// Upgrade this client connection into a continuous `DaemonEvent` push stream.
    pub async fn subscribe_events(mut self) -> Result<IpcEventStream, IpcError> {
        let response = self.call(DaemonRequest::SubscribeEvents).await?;
        match response {
            DaemonResponse::Subscribed => Ok(IpcEventStream {
                stream: self.stream,
            }),
            DaemonResponse::Error { message, .. } => {
                Err(IpcError::Io(io::Error::other(message)))
            }
            other => Err(IpcError::Io(io::Error::other(format!(
                "unexpected subscribe response: {other:?}"
            )))),
        }
    }

    /// Convenience helper for single CLI invocations (`selandia-ctl`).
    pub async fn send_oneshot(
        path: impl AsRef<Path>,
        request: DaemonRequest,
    ) -> Result<DaemonResponse, IpcError> {
        let mut client = Self::connect(path).await?;
        client.call(request).await
    }
}

/// Stream of `DaemonEvent` frames pushed by `selandia-shell`.
pub struct IpcEventStream {
    stream: UnixStream,
}

impl IpcEventStream {
    /// Await the next pushed `DaemonEvent`, or `Ok(None)` if the daemon closed the socket.
    pub async fn next_event(&mut self) -> Result<Option<DaemonEvent>, IpcError> {
        Ok(read_frame::<_, DaemonEvent>(&mut self.stream)
            .await?
            .map(|(ev, _)| ev))
    }
}

/// Bind a Unix domain socket at `path` with `0o600` owner-only permissions,
/// safely removing any stale leftover socket file if no daemon is listening on it.
pub async fn bind_unix_listener(path: impl AsRef<Path>) -> Result<UnixListener, IpcError> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            match UnixStream::connect(path).await {
                Ok(_) => {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("active Selandia IPC daemon already listening on {}", path.display()),
                    )));
                }
                Err(_) => {
                    let _ = fs::remove_file(path);
                }
            }
        } else {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("refusing to overwrite non-socket file at {}", path.display()),
            )));
        }
    }

    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Spawn an asynchronous multi-client IPC server task handling both request/response RPC
/// and `SubscribeEvents` push streams, replying in each client's chosen `WireCodec`.
pub fn spawn_ipc_server<H, Fut>(
    listener: UnixListener,
    event_tx: broadcast::Sender<DaemonEvent>,
    handler: H,
) -> JoinHandle<()>
where
    H: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DaemonResponse> + Send + 'static,
{
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = match listener.accept().await {
                Ok(conn) => conn,
                Err(err) => {
                    tracing::warn!("IPC accept error: {err}");
                    break;
                }
            };
            let handler = Arc::clone(&handler);
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                while let Ok(Some((envelope, codec))) =
                    read_frame::<_, RpcRequestEnvelope>(&mut stream).await
                {
                    if matches!(envelope.request, DaemonRequest::SubscribeEvents) {
                        let mut event_rx = event_tx.subscribe();
                        let ack = RpcResponseEnvelope {
                            request_id: envelope.request_id,
                            response: DaemonResponse::Subscribed,
                        };
                        if write_frame(&mut stream, codec, &ack).await.is_err() {
                            return;
                        }
                        loop {
                            match event_rx.recv().await {
                                Ok(event) => {
                                    if write_frame(&mut stream, codec, &event).await.is_err() {
                                        return;
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                    tracing::debug!("IPC event subscriber lagged by {skipped} events");
                                }
                                Err(broadcast::error::RecvError::Closed) => return,
                            }
                        }
                    } else {
                        let response = handler(envelope.request).await;
                        let reply = RpcResponseEnvelope {
                            request_id: envelope.request_id,
                            response,
                        };
                        if write_frame(&mut stream, codec, &reply).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    })
}
