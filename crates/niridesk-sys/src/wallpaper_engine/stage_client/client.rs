//! Asynchronous NDJSON Unix-domain socket client ([`StageClient`]) and broadcast event stream
//! ([`StageSubscriber`]) for `niridesk-stage`.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_ipc::renderer::RendererPeer;
use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, StageDisplayPrefs, StageEvent, StageRailState, StageRequest,
    StageResponse, StageRole,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::super::WallpaperError;
use super::helpers::{read_bounded_line, write_stage_request};

const DEFAULT_STAGE_IPC_TIMEOUT: Duration = Duration::from_millis(1500);

/// Asynchronous NDJSON Unix-domain socket subscriber receiving broadcast [`StageEvent`]s.
pub struct StageSubscriber {
    reader: BufReader<OwnedReadHalf>,
    _writer: OwnedWriteHalf,
    peer: RendererPeer,
    timeout: Duration,
}

impl StageSubscriber {
    /// Await the next broadcast [`StageEvent`], returning `Ok(None)` on clean EOF.
    pub async fn next_event(&mut self) -> Result<Option<StageEvent>, WallpaperError> {
        if self.reader.fill_buf().await?.is_empty() {
            return Ok(None);
        }
        // No idle wakeups. Only a partially received frame has a deadline.
        let Some(line) = tokio::time::timeout(
            self.timeout,
            read_bounded_line(&mut self.reader, MAX_STAGE_IPC_LINE_BYTES),
        )
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??
        else {
            return Ok(None);
        };
        self.peer.verify(self.peer.pid())?;
        let event = serde_json::from_str::<StageEvent>(line.trim())?;
        Ok(Some(event))
    }
}

/// Asynchronous NDJSON Unix-domain socket client for `niridesk-stage`.
#[derive(Debug, Clone)]
pub struct StageClient {
    socket: PathBuf,
    peer: Option<RendererPeer>,
    timeout: Duration,
}

impl StageClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            peer: None,
            timeout: DEFAULT_STAGE_IPC_TIMEOUT,
        }
    }

    pub(super) fn with_peer(mut self, peer: RendererPeer) -> Self {
        self.peer = Some(peer);
        self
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
        let line = self.request_line(req, None).await?;
        Ok(serde_json::from_str(line.trim())?)
    }

    /// Retain the wire line for callers that need to distinguish omitted
    /// compatibility fields from a positive reply. Use the same framing
    /// and deadline for both ordinary requests and read-only checks.
    async fn request_line(
        &self,
        req: &StageRequest,
        expected_pid: Option<u32>,
    ) -> Result<String, WallpaperError> {
        self.within_deadline(async {
            let mut channel = StageChannel::connect(self, expected_pid).await?;
            channel.exchange(req).await
        })
        .await
    }

    async fn within_deadline<T>(
        &self,
        fut: impl std::future::Future<Output = Result<T, WallpaperError>>,
    ) -> Result<T, WallpaperError> {
        let timeout = self.timeout;
        tokio::time::timeout(timeout, fut).await.map_err(|_| {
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

    /// Confirm that the attached Full Stage has its default background
    /// visible. An active optical rail alone is insufficient. Clearing a
    /// background for video leaves the rail alive, and older replies can
    /// omit visibility entirely. This never loads, clears or starts Stage.
    pub async fn confirms_default_backdrop(
        &self,
        expected_pid: u32,
    ) -> Result<bool, WallpaperError> {
        let line = self
            .request_line(&StageRequest::Ping, Some(expected_pid))
            .await?;
        Self::explicit_default(&line, expected_pid)
    }

    fn explicit_default(line: &str, expected_pid: u32) -> Result<bool, WallpaperError> {
        // Unlike StageResponse's backwards-compatible defaults, these fields
        // are both mandatory. Unit accepts only an explicit JSON null, so
        // a filename is never retained in a handoff or error message.
        #[derive(serde::Deserialize)]
        struct ExplicitDefault {
            wallpaper_visible: bool,
            #[serde(rename = "active_wallpaper")]
            _empty: (),
        }

        if !line.ends_with('\n')
            || !matches!(
                serde_json::from_str::<ExplicitDefault>(line),
                Ok(ExplicitDefault {
                    wallpaper_visible: true,
                    ..
                })
            )
        {
            return Ok(false);
        }
        Ok(matches!(
            serde_json::from_str::<StageResponse>(line)?,
            StageResponse::Pong {
                pid,
                role: StageRole::Full,
                active_wallpaper: None,
                wallpaper_visible: true,
                ..
            } if pid == expected_pid
        ))
    }

    /// The replacement is ready. Check and clear on the same authenticated
    /// connection, under a single deadline. An old or hidden Stage, or one
    /// displaying an untracked user image, must never receive a write.
    pub(super) async fn retire_default(&self, pid: u32) -> Result<(), WallpaperError> {
        self.within_deadline(async {
            let mut channel = StageChannel::connect(self, Some(pid)).await?;
            let reply = channel.exchange(&StageRequest::Ping).await?;
            if !Self::explicit_default(&reply, pid)? {
                return Ok(());
            }
            // Never fall back to unconditional ClearWallpaper if the daemon
            // is older or another peer loaded an image after this Ping.
            let reply = channel
                .exchange(&StageRequest::RetireDefaultWallpaper)
                .await?;
            match serde_json::from_str::<StageResponse>(&reply)? {
                StageResponse::Ok { .. } => Ok(()),
                _ => Err(WallpaperError::Io(io::Error::other(
                    "stage refused background handoff",
                ))),
            }
        })
        .await
    }

    /// A tracked image belongs to the Stage process which accepted Load.
    /// On a socket rebind or a newer selection, leave the new owner intact.
    pub(super) async fn retire_image(&self, pid: u32, path: &Path) -> Result<(), WallpaperError> {
        let request = StageRequest::RetireWallpaperImage {
            path: path.to_string_lossy().into_owned(),
        };
        let line = self.request_line(&request, Some(pid)).await?;
        match serde_json::from_str::<StageResponse>(&line)? {
            StageResponse::Ok { .. } => Ok(()),
            _ => Err(WallpaperError::Io(io::Error::other(
                "stage refused image handoff",
            ))),
        }
    }

    pub(super) async fn ping_peer(&self) -> Result<(RendererPeer, StageRole), WallpaperError> {
        self.within_deadline(async {
            let mut channel = StageChannel::connect(self, None).await?;
            let line = channel.exchange(&StageRequest::Ping).await?;
            match serde_json::from_str::<StageResponse>(&line)? {
                StageResponse::Pong { pid, role, .. } => {
                    channel.peer.verify(pid)?;
                    Ok((channel.peer, role))
                }
                _ => Err(WallpaperError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected Stage Pong",
                ))),
            }
        })
        .await
    }

    /// Probe liveness and return the authenticated process ID and role.
    pub async fn ping(&self) -> Result<(u32, StageRole), WallpaperError> {
        self.ping_peer()
            .await
            .map(|(peer, role)| (peer.pid(), role))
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
        // A lost reply can mean that Stage already installed the new
        // texture. Only an explicit decoder rejection permits a GTK retry.
        match self.send_request(&req).await {
            Ok(StageResponse::Ok { message }) => Ok(message),
            Ok(StageResponse::Error { .. }) => Err(WallpaperError::RendererRejected),
            _ => Err(WallpaperError::RendererUnconfirmed),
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
    pub async fn set_display_prefs(
        &self,
        display: StageDisplayPrefs,
    ) -> Result<(), WallpaperError> {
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
        self.within_deadline(async {
            let mut channel = StageChannel::connect(self, None).await?;
            let line = channel.exchange(&StageRequest::Subscribe).await?;
            match serde_json::from_str::<StageResponse>(line.trim())? {
                StageResponse::Subscribed => Ok(StageSubscriber {
                    reader: channel.reader,
                    _writer: channel.writer,
                    peer: channel.peer,
                    timeout: self.timeout,
                }),
                _ => Err(WallpaperError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected Stage subscription acknowledgement",
                ))),
            }
        })
        .await
    }
}

struct StageChannel {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    peer: RendererPeer,
}

impl StageChannel {
    async fn connect(
        client: &StageClient,
        expected_pid: Option<u32>,
    ) -> Result<Self, WallpaperError> {
        let (stream, peer) = RendererPeer::connect(&client.socket, client.peer.as_ref()).await?;
        if let Some(pid) = expected_pid {
            peer.verify(pid)?;
        }
        let (read, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(read),
            writer,
            peer,
        })
    }

    async fn exchange(&mut self, req: &StageRequest) -> Result<String, WallpaperError> {
        self.peer.verify(self.peer.pid())?;
        write_stage_request(&mut self.writer, req).await?;
        let Some(line) = read_bounded_line(&mut self.reader, MAX_STAGE_IPC_LINE_BYTES).await?
        else {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "niridesk-stage closed IPC connection without replying",
            )));
        };
        Ok(line)
    }
}
