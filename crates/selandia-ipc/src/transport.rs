//! Asynchronous Tokio Unix-domain socket client and multi-client server transport.
//!
//! Provides `IpcClient` (request-ID-correlated RPC and oneshot CLI helpers with bounded timeouts),
//! `IpcEventStream`, `bind_unix_listener`, `spawn_ipc_server`, and `spawn_ipc_server_with_shutdown`.
//! Does NOT own frame serialization (`framing.rs`) or RPC message enums (`protocol.rs`).
//! Safety invariants: creates sockets with `0o600` permissions inside `0o700` dirs, refuses to
//! overwrite non-socket files or active daemons, caps concurrency (`128`), and checks `(dev, ino)` on unlink.

use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, broadcast, watch};
use tokio::task::JoinHandle;

use crate::framing::{IpcError, WireCodec, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RpcRequestEnvelope, RpcResponseEnvelope,
};

const MAX_CONCURRENT_IPC_CLIENTS: usize = 128;
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(30);
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CLIENT_RPC_TIMEOUT: Duration = Duration::from_secs(5);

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

    /// Connect to `path` using an explicit `WireCodec` (`Bincode` or `Json`) with bounded timeout.
    pub async fn connect_with_codec(
        path: impl AsRef<Path>,
        codec: WireCodec,
    ) -> Result<Self, IpcError> {
        Self::connect_with_codec_timeout(path, codec, DEFAULT_CLIENT_RPC_TIMEOUT).await
    }

    /// Connect to `path` using an explicit `WireCodec` and custom connect timeout.
    pub async fn connect_with_codec_timeout(
        path: impl AsRef<Path>,
        codec: WireCodec,
        timeout: Duration,
    ) -> Result<Self, IpcError> {
        let stream = tokio::time::timeout(timeout, UnixStream::connect(path.as_ref()))
            .await
            .map_err(|_| {
                IpcError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "IPC socket connect timed out",
                ))
            })??;
        Ok(Self {
            stream,
            codec,
            next_id: AtomicU64::new(1),
        })
    }

    /// Send a single correlated `DaemonRequest` and await its `DaemonResponse` (5s bounded timeout).
    pub async fn call(&mut self, request: DaemonRequest) -> Result<DaemonResponse, IpcError> {
        self.call_with_timeout(request, DEFAULT_CLIENT_RPC_TIMEOUT)
            .await
    }

    /// Send a single correlated `DaemonRequest` and await its `DaemonResponse` within `timeout`.
    pub async fn call_with_timeout(
        &mut self,
        request: DaemonRequest,
        timeout: Duration,
    ) -> Result<DaemonResponse, IpcError> {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let envelope = RpcRequestEnvelope {
            request_id,
            request,
        };
        tokio::time::timeout(timeout, async {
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
        })
        .await
        .map_err(|_| {
            IpcError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC RPC read/write timed out",
            ))
        })?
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

    /// Convenience helper for single CLI invocations (`selandia-ctl`) bounded by 5s timeout.
    pub async fn send_oneshot(
        path: impl AsRef<Path>,
        request: DaemonRequest,
    ) -> Result<DaemonResponse, IpcError> {
        Self::send_oneshot_with_timeout(path, request, DEFAULT_CLIENT_RPC_TIMEOUT).await
    }

    /// Convenience helper for single CLI invocations bounded by an explicit total `timeout`.
    pub async fn send_oneshot_with_timeout(
        path: impl AsRef<Path>,
        request: DaemonRequest,
        timeout: Duration,
    ) -> Result<DaemonResponse, IpcError> {
        tokio::time::timeout(timeout, async {
            let mut client = Self::connect_with_codec_timeout(path, WireCodec::Bincode, timeout)
                .await?;
            client.call_with_timeout(request, timeout).await
        })
        .await
        .map_err(|_| {
            IpcError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC oneshot RPC timed out",
            ))
        })?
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
/// safely removing any stale leftover socket file only when `connect` gets `ConnectionRefused`.
pub async fn bind_unix_listener(path: impl AsRef<Path>) -> Result<UnixListener, IpcError> {
    let path = path.as_ref().to_path_buf();
    if let Some(parent) = path.parent().map(Path::to_path_buf)
        && !parent.as_os_str().is_empty()
    {
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&parent)
        })
        .await
        .map_err(|e| IpcError::Io(io::Error::other(e.to_string())))??;
    }

    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) => {
            if meta.file_type().is_socket() {
                match UnixStream::connect(&path).await {
                    Ok(_) => {
                        return Err(IpcError::Io(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!(
                                "active Selandia IPC daemon already listening on {}",
                                path.display()
                            ),
                        )));
                    }
                    Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => {
                        if let Err(rm_err) = tokio::fs::remove_file(&path).await
                            && rm_err.kind() != io::ErrorKind::NotFound
                        {
                            return Err(IpcError::Io(rm_err));
                        }
                    }
                    Err(err) => {
                        return Err(IpcError::Io(err));
                    }
                }
            } else {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to overwrite non-socket file at {}", path.display()),
                )));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(IpcError::Io(err)),
    }

    let listener = UnixListener::bind(&path)?;
    tokio::fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).await?;
    Ok(listener)
}

/// Managed handle returned by [`spawn_ipc_server_with_shutdown`] supporting clean
/// cancellation of accept + subscriber loops and inode-verified socket file cleanup.
pub struct IpcServerHandle {
    shutdown_tx: watch::Sender<bool>,
    join: Option<JoinHandle<()>>,
    owned_socket: Option<(PathBuf, u64, u64)>,
}

impl IpcServerHandle {
    fn unlink_if_owned(&mut self) {
        let Some((path, expected_dev, expected_ino)) = self.owned_socket.take() else {
            return;
        };
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_socket()
            && meta.dev() == expected_dev
            && meta.ino() == expected_ino
        {
            let _ = fs::remove_file(&path);
        }
    }

    /// Signal the server + active client tasks to stop, remove the owned socket path, and await exit.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        self.unlink_if_owned();
        if let Some(join) = self.join.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        self.unlink_if_owned();
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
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
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    spawn_ipc_server_loop(listener, event_tx, handler, shutdown_rx)
}

/// Spawn a managed IPC server returning an [`IpcServerHandle`] that gracefully cancels active
/// connections and unlinks `socket_path` on shutdown only if its `(dev, ino)` still matches.
pub fn spawn_ipc_server_with_shutdown<H, Fut>(
    listener: UnixListener,
    socket_path: Option<&Path>,
    event_tx: broadcast::Sender<DaemonEvent>,
    handler: H,
) -> IpcServerHandle
where
    H: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DaemonResponse> + Send + 'static,
{
    let owned_socket = socket_path.and_then(|p| {
        let meta = fs::symlink_metadata(p).ok()?;
        meta.file_type()
            .is_socket()
            .then(|| (p.to_path_buf(), meta.dev(), meta.ino()))
    });
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let join = spawn_ipc_server_loop(listener, event_tx, handler, shutdown_rx);
    IpcServerHandle {
        shutdown_tx,
        join: Some(join),
        owned_socket,
    }
}

fn spawn_ipc_server_loop<H, Fut>(
    listener: UnixListener,
    event_tx: broadcast::Sender<DaemonEvent>,
    handler: H,
    shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()>
where
    H: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DaemonResponse> + Send + 'static,
{
    spawn_ipc_server_loop_with_limits(
        listener,
        event_tx,
        handler,
        shutdown_rx,
        MAX_CONCURRENT_IPC_CLIENTS,
        IPC_READ_TIMEOUT,
        IPC_WRITE_TIMEOUT,
    )
}

pub(crate) fn spawn_ipc_server_loop_with_limits<H, Fut>(
    listener: UnixListener,
    event_tx: broadcast::Sender<DaemonEvent>,
    handler: H,
    mut shutdown_rx: watch::Receiver<bool>,
    max_clients: usize,
    read_timeout: Duration,
    write_timeout: Duration,
) -> JoinHandle<()>
where
    H: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DaemonResponse> + Send + 'static,
{
    let handler = Arc::new(handler);
    let conn_limit = Arc::new(Semaphore::new(max_clients.max(1)));
    tokio::spawn(async move {
        let mut active_clients: Vec<JoinHandle<()>> = Vec::new();
        loop {
            active_clients.retain(|h| !h.is_finished());
            let accepted = tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => break,
                res = listener.accept() => res,
            };
            let (mut stream, _) = match accepted {
                Ok(conn) => conn,
                Err(err) => {
                    tracing::warn!("IPC accept error: {err}");
                    break;
                }
            };
            let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
                tracing::warn!(
                    limit = max_clients,
                    "IPC server at max concurrent client cap; dropping excess connection"
                );
                drop(stream);
                continue;
            };
            let handler = Arc::clone(&handler);
            let event_tx = event_tx.clone();
            let mut client_shutdown = shutdown_rx.clone();
            let client_task = tokio::spawn(async move {
                let _permit = permit;
                loop {
                    let frame_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut client_shutdown) => break,
                        res = tokio::time::timeout(
                            read_timeout,
                            read_frame::<_, RpcRequestEnvelope>(&mut stream),
                        ) => res,
                    };
                    let (envelope, codec) = match frame_res {
                        Ok(Ok(Some(pair))) => pair,
                        Ok(Ok(None)) => break,
                        Ok(Err(err)) => {
                            tracing::warn!(error = %err, "IPC client frame decode error");
                            let err_reply = RpcResponseEnvelope {
                                request_id: 0,
                                response: DaemonResponse::Error {
                                    code: ErrorCode::InvalidArgument,
                                    message: err.to_string(),
                                },
                            };
                            let _ = tokio::time::timeout(
                                write_timeout,
                                write_frame(&mut stream, WireCodec::Json, &err_reply),
                            )
                            .await;
                            break;
                        }
                        Err(_) => {
                            tracing::debug!("IPC client connection idle read timeout");
                            break;
                        }
                    };

                    if matches!(envelope.request, DaemonRequest::SubscribeEvents) {
                        let mut event_rx = event_tx.subscribe();
                        let ack = RpcResponseEnvelope {
                            request_id: envelope.request_id,
                            response: DaemonResponse::Subscribed,
                        };
                        if !matches!(
                            tokio::time::timeout(
                                write_timeout,
                                write_frame(&mut stream, codec, &ack),
                            )
                            .await,
                            Ok(Ok(()))
                        ) {
                            return;
                        }
                        loop {
                            let recv_res = tokio::select! {
                                biased;
                                _ = wait_for_shutdown(&mut client_shutdown) => return,
                                res = event_rx.recv() => res,
                            };
                            match recv_res {
                                Ok(event) => {
                                    if !matches!(
                                        tokio::time::timeout(
                                            write_timeout,
                                            write_frame(&mut stream, codec, &event),
                                        )
                                        .await,
                                        Ok(Ok(()))
                                    ) {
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
                        let response = tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut client_shutdown) => return,
                            resp = handler(envelope.request) => resp,
                        };
                        let reply = RpcResponseEnvelope {
                            request_id: envelope.request_id,
                            response,
                        };
                        if !matches!(
                            tokio::time::timeout(
                                write_timeout,
                                write_frame(&mut stream, codec, &reply),
                            )
                            .await,
                            Ok(Ok(()))
                        ) {
                            return;
                        }
                    }
                }
            });
            active_clients.push(client_task);
        }
        let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        for mut client in active_clients {
            if client.is_finished() {
                continue;
            }
            if tokio::time::timeout_at(drain_deadline, &mut client)
                .await
                .is_err()
            {
                client.abort();
            }
        }
    })
}
