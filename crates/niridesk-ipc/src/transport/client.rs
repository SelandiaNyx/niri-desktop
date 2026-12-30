//! Persistent and oneshot Tokio Unix-domain socket RPC client and event push stream.
//!
//! Provides `IpcClient` (request-ID-correlated RPC with bounded timeouts and oneshot CLI helpers)
//! and `IpcEventStream` (continuous `DaemonEvent` push frames).
//! Does NOT own socket listener creation (`listener.rs`), server accept loops (`server.rs`),
//! wire framing (`crate::framing`), or RPC schemas (`crate::protocol`).
//! Safety invariants: every connect, read/write RPC, and oneshot operation is bounded by an
//! explicit timeout, and responses are rejected on `request_id` mismatch.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::UnixStream;

use crate::current_uid;
use crate::framing::{IpcError, WireCodec, read_frame, write_frame};
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonResponse, RpcRequestEnvelope, RpcResponseEnvelope,
};

const DEFAULT_CLIENT_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Persistent async RPC client over `$XDG_RUNTIME_DIR/niridesk-shell.sock`.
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
        let own_uid = current_uid();
        match stream.peer_cred() {
            Ok(cred) if cred.uid() == own_uid => {}
            Ok(cred) => {
                return Err(IpcError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "refusing IPC server owned by UID {} (expected {own_uid})",
                        cred.uid()
                    ),
                )));
            }
            Err(err) => return Err(IpcError::Io(err)),
        }
        Ok(Self {
            stream,
            codec,
            next_id: AtomicU64::new(1),
        })
    }

    /// Kernel identity of this connection, independent of request data.
    /// Do not reconnect by name after checking a session's identity.
    pub fn peer_pid(&self) -> Option<u32> {
        let pid = self.stream.peer_cred().ok()?.pid()?;
        u32::try_from(pid).ok().filter(|n| *n > 0)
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

    /// Convenience helper for single CLI invocations (`niridesk-ctl`) bounded by 5s timeout.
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

/// Stream of `DaemonEvent` frames pushed by `niridesk-shell`.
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
