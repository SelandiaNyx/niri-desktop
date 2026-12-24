//! Asynchronous NDJSON Unix-domain socket client ([`StageClient`]) and broadcast event stream
//! ([`StageSubscriber`]) for `niridesk-stage`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, StageDisplayPrefs, StageEvent, StageRailState, StageRequest,
    StageResponse, StageRole,
};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::super::WallpaperError;
use super::helpers::{read_bounded_line, write_stage_request};

const DEFAULT_STAGE_IPC_TIMEOUT: Duration = Duration::from_millis(1500);

/// Asynchronous NDJSON Unix-domain socket subscriber receiving broadcast [`StageEvent`]s.
pub struct StageSubscriber {
    reader: BufReader<OwnedReadHalf>,
    _writer: OwnedWriteHalf,
}

impl StageSubscriber {
    /// Await the next broadcast [`StageEvent`], returning `Ok(None)` on clean EOF.
    pub async fn next_event(&mut self) -> Result<Option<StageEvent>, WallpaperError> {
        let Some(line) = read_bounded_line(&mut self.reader, MAX_STAGE_IPC_LINE_BYTES).await?
        else {
            return Ok(None);
        };
        let event = serde_json::from_str::<StageEvent>(line.trim())?;
        Ok(Some(event))
    }
}

/// Asynchronous NDJSON Unix-domain socket client for `niridesk-stage`.
#[derive(Debug, Clone)]
pub struct StageClient {
    socket: PathBuf,
    timeout: Duration,
}

impl StageClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            timeout: DEFAULT_STAGE_IPC_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(super) async fn send_request(
        &self,
        req: &StageRequest,
    ) -> Result<StageResponse, WallpaperError> {
        let timeout = self.timeout;
        let sock = self.socket.clone();
        let fut = async {
            let stream = UnixStream::connect(&sock).await?;
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_stage_request(&mut write_half, req).await?;
            let Some(line) = read_bounded_line(&mut reader, MAX_STAGE_IPC_LINE_BYTES).await?
            else {
                return Err(WallpaperError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "niridesk-stage closed IPC connection without replying",
                )));
            };
            let resp = serde_json::from_str::<StageResponse>(line.trim())?;
            Ok(resp)
        };
        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| {
                WallpaperError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "niridesk-stage IPC request timed out after {}ms at {}",
                        timeout.as_millis(),
                        self.socket.display()
                    ),
                ))
            })?
    }

    /// Probe liveness and return `(pid, role)`.
    pub async fn ping(&self) -> Result<(u32, StageRole), WallpaperError> {
        match self.send_request(&StageRequest::Ping).await? {
            StageResponse::Pong { pid, role, .. } => Ok((pid, role)),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to Ping: {other:?}"),
            ))),
        }
    }

    /// Request `niridesk-stage` to load and upload a static `.png`/`.jpg`/`.jpeg`/`.webp` wallpaper.
    pub async fn load_wallpaper(
        &self,
        path: &Path,
        display: StageDisplayPrefs,
    ) -> Result<Option<String>, WallpaperError> {
        let req = StageRequest::LoadWallpaper {
            path: path.to_string_lossy().into_owned(),
            display: display.sanitized(),
        };
        match self.send_request(&req).await? {
            StageResponse::Ok { message } => Ok(message),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to LoadWallpaper: {other:?}"),
            ))),
        }
    }

    /// Clear the active static wallpaper texture without shutting down `niridesk-stage --role full`.
    pub async fn clear_wallpaper(&self) -> Result<(), WallpaperError> {
        match self.send_request(&StageRequest::ClearWallpaper).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to ClearWallpaper: {other:?}"),
            ))),
        }
    }

    /// Synchronize compact metadata-only Spatial Rail state (strictly zero icon pixel arrays).
    pub async fn sync_rail_state(&self, state: &StageRailState) -> Result<(), WallpaperError> {
        let req = StageRequest::SyncRailState {
            state: Box::new(state.clone()),
        };
        match self.send_request(&req).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to SyncRailState: {other:?}"),
            ))),
        }
    }

    /// Upload a HiDPI straight-RGBA8 SNI tray icon on Stage cache miss (`NeedTrayIcon`).
    pub async fn upload_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) -> Result<(), WallpaperError> {
        let req = StageRequest::UploadTrayIcon {
            icon_hash,
            width,
            height,
            rgba_b64,
        };
        match self.send_request(&req).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to UploadTrayIcon: {other:?}"),
            ))),
        }
    }

    /// Update wallpaper scaling, alignment, zoom, backdrop color, and blur preference live.
    pub async fn set_display_prefs(&self, display: StageDisplayPrefs) -> Result<(), WallpaperError> {
        let req = StageRequest::SetDisplayPrefs {
            display: display.sanitized(),
        };
        match self.send_request(&req).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to SetDisplayPrefs: {other:?}"),
            ))),
        }
    }

    /// Forward a [`StageRequest::SetTheme`] (or [`StageRequest::SetRailEdge`]) payload to `niridesk-stage`.
    pub async fn set_theme(&self, req: &StageRequest) -> Result<(), WallpaperError> {
        if !matches!(
            req,
            StageRequest::SetTheme { .. } | StageRequest::SetRailEdge { .. }
        ) {
            return Err(WallpaperError::InvalidConfig(
                "StageClient::set_theme expects StageRequest::SetTheme or SetRailEdge".to_string(),
            ));
        }
        match self.send_request(req).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to SetTheme: {other:?}"),
            ))),
        }
    }

    /// Notify `niridesk-stage` whether an opaque window sits adjacent to the rail edge.
    pub async fn set_window_adjacent(&self, adjacent: bool) -> Result<(), WallpaperError> {
        match self
            .send_request(&StageRequest::SetWindowAdjacent { adjacent })
            .await?
        {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to SetWindowAdjacent: {other:?}"),
            ))),
        }
    }

    /// Notify `niridesk-stage` of a rail anchor edge change (`left|right|top|bottom`).
    pub async fn set_rail_edge(&self, edge: &str) -> Result<(), WallpaperError> {
        match self
            .send_request(&StageRequest::SetRailEdge {
                edge: edge.to_string(),
            })
            .await?
        {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to SetRailEdge: {other:?}"),
            ))),
        }
    }

    /// Request clean daemon teardown over IPC.
    pub async fn shutdown(&self) -> Result<(), WallpaperError> {
        match self.send_request(&StageRequest::Shutdown).await? {
            StageResponse::Ok { .. } => Ok(()),
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
            other => Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected response to Shutdown: {other:?}"),
            ))),
        }
    }

    /// Open a persistent event-subscription stream receiving [`StageEvent`]s.
    pub async fn subscribe(&self) -> Result<StageSubscriber, WallpaperError> {
        let timeout = self.timeout;
        let sock = self.socket.clone();
        let fut = async {
            let stream = UnixStream::connect(&sock).await?;
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_stage_request(&mut write_half, &StageRequest::Subscribe).await?;
            let Some(line) = read_bounded_line(&mut reader, MAX_STAGE_IPC_LINE_BYTES).await?
            else {
                return Err(WallpaperError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "niridesk-stage closed IPC connection before Subscribed ack",
                )));
            };
            match serde_json::from_str::<StageResponse>(line.trim())? {
                StageResponse::Subscribed => Ok(StageSubscriber {
                    reader,
                    _writer: write_half,
                }),
                StageResponse::Error { message } => {
                    Err(WallpaperError::Io(io::Error::other(message)))
                }
                other => Err(WallpaperError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected response to Subscribe: {other:?}"),
                ))),
            }
        };
        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| {
                WallpaperError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "niridesk-stage Subscribe timed out after {}ms at {}",
                        timeout.as_millis(),
                        self.socket.display()
                    ),
                ))
            })?
    }
}
