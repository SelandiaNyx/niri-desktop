//! Bounded multi-client Tokio Unix-domain socket IPC server and managed shutdown handle.
//!
//! Provides `IpcServerHandle`, `spawn_ipc_server`, `spawn_ipc_server_with_shutdown`, and the
//! crate-internal `spawn_ipc_server_loop_with_limits` test hook for slow-client DoS isolation.
//! Does NOT own client connections (`client.rs`), listener binding (`listener.rs`), wire frame
//! encoding (`crate::framing`), or RPC message definitions (`crate::protocol`).
//! Safety invariants: caps concurrent clients (`128` by default) via a `Semaphore`, enforces
//! per-read/per-write timeouts, handles `RecvError::Lagged` without dropping subscribers, and
//! unlinks the socket path on shutdown/drop only when its `(dev, ino)` still matches ownership.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::listener::{PrivateListener, SocketCleanup};
use tokio::sync::{Semaphore, broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::current_uid;
use crate::framing::{WireCodec, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RpcRequestEnvelope, RpcResponseEnvelope,
};

const MAX_CONCURRENT_IPC_CLIENTS: usize = 128;
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(30);
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Managed handle returned by [`spawn_ipc_server_with_shutdown`] supporting clean
/// cancellation of accept + subscriber loops and inode-verified socket file cleanup.
pub struct IpcServerHandle {
    shutdown_tx: watch::Sender<bool>,
    join: Option<JoinHandle<()>>,
    owned_socket: Option<SocketCleanup>,
}

impl IpcServerHandle {
    /// Signal the server + active client tasks to stop, remove the owned socket path, and await exit.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(owned) = self.owned_socket.take() {
            let _ = tokio::task::spawn_blocking(move || drop(owned)).await;
        }
        if let Some(join) = self.join.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        drop(self.owned_socket.take());
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}

pub(super) async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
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
    listener: impl Into<PrivateListener>,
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
    listener: impl Into<PrivateListener>,
    socket_path: Option<&Path>,
    event_tx: broadcast::Sender<DaemonEvent>,
    handler: H,
) -> IpcServerHandle
where
    H: Fn(DaemonRequest) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = DaemonResponse> + Send + 'static,
{
    let (listener, owned_socket) = listener.into().split(socket_path);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let join = spawn_ipc_server_loop(listener, event_tx, handler, shutdown_rx);
    IpcServerHandle {
        shutdown_tx,
        join: Some(join),
        owned_socket,
    }
}

fn spawn_ipc_server_loop<H, Fut>(
    listener: impl Into<PrivateListener>,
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
    listener: impl Into<PrivateListener>,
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
    let listener = listener.into().into_inner();
    let handler = Arc::new(handler);
    let conn_limit = Arc::new(Semaphore::new(max_clients.max(1)));
    let own_uid = current_uid();
    tokio::spawn(async move {
        // Dropping the accept task must cancel every outstanding RPC, including
        // a handler waiting indefinitely when the unmanaged server is aborted.
        let mut active_clients = JoinSet::new();
        loop {
            while active_clients.try_join_next().is_some() {}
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
            match stream.peer_cred() {
                Ok(cred) if cred.uid() == own_uid => {}
                Ok(cred) => {
                    tracing::warn!(
                        peer_uid = cred.uid(),
                        expected_uid = own_uid,
                        "rejecting IPC client connection from unauthorized UID"
                    );
                    drop(stream);
                    continue;
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "failed to verify IPC client peer credentials; dropping connection"
                    );
                    drop(stream);
                    continue;
                }
            }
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
            active_clients.spawn(async move {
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
                                    tracing::debug!(
                                        "IPC event subscriber lagged by {skipped} events"
                                    );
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
        }
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            while active_clients.join_next().await.is_some() {}
        })
        .await;
        // JoinSet aborts clients that did not drain within the grace period.
    })
}
