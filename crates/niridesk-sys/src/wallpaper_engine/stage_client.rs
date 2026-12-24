//! Native `niridesk-stage` NDJSON IPC client & daemon session manager.
//!
//! # Responsibilities
//! - Re-exports the pure wire types from `niridesk_ipc::stage` ([`StageDisplayPrefs`],
//!   [`StageEvent`], [`StageRequest`], [`StageResponse`], [`StageRole`],
//!   [`StageWallpaperFitMode`], [`default_stage_socket_path`]) without adding `niridesk-stage`
//!   as a Cargo dependency (preventing `-lEGL -lGLESv2 -lwayland-egl` leakage into `niridesk-lock`
//!   or `niridesk-ctl`).
//! - Provides pure helpers [`is_stage_supported_image`] (matching `niridesk-stage`'s zero-`glycin`
//!   `.png`/`.jpg`/`.jpeg`/`.webp` codecs) and [`to_stage_display_prefs`] (mapping `align_x`/`align_y`
//!   from `niridesk-sys`'s `[-1.0, 1.0]` range to `niridesk-stage`'s `[0.0, 1.0]` range).
//! - Implements the async Tokio [`StageClient`] & [`StageSubscriber`] with bounded read/write
//!   timeouts and [`MAX_STAGE_IPC_LINE_BYTES`] guards.
//! - Manages [`StageSession`] auto-spawn (`--role wallpaper --socket <sock>`), FD hygiene
//!   (`setsid()` + `close_range(3, u32::MAX, 0)` inside `pre_exec` with close-loop fallback so no
//!   inherited parent `/dev/dri/renderD*` FD leaks into `niridesk-stage`), zombie reaper thread,
//!   subscribe-before-load ordering, `ColorFieldUpdated` notification forwarding, and
//!   ownership-aware shutdown using its own `niridesk-stage-renderer.pid` file.
//!
//! # Non-Responsibilities
//! - Does NOT own `niridesk-wallpaperd` (`wallpaperd_client.rs`), `wallpaper.json` persistence
//!   (`state.rs`), or top-level cross-renderer switching (`controller.rs`).
//!
//! # Safety & Invariants
//! - Uses a dedicated PID file (`niridesk-stage-renderer.pid`) separate from
//!   `niridesk-wallpaper-renderer.pid` so `Static (stage) <-> Video (wallpaperd)` transitions never
//!   clobber each other's PID tracking.
//! - Never sends `SIGSTOP` to `niridesk-stage`; only sends clean IPC `Shutdown` (falling back to
//!   `SIGTERM` if a self-spawned daemon fails to exit in time).
//! - Only terminates/unlinks `niridesk-stage` on shell exit when `spawned_by_self` is `true`.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, MAX_STAGE_TRAY_ICON_PX, StageDisplayPrefs, StageEvent,
    StageOsdState, StageOsdTone, StageOutputInfo, StageRailAction, StageRailApp,
    StageRailOutputPolicy, StageRailState, StageRailTrayItem, StageRailWorkspace, StageRequest,
    StageResponse, StageRole, StageTooltipState, StageWallpaperFitMode, decode_rgba_base64,
    default_stage_socket_path, encode_rgba_base64,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Notify;

use super::state::{WallpaperDisplayPrefs, WallpaperFitMode};
use super::{
    WallpaperError, atomic_write_private, is_executable_file, is_process_alive,
    remove_stale_non_symlink_socket, resolve_suite_binary, secure_runtime_dir,
};

const DEFAULT_STAGE_IPC_TIMEOUT: Duration = Duration::from_millis(1500);
const STAGE_READY_TIMEOUT: Duration = Duration::from_millis(2500);
const STAGE_PID_FILENAME: &str = "niridesk-stage-renderer.pid";

/// Return `true` when `path` uses a static image format supported natively by `niridesk-stage`'s
/// zero-`glycin` codecs (`.png`, `.jpg`, `.jpeg`, `.webp`, case-insensitive).
///
/// Exotic formats such as `.svg`, `.gif`, `.bmp`, `.avif`, and `.jxl` return `false` so
/// `WallpaperBackendController` falls back cleanly to `NativeGtkCrossfade`.
pub fn is_stage_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

/// Convert `niridesk-sys`'s [`WallpaperDisplayPrefs`] (`align_x`/`align_y` in `-1.0..=1.0`) into
/// `niridesk-ipc::stage`'s [`StageDisplayPrefs`] (`align_x`/`align_y` in `0.0..=1.0`).
pub(crate) fn to_stage_display_prefs(prefs: &WallpaperDisplayPrefs) -> StageDisplayPrefs {
    let fit_mode = match prefs.fit_mode() {
        WallpaperFitMode::Auto => StageWallpaperFitMode::Auto,
        WallpaperFitMode::Cover => StageWallpaperFitMode::Cover,
        WallpaperFitMode::Contain => StageWallpaperFitMode::Contain,
        WallpaperFitMode::Stretch => StageWallpaperFitMode::Stretch,
        WallpaperFitMode::Center => StageWallpaperFitMode::Center,
    };
    // `WallpaperDisplayPrefs` uses mpv's `-1.0..=1.0` anchor convention; `StageDisplayPrefs`
    // uses normalized UV anchor `0.0..=1.0`.
    let align_x = (prefs.clamped_align_x() * 0.5 + 0.5).clamp(0.0, 1.0);
    let align_y = (prefs.clamped_align_y() * 0.5 + 0.5).clamp(0.0, 1.0);
    StageDisplayPrefs {
        fit_mode,
        align_x,
        align_y,
        zoom: prefs.clamped_zoom(),
        bg_color: prefs.sanitized_bg_hex(),
        blur_backdrop: prefs.blur_backdrop,
    }
    .sanitized()
}

pub(crate) fn runtime_stage_pid_path() -> PathBuf {
    secure_runtime_dir().join(STAGE_PID_FILENAME)
}

fn write_runtime_stage_pid(pid: u32) {
    if pid > 1 {
        let _ = atomic_write_private(&runtime_stage_pid_path(), format!("{pid}\n").as_bytes());
    }
}

/// Reap any orphaned self-spawned `niridesk-stage` recorded in `niridesk-stage-renderer.pid`
/// after verifying `/proc/<pid>/cmdline` contains `niridesk-stage`. Never sends `SIGSTOP`.
pub(crate) fn reap_stale_stage_pid() {
    let pid_file = runtime_stage_pid_path();
    let Ok(raw) = crate::fs_safe::read_string_bounded_strict(&pid_file, 64, true) else {
        return;
    };
    let _ = fs::remove_file(&pid_file);
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return;
    };
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    let Ok(cmdline_bytes) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return;
    };
    let cmdline = String::from_utf8_lossy(&cmdline_bytes);
    if cmdline.contains("niridesk-stage") {
        // SAFETY: Validated PID owns an orphaned managed `niridesk-stage` process.
        unsafe {
            let _ = libc::kill(pid as i32, libc::SIGTERM);
        }
    }
}

/// Read a single LF-terminated NDJSON line bounded strictly to `max_bytes` so a malformed or
/// hostile peer can never trigger unbounded heap allocation.
async fn read_bounded_line(
    reader: &mut BufReader<OwnedReadHalf>,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut out = Vec::with_capacity(256);
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            let needed = pos + 1;
            if out.len().saturating_add(needed) > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("niridesk-stage IPC line exceeded {max_bytes} bytes"),
                ));
            }
            out.extend_from_slice(&chunk[..needed]);
            reader.consume(needed);
            break;
        }
        let len = chunk.len();
        if out.len().saturating_add(len) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("niridesk-stage IPC line exceeded {max_bytes} bytes"),
            ));
        }
        out.extend_from_slice(chunk);
        reader.consume(len);
    }
    let text = String::from_utf8(out)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(text))
}

async fn write_stage_request(
    writer: &mut OwnedWriteHalf,
    req: &StageRequest,
) -> Result<(), WallpaperError> {
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    if line.len() > MAX_STAGE_IPC_LINE_BYTES {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-stage request exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"
        )));
    }
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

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

    async fn send_request(&self, req: &StageRequest) -> Result<StageResponse, WallpaperError> {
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

pub(crate) struct ActiveStageState {
    pub(crate) pid: u32,
    pub(crate) item_key: String,
    pub(crate) image_path: PathBuf,
    pub(crate) output_name: Option<String>,
}

/// Encapsulated `niridesk-stage` client connection, event subscriber, and child lifecycle state.
pub(crate) struct StageSession {
    socket: PathBuf,
    binary_override: Option<Option<PathBuf>>,
    enabled: bool,
    desired_role: StageRole,
    desired_edge: String,
    active_role: Option<StageRole>,
    rail_running: bool,
    rail_pid: Option<u32>,
    rail_exit_pending: bool,
    pub(crate) spawned_by_self: bool,
    pub(crate) spawned_pid: Option<u32>,
    pub(crate) active: Option<ActiveStageState>,
    last_window_adjacent: Option<bool>,
    last_theme_req: Option<StageRequest>,
    latest_color_field: Arc<Mutex<Option<StageEvent>>>,
    color_field_notify: Arc<Notify>,
    pending_rail_events: Arc<Mutex<VecDeque<StageEvent>>>,
    rail_event_notify: Arc<Notify>,
    sub_task: Option<tokio::task::JoinHandle<()>>,
}

impl StageSession {
    pub(crate) fn new() -> Self {
        let disable_rail = env::var("NIRIDESK_DISABLE_STAGE_RAIL")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        Self {
            socket: default_stage_socket_path(),
            binary_override: None,
            enabled: true,
            desired_role: if disable_rail {
                StageRole::Wallpaper
            } else {
                StageRole::Full
            },
            desired_edge: "left".to_string(),
            active_role: None,
            rail_running: false,
            rail_pid: None,
            rail_exit_pending: false,
            spawned_by_self: false,
            spawned_pid: None,
            active: None,
            last_window_adjacent: None,
            last_theme_req: None,
            latest_color_field: Arc::new(Mutex::new(None)),
            color_field_notify: Arc::new(Notify::new()),
            pending_rail_events: Arc::new(Mutex::new(VecDeque::with_capacity(32))),
            rail_event_notify: Arc::new(Notify::new()),
            sub_task: None,
        }
    }

    pub(crate) fn set_desired_role(&mut self, role: StageRole) {
        self.desired_role = role;
    }

    pub(crate) fn desired_role(&self) -> StageRole {
        self.desired_role
    }

    pub(crate) fn is_rail_active(&self) -> bool {
        self.rail_running
    }

    pub(crate) fn rail_event_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.rail_event_notify)
    }

    pub(crate) fn drain_rail_events(&self) -> Vec<StageEvent> {
        self.pending_rail_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn set_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.socket = socket_path.into();
    }

    pub(crate) fn client(&self) -> StageClient {
        StageClient::new(&self.socket)
    }

    pub(crate) fn color_field_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.color_field_notify)
    }

    pub(crate) fn take_latest_color_field(&self) -> Option<StageEvent> {
        self.latest_color_field
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn spawned_by_self(&self) -> bool {
        self.spawned_by_self
    }

    pub(crate) fn active_pid(&self) -> Option<u32> {
        self.active.as_ref().map(|s| s.pid)
    }

    pub(crate) fn active_target(&self) -> Option<(String, Option<String>)> {
        self.active
            .as_ref()
            .map(|s| (s.item_key.clone(), s.output_name.clone()))
    }

    #[cfg(test)]
    pub(crate) fn set_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.binary_override = override_bin;
    }

    pub(crate) fn resolve_binary(&self) -> Option<PathBuf> {
        if let Some(ref overridden) = self.binary_override {
            return overridden.clone();
        }
        if let Some(env_bin) = env::var_os("NIRIDESK_STAGE_BIN").filter(|v| !v.is_empty()) {
            let candidate = PathBuf::from(env_bin);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        resolve_suite_binary("niridesk-stage")
    }

    pub(crate) async fn is_available(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let alive = self
            .client()
            .with_timeout(Duration::from_millis(200))
            .ping()
            .await
            .is_ok();
        alive || self.resolve_binary().is_some()
    }

    /// Reap an unexpected `niridesk-stage` exit and return its active image path for GTK fallback.
    pub(crate) fn poll_exited(&mut self) -> Option<PathBuf> {
        let st = self.active.as_ref()?;
        if st.pid <= 1 || is_process_alive(st.pid) {
            return None;
        }
        let old = self.active.take()?;
        if self.rail_running {
            self.rail_running = false;
            self.rail_pid = None;
            self.active_role = None;
            self.rail_exit_pending = true;
        }
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if self.spawned_pid == Some(old.pid) {
            self.spawned_by_self = false;
            self.spawned_pid = None;
            let _ = fs::remove_file(runtime_stage_pid_path());
        }
        Some(old.image_path)
    }

    /// Detect unexpected `niridesk-stage` rail daemon exit even when wallpaper is handled by
    /// `niridesk-wallpaperd` or cleared, signaling `niridesk-shell` to restore GTK4 Rail.
    pub(crate) fn poll_rail_exited(&mut self) -> bool {
        if std::mem::take(&mut self.rail_exit_pending) {
            return true;
        }
        if !self.rail_running {
            return false;
        }
        let pid = self.rail_pid.unwrap_or(0);
        if pid > 1 && is_process_alive(pid) {
            return false;
        }
        self.rail_running = false;
        self.rail_pid = None;
        self.active_role = None;
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if self.spawned_pid == Some(pid) {
            self.spawned_by_self = false;
            self.spawned_pid = None;
            let _ = fs::remove_file(runtime_stage_pid_path());
        }
        true
    }

    /// Probe for an already-running `niridesk-stage` on `self.socket`, or spawn a detached
    /// instance in `self.desired_role` with strict FD hygiene (`close_range(3, u32::MAX, 0)`).
    pub(crate) async fn ensure_running(&mut self) -> Result<u32, WallpaperError> {
        if !self.enabled {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "niridesk-stage integration disabled",
            )));
        }
        let probe_client = self.client().with_timeout(Duration::from_millis(350));
        if let Ok((pid, role)) = probe_client.ping().await {
            self.active_role = Some(role);
            self.rail_pid = Some(pid);
            self.rail_running = role == StageRole::Full;
            return Ok(pid);
        }

        let Some(bin) = self.resolve_binary() else {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "niridesk-stage binary not found in NIRIDESK_STAGE_BIN, sibling dir, or $PATH",
            )));
        };

        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--role")
            .arg(self.desired_role.as_str())
            .arg("--socket")
            .arg(&self.socket)
            .arg("--edge")
            .arg(&self.desired_edge)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid()`, `close_range()`, and `fcntl()` are async-signal-safe. Setting
        // `CLOSE_RANGE_CLOEXEC` (never immediate close!) keeps Rust std's internal exec-error pipe
        // alive if `execvp` fails, while atomically closing every inherited parent FD `>= 3`
        // (including any `/dev/dri/renderD*` FD) the instant `execvp` succeeds.
        unsafe {
            use std::os::unix::process::CommandExt;
            const CLOSE_RANGE_CLOEXEC_FLAG: libc::c_int = 1 << 2;
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                if libc::close_range(3, u32::MAX, CLOSE_RANGE_CLOEXEC_FLAG) != 0 {
                    for fd in 3..1024 {
                        let flags = libc::fcntl(fd, libc::F_GETFD);
                        if flags >= 0 {
                            let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                        }
                    }
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn()?;
        let spawned_pid = child.id();
        let exited_early = Arc::new(AtomicBool::new(false));
        let exited_flag = Arc::clone(&exited_early);
        let _ = std::thread::Builder::new()
            .name("niridesk-stage-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
                exited_flag.store(true, Ordering::SeqCst);
            });

        let deadline = Instant::now() + STAGE_READY_TIMEOUT;
        let ready_client = self.client().with_timeout(Duration::from_millis(200));
        while Instant::now() < deadline {
            if let Ok((pid, role)) = ready_client.ping().await {
                self.spawned_by_self = true;
                self.spawned_pid = Some(pid);
                self.active_role = Some(role);
                self.rail_pid = Some(pid);
                self.rail_running = role == StageRole::Full;
                write_runtime_stage_pid(pid);
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst) && spawned_pid > 1 {
            // SAFETY: Terminate unresponsive self-spawned `niridesk-stage` cleanly.
            unsafe {
                let _ = libc::kill(spawned_pid as i32, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "niridesk-stage did not answer Ping at {}",
                self.socket.display()
            ),
        )))
    }

    /// Ensure `niridesk-stage` is running with `StageRole::Full` and its
    /// event subscriber is active so `RailAction` / `NeedTrayIcon` events flow cleanly.
    pub(crate) async fn ensure_rail_running(&mut self, edge: &str) -> Result<u32, WallpaperError> {
        if self.desired_role != StageRole::Full {
            return Err(WallpaperError::InvalidConfig(
                "niridesk-stage rail role disabled by configuration".to_string(),
            ));
        }
        if matches!(edge, "left" | "right" | "top" | "bottom") {
            self.desired_edge = edge.to_string();
        }
        let pid = self.ensure_running().await?;
        self.ensure_subscriber().await;
        if !self.rail_running {
            return Err(WallpaperError::InvalidConfig(format!(
                "connected niridesk-stage role {:?} does not host the optical rail",
                self.active_role
            )));
        }
        if let Some(adjacent) = self.last_window_adjacent {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(450))
                .set_window_adjacent(adjacent)
                .await;
        }
        if let Some(ref theme_req) = self.last_theme_req {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(600))
                .set_theme(theme_req)
                .await;
        }
        Ok(pid)
    }

    pub(crate) async fn ensure_subscriber(&mut self) {
        if self
            .sub_task
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let client = self.client().with_timeout(Duration::from_secs(2));
        let Ok(mut subscriber) = client.subscribe().await else {
            return;
        };

        let latest_color_field = Arc::clone(&self.latest_color_field);
        let color_field_notify = Arc::clone(&self.color_field_notify);
        let pending_rail_events = Arc::clone(&self.pending_rail_events);
        let rail_event_notify = Arc::clone(&self.rail_event_notify);

        self.sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                match event {
                    StageEvent::ColorFieldUpdated { .. } => {
                        if let Ok(mut slot) = latest_color_field.lock() {
                            *slot = Some(event);
                        }
                        color_field_notify.notify_one();
                    }
                    StageEvent::RailAction { .. } | StageEvent::NeedTrayIcon { .. } => {
                        if let Ok(mut queue) = pending_rail_events.lock() {
                            if queue.len() >= 128 {
                                queue.pop_front();
                            }
                            queue.push_back(event);
                        }
                        rail_event_notify.notify_one();
                    }
                    StageEvent::WallpaperLoaded { .. } | StageEvent::AdaptiveFadeChanged { .. } => {}
                }
            }
        }));
    }

    /// Ensure `niridesk-stage` and its event subscriber are running, then send `LoadWallpaper`.
    ///
    /// Subscribes **before** `LoadWallpaper` so fast `ColorFieldUpdated` broadcasts are never lost.
    pub(crate) async fn send_load(
        &mut self,
        item_key: &str,
        image_path: &Path,
        output_name: Option<&str>,
        display: StageDisplayPrefs,
    ) -> Result<u32, WallpaperError> {
        let was_spawned_before = self.spawned_by_self;
        let pid = self.ensure_running().await?;
        self.ensure_subscriber().await;

        if let Err(err) = self.client().load_wallpaper(image_path, display).await {
            // Do not leave a freshly auto-spawned wallpaper-only daemon idling with no loaded wallpaper.
            if !was_spawned_before
                && self.spawned_by_self
                && self.active.is_none()
                && !self.rail_running
            {
                self.shutdown(false).await;
            }
            return Err(err);
        }

        if let Some(adjacent) = self.last_window_adjacent {
            let _ = self
                .client()
                .with_timeout(Duration::from_millis(450))
                .set_window_adjacent(adjacent)
                .await;
        }

        self.active = Some(ActiveStageState {
            pid,
            item_key: item_key.to_string(),
            image_path: image_path.to_path_buf(),
            output_name: output_name.map(ToOwned::to_owned),
        });
        Ok(pid)
    }

    pub(crate) async fn set_display_prefs(
        &self,
        display: StageDisplayPrefs,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.is_active() {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .set_display_prefs(display)
            .await
    }

    pub(crate) async fn set_theme(&mut self, req: &StageRequest) -> Result<(), WallpaperError> {
        match req {
            StageRequest::SetTheme { .. } => {
                self.last_theme_req = Some(req.clone());
            }
            StageRequest::SetRailEdge { edge } => {
                if matches!(edge.as_str(), "left" | "right" | "top" | "bottom") {
                    self.desired_edge = edge.clone();
                }
            }
            _ => {}
        }
        if !self.enabled || (!self.is_active() && !self.rail_running) {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .set_theme(req)
            .await
    }

    pub(crate) async fn set_window_adjacent(&mut self, adjacent: bool) {
        self.last_window_adjacent = Some(adjacent);
        if !self.enabled || (!self.is_active() && !self.rail_running) {
            return;
        }
        let _ = self
            .client()
            .with_timeout(Duration::from_millis(450))
            .set_window_adjacent(adjacent)
            .await;
    }

    pub(crate) async fn send_stage_request(&self, req: &StageRequest) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        match self
            .client()
            .with_timeout(Duration::from_millis(450))
            .send_request(req)
            .await?
        {
            StageResponse::Ok { .. } | StageResponse::Pong { .. } | StageResponse::Subscribed => {
                Ok(())
            }
            StageResponse::Error { message } => Err(WallpaperError::Io(io::Error::other(message))),
        }
    }

    pub(crate) async fn sync_rail_state(
        &self,
        state: &StageRailState,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(450))
            .sync_rail_state(state)
            .await
    }

    pub(crate) async fn upload_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) -> Result<(), WallpaperError> {
        if !self.enabled || !self.rail_running {
            return Ok(());
        }
        self.client()
            .with_timeout(Duration::from_millis(600))
            .upload_tray_icon(icon_hash, width, height, rgba_b64)
            .await
    }

    /// Clear ONLY Stage's wallpaper surface when `StageRole::Full` hosts the live optical rail
    /// (preserving the rail seamlessly across `Static -> Video` or `Static -> SVG` switches), or
    /// fall back to full daemon shutdown when running in legacy `--role wallpaper` mode.
    pub(crate) async fn clear_wallpaper_or_shutdown(&mut self, include_external_active: bool) {
        if self.rail_running {
            let had_wallpaper = self.active.take().is_some();
            if self.enabled && had_wallpaper {
                let _ = self
                    .client()
                    .with_timeout(Duration::from_millis(450))
                    .clear_wallpaper()
                    .await;
            }
            return;
        }
        self.shutdown(include_external_active).await;
    }

    pub(crate) async fn shutdown(&mut self, include_external_active: bool) {
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        let spawned_by_self = self.spawned_by_self;
        let spawned_pid = self.spawned_pid;
        let active = self.active.take();
        let was_rail_running = self.rail_running;
        self.rail_running = false;
        self.rail_pid = None;
        self.active_role = None;
        self.rail_exit_pending = false;
        let should_send_shutdown = self.enabled
            && (spawned_by_self
                || (include_external_active && (active.is_some() || was_rail_running)));

        if should_send_shutdown {
            let client = self.client().with_timeout(Duration::from_millis(450));
            let _ = client.shutdown().await;

            if spawned_by_self {
                if let Some(pid) = spawned_pid
                    && pid > 1
                    && pid != std::process::id()
                {
                    let deadline = Instant::now() + Duration::from_millis(350);
                    while Instant::now() < deadline && is_process_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    if is_process_alive(pid) {
                        // Never SIGSTOP `niridesk-stage`; SIGTERM triggers clean EGL teardown.
                        // SAFETY: `pid` is our own self-spawned `niridesk-stage` process (`> 1`, != self).
                        unsafe {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                        let term_deadline = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < term_deadline && is_process_alive(pid) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                    if !is_process_alive(pid) {
                        remove_stale_non_symlink_socket(&self.socket);
                    }
                }
                let _ = fs::remove_file(runtime_stage_pid_path());
            }
        }

        if spawned_by_self {
            self.spawned_by_self = false;
            self.spawned_pid = None;
        }
    }
}
