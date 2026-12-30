//! Ergonomic async NDJSON client and event subscriber for `niridesk-wallpaperd`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};

use crate::renderer::RendererPeer;

use niridesk_protocol::wallpaper::WallpaperLayer;

use super::ManagedOutput;
use super::paths_and_types::{
    DaemonStatus, IpcError, IpcRequest, IpcResponse, LoadRequest, ManagedRequest, ManagedState,
    SetFitModeRequest, WallpaperEvent, default_socket_path,
};
use super::server::{read_bounded_line, write_ndjson};

/// Ergonomic async NDJSON client for controlling a running `niridesk-wallpaperd` instance.
#[derive(Debug, Clone)]
pub struct WallpaperdClient {
    socket_path: PathBuf,
    timeout: Duration,
    peer: Option<RendererPeer>,
}

impl WallpaperdClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout: Duration::from_secs(3),
            peer: None,
        }
    }

    pub fn default_client() -> Self {
        Self::new(default_socket_path())
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Bind all subsequent requests and subscriptions to the same instance.
    pub fn with_peer(mut self, peer: RendererPeer) -> Self {
        self.peer = Some(peer);
        self
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// One deadline includes connect, authentication, write and the entire
    /// reply. Reuse the same exchange for the subscription handshake.
    async fn exchange(
        &self,
        req: &IpcRequest,
    ) -> Result<(IpcResponse, WallpaperdSubscriber), IpcError> {
        tokio::time::timeout(self.timeout, async {
            let (stream, peer) =
                RendererPeer::connect(&self.socket_path, self.peer.as_ref()).await?;
            let (read, mut writer) = stream.into_split();
            write_ndjson(&mut writer, req).await?;
            let mut reader = BufReader::new(read);
            let mut buf = Vec::with_capacity(512);
            let line = read_bounded_line(&mut reader, &mut buf)
                .await?
                .ok_or(IpcError::ConnectionClosed)?;
            let response = serde_json::from_str::<IpcResponse>(&line)?;
            match &response {
                IpcResponse::Managed { state } | IpcResponse::ManagedOutputs { state, .. }
                    if !state.compatible(peer.pid()) =>
                {
                    return Err(IpcError::UnexpectedResponse(
                        "invalid renderer generation".into(),
                    ));
                }
                IpcResponse::Pong { pid, .. } => peer.verify(*pid)?,
                IpcResponse::Status(status) => peer.verify(status.pid)?,
                _ => {}
            }
            Ok((
                response,
                WallpaperdSubscriber {
                    reader,
                    _writer: writer,
                    buf,
                    timeout: self.timeout,
                    peer,
                },
            ))
        })
        .await
        .map_err(|_| timed_out())?
    }

    pub async fn request(&self, req: &IpcRequest) -> Result<IpcResponse, IpcError> {
        self.exchange(req).await.map(|(response, _)| response)
    }

    pub async fn ping_peer(&self) -> Result<(RendererPeer, String), IpcError> {
        let (result, channel) = self.exchange(&IpcRequest::Ping).await?;
        match result {
            IpcResponse::Pong { version, .. } => Ok((channel.peer, version)),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            _ => Err(IpcError::UnexpectedResponse("expected Pong".into())),
        }
    }

    pub async fn ping(&self) -> Result<(u32, String), IpcError> {
        self.ping_peer()
            .await
            .map(|(peer, version)| (peer.pid(), version))
    }

    pub async fn status(&self) -> Result<DaemonStatus, IpcError> {
        match self.request(&IpcRequest::Status).await? {
            IpcResponse::Status(status) => Ok(status),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            other => Err(IpcError::UnexpectedResponse(format!("{other:?}"))),
        }
    }

    /// Discover support without claiming an old daemon. Keep this on the
    /// same pinned renderer for both preparation and final readback.
    pub async fn managed_outputs(&self) -> Result<(ManagedState, Vec<ManagedOutput>), IpcError> {
        if self.peer.is_none() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let request = ManagedRequest::InspectOutputs;
        match self.request(&IpcRequest::Managed { request }).await? {
            IpcResponse::ManagedOutputs { state, outputs }
                if ManagedOutput::valid_layout(&outputs) =>
            {
                Ok((state, outputs))
            }
            IpcResponse::Error { .. } => {
                Err(IpcError::DaemonError("managed outputs unavailable".into()))
            }
            _ => Err(IpcError::UnexpectedResponse(
                "invalid managed output layout".into(),
            )),
        }
    }

    /// Mutations require a handle pinned during a successful handshake.
    /// The receiver independently checks its kernel-supplied caller and
    /// refuses stale generations. Never retry a failed write as plain Load.
    pub async fn manage(&self, request: ManagedRequest) -> Result<ManagedState, IpcError> {
        let predicted = request.reply();
        if let Some(expected) = request.expected() {
            let peer = self
                .peer
                .as_ref()
                .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
            if !expected.compatible(peer.pid()) || predicted.is_none() {
                return Err(IpcError::UnexpectedResponse(
                    "invalid managed operation".into(),
                ));
            }
        }
        match self.request(&IpcRequest::Managed { request }).await? {
            IpcResponse::Managed { state } if predicted.is_none_or(|value| value == state) => {
                Ok(state)
            }
            IpcResponse::Error { .. } => {
                Err(IpcError::DaemonError("managed request refused".into()))
            }
            _ => Err(IpcError::UnexpectedResponse(
                "unconfirmed managed operation".into(),
            )),
        }
    }

    pub async fn load(&self, req: LoadRequest) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::Load(req)).await
    }

    pub async fn set_paused(
        &self,
        paused: bool,
        output: Option<String>,
    ) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::SetPaused { paused, output })
            .await
    }

    pub async fn set_audio(
        &self,
        muted: Option<bool>,
        volume: Option<u8>,
        output: Option<String>,
    ) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::SetAudio {
            muted,
            volume,
            output,
        })
        .await
    }

    pub async fn set_speed(&self, speed: f64, output: Option<String>) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::SetSpeed { speed, output })
            .await
    }

    pub async fn set_fit_mode(&self, req: SetFitModeRequest) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::SetFitMode(req)).await
    }

    pub async fn set_layer(
        &self,
        layer: WallpaperLayer,
        output: Option<String>,
    ) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::SetLayer { layer, output })
            .await
    }

    pub async fn shutdown(&self) -> Result<String, IpcError> {
        self.expect_ok(&IpcRequest::Shutdown).await
    }

    /// Subscribe to real-time daemon events (`VideoEof { output, path }`, `MediaLoaded`, etc.).
    pub async fn subscribe(&self) -> Result<WallpaperdSubscriber, IpcError> {
        let (result, subscriber) = self.exchange(&IpcRequest::Subscribe).await?;
        match result {
            IpcResponse::Subscribed => Ok(subscriber),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            _ => Err(IpcError::UnexpectedResponse(
                "expected subscription acknowledgement".into(),
            )),
        }
    }

    async fn expect_ok(&self, req: &IpcRequest) -> Result<String, IpcError> {
        match self.request(req).await? {
            IpcResponse::Ok { message } => Ok(message),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            other => Err(IpcError::UnexpectedResponse(format!("{other:?}"))),
        }
    }
}

/// Persistent NDJSON event stream returned by [`WallpaperdClient::subscribe`].
pub struct WallpaperdSubscriber {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    _writer: tokio::net::unix::OwnedWriteHalf,
    buf: Vec<u8>,
    timeout: Duration,
    peer: RendererPeer,
}

impl WallpaperdSubscriber {
    /// Await the next pushed [`WallpaperEvent`], returning `Ok(None)` on clean EOF.
    pub async fn next_event(&mut self) -> Result<Option<WallpaperEvent>, IpcError> {
        // An idle stream is allowed to wait indefinitely. Once any bytes
        // arrive the peer must finish one valid frame within the deadline.
        if self.reader.fill_buf().await?.is_empty() {
            return Ok(None);
        }
        tokio::time::timeout(self.timeout, async {
            loop {
                match read_bounded_line(&mut self.reader, &mut self.buf).await? {
                    Some(line) if line.is_empty() => continue,
                    Some(line) => {
                        self.peer.verify(self.peer.pid())?;
                        let event: WallpaperEvent = serde_json::from_str(&line)?;
                        return Ok(Some(event));
                    }
                    None => return Ok(None),
                }
            }
        })
        .await
        .map_err(|_| timed_out())?
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "wallpaper IPC exchange timed out")
}
