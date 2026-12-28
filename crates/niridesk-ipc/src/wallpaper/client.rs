//! Ergonomic async NDJSON client and event subscriber for `niridesk-wallpaperd`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::BufReader;
use tokio::net::UnixStream;

use niridesk_protocol::wallpaper::WallpaperLayer;

use super::paths_and_types::{
    DaemonStatus, IpcError, IpcRequest, IpcResponse, LoadRequest, SetFitModeRequest,
    WallpaperEvent, default_socket_path,
};
use super::server::{read_bounded_line, write_ndjson};

/// Ergonomic async NDJSON client for controlling a running `niridesk-wallpaperd` instance.
#[derive(Debug, Clone)]
pub struct WallpaperdClient {
    socket_path: PathBuf,
    timeout: Duration,
}

impl WallpaperdClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout: Duration::from_secs(3),
        }
    }

    pub fn default_client() -> Self {
        Self::new(default_socket_path())
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Send a single NDJSON request and await its structured response.
    pub async fn request(&self, req: &IpcRequest) -> Result<IpcResponse, IpcError> {
        let stream = tokio::time::timeout(self.timeout, UnixStream::connect(&self.socket_path))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC connect timed out"))??;
        let (read_half, mut writer) = stream.into_split();
        write_ndjson(&mut writer, req).await?;

        let mut reader = BufReader::new(read_half);
        let mut buf = Vec::with_capacity(512);
        let line = tokio::time::timeout(self.timeout, read_bounded_line(&mut reader, &mut buf))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC reply timed out"))??
            .ok_or(IpcError::ConnectionClosed)?;
        let resp: IpcResponse = serde_json::from_str(&line)?;
        Ok(resp)
    }

    pub async fn ping(&self) -> Result<(u32, String), IpcError> {
        match self.request(&IpcRequest::Ping).await? {
            IpcResponse::Pong { pid, version } => Ok((pid, version)),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            other => Err(IpcError::UnexpectedResponse(format!("{other:?}"))),
        }
    }

    pub async fn status(&self) -> Result<DaemonStatus, IpcError> {
        match self.request(&IpcRequest::Status).await? {
            IpcResponse::Status(status) => Ok(status),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            other => Err(IpcError::UnexpectedResponse(format!("{other:?}"))),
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
        let stream = tokio::time::timeout(self.timeout, UnixStream::connect(&self.socket_path))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC connect timed out"))??;
        let (read_half, mut writer) = stream.into_split();
        write_ndjson(&mut writer, &IpcRequest::Subscribe).await?;

        let mut reader = BufReader::new(read_half);
        let mut buf = Vec::with_capacity(512);
        let ack_line =
            tokio::time::timeout(self.timeout, read_bounded_line(&mut reader, &mut buf))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "IPC subscribe ack timed out")
                })??
                .ok_or(IpcError::ConnectionClosed)?;
        match serde_json::from_str::<IpcResponse>(&ack_line)? {
            IpcResponse::Subscribed => Ok(WallpaperdSubscriber {
                reader,
                _writer: writer,
                buf,
            }),
            IpcResponse::Error { message } => Err(IpcError::DaemonError(message)),
            other => Err(IpcError::UnexpectedResponse(format!("{other:?}"))),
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
}

impl WallpaperdSubscriber {
    /// Await the next pushed [`WallpaperEvent`], returning `Ok(None)` on clean EOF.
    pub async fn next_event(&mut self) -> Result<Option<WallpaperEvent>, IpcError> {
        loop {
            match read_bounded_line(&mut self.reader, &mut self.buf).await? {
                Some(line) if line.is_empty() => continue,
                Some(line) => {
                    let event: WallpaperEvent = serde_json::from_str(&line)?;
                    return Ok(Some(event));
                }
                None => return Ok(None),
            }
        }
    }
}
