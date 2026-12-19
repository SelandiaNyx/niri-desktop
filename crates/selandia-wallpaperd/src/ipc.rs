//! NDJSON Unix-domain socket IPC protocol (`$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`),
//! async server bridge, and ergonomic `WallpaperdClient` / `WallpaperdSubscriber`.

use std::env;
use std::ffi::CStr;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};

use crate::crossfade::DEFAULT_CROSSFADE_MS;
use crate::fit::{WallpaperFitMode, WallpaperLayer};
use crate::image_decode::MediaKind;

/// Canonical socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_FILENAME: &str = "selandia-wallpaperd.sock";

/// Safety cap for a single incoming NDJSON request line (64 KiB).
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

/// Maximum simultaneous connected IPC clients (command + subscriber) to prevent unbounded task growth.
const MAX_CONCURRENT_IPC_CLIENTS: usize = 32;

/// Per-request read timeout for non-subscribed IPC connections so idle/stalled clients release slots.
const IPC_CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Write timeout so a slow/stalled reader cannot wedge IPC handlers or subscriber tasks.
const IPC_CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout when probing whether an existing socket path belongs to a live daemon.
const STALE_SOCKET_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

static BIND_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

fn current_uid() -> u32 {
    // SAFETY: `getuid()` is thread-safe and infallible.
    unsafe { libc::getuid() }
}

fn current_unix_home_dir() -> Option<PathBuf> {
    let uid = current_uid();
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut cap = 4096_usize;
    const MAX_CAP: usize = 1024 * 1024;
    loop {
        let mut buf = vec![0_u8; cap];
        // SAFETY: `pwd`, `buf`, and `result` are valid allocations for `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE {
            cap = cap.checked_mul(2)?;
            if cap > MAX_CAP {
                return None;
            }
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pwd.pw_dir` points to a NUL-terminated C string inside `buf`.
        let dir = unsafe { CStr::from_ptr(pwd.pw_dir) }
            .to_string_lossy()
            .into_owned();
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
}

/// Strictly resolve a private per-user IPC socket path without ever falling back to world-writable
/// `/tmp`: prefers `$XDG_RUNTIME_DIR`, then verified `0700` `/run/user/<uid>`, then
/// `$XDG_STATE_HOME/selandia-wallpaperd/` or `$HOME/.local/state/selandia-wallpaperd/`.
pub fn resolve_default_socket_path() -> io::Result<PathBuf> {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir).join(DEFAULT_SOCKET_FILENAME));
    }
    let uid = current_uid();
    let run_user = PathBuf::from(format!("/run/user/{uid}"));
    if let Ok(meta) = fs::symlink_metadata(&run_user)
        && meta.file_type().is_dir()
        && meta.uid() == uid
        && (meta.mode() & 0o077) == 0
    {
        return Ok(run_user.join(DEFAULT_SOCKET_FILENAME));
    }
    if let Some(state) = env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(state)
            .join("selandia-wallpaperd")
            .join(DEFAULT_SOCKET_FILENAME));
    }
    if let Some(home) = env::var_os("HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(current_unix_home_dir)
    {
        return Ok(home
            .join(".local/state/selandia-wallpaperd")
            .join(DEFAULT_SOCKET_FILENAME));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "cannot resolve private IPC socket directory (XDG_RUNTIME_DIR, /run/user/<uid>, XDG_STATE_HOME, and HOME are all unavailable)",
    ))
}

/// Resolve the default IPC socket path: `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`, falling back
/// to `/run/user/<uid>/selandia-wallpaperd.sock` (never shared `/tmp`).
pub fn default_socket_path() -> PathBuf {
    resolve_default_socket_path()
        .unwrap_or_else(|_| PathBuf::from(format!("/run/user/{}/{DEFAULT_SOCKET_FILENAME}", current_uid())))
}

/// Normalize output selectors: `None`, `""`, `"ALL"`, `"*"` all mean "all outputs".
pub fn normalize_output_target(output: Option<&str>) -> Option<String> {
    let trimmed = output?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") || trimmed == "*" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("another selandia-wallpaperd instance is already listening at {0}")]
    AlreadyRunning(PathBuf),

    #[error("refusing to unlink symlink at socket path {0}")]
    RefusedSymlink(PathBuf),

    #[error("IPC request line exceeded {MAX_IPC_LINE_BYTES} byte limit")]
    LineTooLong,

    #[error("daemon returned error: {0}")]
    DaemonError(String),

    #[error("unexpected IPC response: {0}")]
    UnexpectedResponse(String),

    #[error("daemon closed IPC connection before responding")]
    ConnectionClosed,
}

/// Request payload for loading a video or static image wallpaper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadRequest {
    /// Filesystem path to the video or static image file.
    pub path: String,
    /// Optional target Wayland output name (e.g. `"HDMI-A-1"`). `None` or `"ALL"` targets all outputs.
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub fit_mode: Option<WallpaperFitMode>,
    #[serde(default)]
    pub align_x: Option<f64>,
    #[serde(default)]
    pub align_y: Option<f64>,
    #[serde(default)]
    pub zoom: Option<f64>,
    #[serde(default)]
    pub bg_color: Option<String>,
    #[serde(default)]
    pub blur_backdrop: Option<bool>,
    /// When `true` (`PlaylistTrigger::Finished` mode), plays once with `loop-file=no` and
    /// emits `WallpaperEvent::VideoEof { output, path }` on natural `MPV_END_FILE_REASON_EOF`.
    #[serde(default)]
    pub finite_playback: Option<bool>,
    #[serde(default)]
    pub paused: Option<bool>,
    #[serde(default)]
    pub volume: Option<u8>,
    #[serde(default)]
    pub muted: Option<bool>,
    #[serde(default)]
    pub speed: Option<f64>,
    #[serde(default)]
    pub hwdec: Option<String>,
    /// GPU crossfade duration in milliseconds (defaults to `300ms`).
    #[serde(default)]
    pub crossfade_ms: Option<u64>,
    #[serde(default)]
    pub layer: Option<WallpaperLayer>,
    /// Optional static preview image fallback if a video cannot be opened.
    #[serde(default)]
    pub fallback_image: Option<String>,
}

impl LoadRequest {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            output: None,
            fit_mode: None,
            align_x: None,
            align_y: None,
            zoom: None,
            bg_color: None,
            blur_backdrop: None,
            finite_playback: None,
            paused: None,
            volume: None,
            muted: None,
            speed: None,
            hwdec: None,
            crossfade_ms: Some(DEFAULT_CROSSFADE_MS),
            layer: None,
            fallback_image: None,
        }
    }
}

/// Request payload for live fit-mode / alignment / zoom / background / playback updates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetFitModeRequest {
    pub fit_mode: WallpaperFitMode,
    #[serde(default)]
    pub align_x: Option<f64>,
    #[serde(default)]
    pub align_y: Option<f64>,
    #[serde(default)]
    pub zoom: Option<f64>,
    #[serde(default)]
    pub bg_color: Option<String>,
    #[serde(default)]
    pub blur_backdrop: Option<bool>,
    #[serde(default)]
    pub finite_playback: Option<bool>,
    #[serde(default)]
    pub output: Option<String>,
}

/// NDJSON IPC client-to-daemon command enum.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Load(LoadRequest),
    SetPaused {
        paused: bool,
        #[serde(default)]
        output: Option<String>,
    },
    SetAudio {
        #[serde(default)]
        muted: Option<bool>,
        #[serde(default)]
        volume: Option<u8>,
        #[serde(default)]
        output: Option<String>,
    },
    SetSpeed {
        speed: f64,
        #[serde(default)]
        output: Option<String>,
    },
    SetFitMode(SetFitModeRequest),
    SetLayer {
        layer: WallpaperLayer,
        #[serde(default)]
        output: Option<String>,
    },
    Status,
    Ping,
    Subscribe,
    Shutdown,
}

/// Per-output live state returned in `DaemonStatus`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputStatus {
    pub name: String,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_120: u32,
    pub layer: WallpaperLayer,
    pub active_path: Option<String>,
    pub media_kind: Option<MediaKind>,
    pub media_width: Option<u32>,
    pub media_height: Option<u32>,
    pub requested_fit_mode: WallpaperFitMode,
    pub effective_fit_mode: WallpaperFitMode,
    pub paused: bool,
    pub muted: bool,
    pub volume: u8,
    pub speed: f64,
    pub finite_playback: bool,
    pub requested_hwdec: String,
    pub active_hwdec: Option<String>,
    pub crossfade_active: bool,
    pub frame_callbacks_active: bool,
}

/// Full daemon runtime snapshot returned by `IpcRequest::Status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: String,
    pub socket_path: String,
    pub headless: bool,
    pub default_hwdec: String,
    pub default_layer: WallpaperLayer,
    pub crossfade_ms: u64,
    pub outputs: Vec<OutputStatus>,
}

/// NDJSON IPC daemon-to-client synchronous reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok { message: String },
    Pong { pid: u32, version: String },
    Status(DaemonStatus),
    Subscribed,
    Error { message: String },
}

/// Asynchronous NDJSON push events streamed to `Subscribe` clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WallpaperEvent {
    /// Emitted immediately upon native `MPV_EVENT_END_FILE` with `MPV_END_FILE_REASON_EOF`.
    VideoEof { output: String, path: String },
    MediaLoaded {
        output: String,
        path: String,
        kind: MediaKind,
        width: u32,
        height: u32,
    },
    MediaError {
        output: String,
        path: String,
        error: String,
    },
    PausedChanged {
        output: String,
        paused: bool,
    },
    OutputAdded {
        output: String,
        logical_width: u32,
        logical_height: u32,
        physical_width: u32,
        physical_height: u32,
        scale_120: u32,
    },
    OutputRemoved {
        output: String,
    },
    /// Emitted once per static image load or video first rendered frame with extracted OKLCH seeds
    /// and 4-edge `p95` luminance permille (`0..=1000`, `[top, bottom, left, right]`).
    ColorFieldUpdated {
        output: String,
        path: String,
        seeds_hex: Vec<String>,
        edge_luma_p95_permille: [u16; 4],
        mean_luma_permille: u16,
        scene_cut: bool,
    },
    ShuttingDown,
}

/// Command envelope forwarded from the async IPC server to the daemon main loop.
pub struct IncomingIpcCommand {
    pub request: IpcRequest,
    pub reply_tx: oneshot::Sender<IpcResponse>,
}

/// Prepare and bind a private (`0o600`) Unix socket listener without a permission race:
/// - creates missing parent directories with `0o700`,
/// - refuses symlinks, non-socket files, and sockets owned by another UID,
/// - only unlinks a stale socket when `connect` returns `ConnectionRefused`/`NotFound`
///   (never on transient timeout under load),
/// - stages the bind inside a `0o700` sibling directory and atomically renames into place if the
///   target parent directory is group/world-accessible (zero `umask` mutation, zero race window).
pub async fn bind_private_socket(socket_path: &Path) -> Result<UnixListener, IpcError> {
    let uid = current_uid();
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }

    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() {
            return Err(IpcError::RefusedSymlink(socket_path.to_path_buf()));
        }
        if !meta.file_type().is_socket() {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "refusing to unlink non-socket path {}",
                    socket_path.display()
                ),
            )));
        }
        if meta.uid() != uid {
            return Err(IpcError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to unlink socket owned by another UID at {}",
                    socket_path.display()
                ),
            )));
        }
        // Probe if a live daemon is listening; ONLY treat `ConnectionRefused`/`NotFound` as stale.
        match tokio::time::timeout(STALE_SOCKET_PROBE_TIMEOUT, UnixStream::connect(socket_path))
            .await
        {
            Ok(Ok(_)) | Err(_) => {
                return Err(IpcError::AlreadyRunning(socket_path.to_path_buf()));
            }
            Ok(Err(err))
                if err.kind() == io::ErrorKind::ConnectionRefused
                    || err.kind() == io::ErrorKind::NotFound =>
            {
                fs::remove_file(socket_path)?;
            }
            Ok(Err(err)) => return Err(IpcError::Io(err)),
        }
    }

    let parent_meta = fs::metadata(parent)?;
    let parent_is_private = parent_meta.uid() == uid && (parent_meta.mode() & 0o077) == 0;
    if parent_is_private {
        let listener = UnixListener::bind(socket_path)?;
        fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
        return Ok(listener);
    }

    // Shared parent dir (e.g., explicit `--socket /tmp/custom.sock`): bind inside a private
    // `0o700` sibling directory, set `0o600`, then atomically rename into `socket_path` so no
    // other local user can connect between `bind()` and `chmod(0600)`.
    let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = parent.join(format!(
        ".selandia-wp-bind-{}-{seq}",
        std::process::id()
    ));
    DirBuilder::new().mode(0o700).create(&stage_dir)?;
    let staged_sock = stage_dir.join("s");
    let res = (|| -> Result<UnixListener, IpcError> {
        let listener = UnixListener::bind(&staged_sock)?;
        fs::set_permissions(&staged_sock, fs::Permissions::from_mode(0o600))?;
        fs::rename(&staged_sock, socket_path)?;
        Ok(listener)
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    res
}

/// Remove `socket_path` on shutdown only if it still refers to the exact `(dev, ino)` socket
/// inode we bound at startup (prevents deleting a replacement daemon's socket).
fn remove_owned_socket_if_matching(socket_path: &Path, expected_id: Option<(u64, u64)>) {
    let Some((exp_dev, exp_ino)) = expected_id else {
        return;
    };
    if let Ok(meta) = fs::symlink_metadata(socket_path)
        && meta.file_type().is_socket()
        && meta.dev() == exp_dev
        && meta.ino() == exp_ino
    {
        let _ = fs::remove_file(socket_path);
    }
}

/// Wake a `poll(2)`-driven daemon loop by writing a single non-blocking byte to a pipe fd.
fn trigger_wakeup_fd(fd: Option<RawFd>) {
    if let Some(raw_fd) = fd {
        let byte = [1_u8];
        // SAFETY: Writing 1 byte to a non-blocking pipe owned by the daemon lifecycle.
        unsafe {
            let _ = libc::write(raw_fd, byte.as_ptr().cast::<libc::c_void>(), 1);
        }
    }
}

/// Run the NDJSON Unix socket accept loop until `shutdown_rx` signals `true`.
/// Enforces a hard cap of `MAX_CONCURRENT_IPC_CLIENTS` simultaneous connections and removes the
/// socket path on exit only if its `(dev, ino)` still matches the bound socket.
pub async fn run_ipc_server(
    listener: UnixListener,
    socket_path: PathBuf,
    cmd_tx: mpsc::UnboundedSender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<RawFd>,
) {
    let bound_id = fs::symlink_metadata(&socket_path)
        .ok()
        .filter(|m| m.file_type().is_socket())
        .map(|m| (m.dev(), m.ino()));
    let client_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_IPC_CLIENTS));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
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
                        tokio::spawn(async move {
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

    remove_owned_socket_if_matching(&socket_path, bound_id);
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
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

    let text = String::from_utf8_lossy(buf).trim().to_string();
    Ok(Some(text))
}

async fn write_ndjson<W: AsyncWriteExt + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    bytes.push(b'\n');
    tokio::time::timeout(IPC_CLIENT_WRITE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "IPC write timed out"))?
}

async fn handle_ipc_connection(
    stream: UnixStream,
    cmd_tx: mpsc::UnboundedSender<IncomingIpcCommand>,
    event_tx: broadcast::Sender<WallpaperEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    wakeup_fd: Option<RawFd>,
) {
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(512);

    loop {
        let line = match tokio::time::timeout(
            IPC_CLIENT_READ_TIMEOUT,
            read_bounded_line(&mut reader, &mut line_buf),
        )
        .await
        {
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
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                let _ = write_ndjson(&mut writer, &WallpaperEvent::ShuttingDown).await;
                                return;
                            }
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
                let (reply_tx, reply_rx) = oneshot::channel();
                if cmd_tx
                    .send(IncomingIpcCommand {
                        request: other,
                        reply_tx,
                    })
                    .is_err()
                {
                    let _ = write_ndjson(
                        &mut writer,
                        &IpcResponse::Error {
                            message: "daemon event loop unavailable".to_string(),
                        },
                    )
                    .await;
                    return;
                }
                trigger_wakeup_fd(wakeup_fd);

                let resp = match tokio::time::timeout(Duration::from_secs(5), reply_rx).await {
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

/// Ergonomic async NDJSON client for controlling a running `selandia-wallpaperd` instance.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndjson_protocol_round_trips_all_requests_and_video_eof_event() {
        let requests = [
            IpcRequest::Ping,
            IpcRequest::Status,
            IpcRequest::Subscribe,
            IpcRequest::Shutdown,
            IpcRequest::Load(LoadRequest {
                path: "/wallpapers/miku.mp4".to_string(),
                output: Some("HDMI-A-1".to_string()),
                fit_mode: Some(WallpaperFitMode::Cover),
                finite_playback: Some(true),
                crossfade_ms: Some(300),
                ..LoadRequest::new("/wallpapers/miku.mp4")
            }),
            IpcRequest::SetPaused {
                paused: true,
                output: None,
            },
            IpcRequest::SetAudio {
                muted: Some(true),
                volume: Some(60),
                output: Some("HDMI-A-1".to_string()),
            },
            IpcRequest::SetSpeed {
                speed: 1.25,
                output: None,
            },
            IpcRequest::SetFitMode(SetFitModeRequest {
                fit_mode: WallpaperFitMode::Contain,
                align_x: Some(0.0),
                align_y: Some(-0.2),
                zoom: Some(1.1),
                bg_color: Some("#0b0f14".to_string()),
                blur_backdrop: Some(true),
                finite_playback: Some(true),
                output: None,
            }),
            IpcRequest::SetLayer {
                layer: WallpaperLayer::Bottom,
                output: None,
            },
        ];

        for req in &requests {
            let line = serde_json::to_string(req).unwrap();
            assert!(!line.contains('\n'));
            let decoded: IpcRequest = serde_json::from_str(&line).unwrap();
            assert_eq!(&decoded, req);
        }

        let eof = WallpaperEvent::VideoEof {
            output: "HDMI-A-1".to_string(),
            path: "/wallpapers/miku.mp4".to_string(),
        };
        let eof_json = serde_json::to_string(&eof).unwrap();
        assert_eq!(
            eof_json,
            r#"{"event":"video_eof","output":"HDMI-A-1","path":"/wallpapers/miku.mp4"}"#
        );
        let decoded_eof: WallpaperEvent = serde_json::from_str(&eof_json).unwrap();
        assert_eq!(decoded_eof, eof);
    }

    #[tokio::test]
    async fn bind_private_socket_refuses_regular_file_and_sets_0600_without_tmp_fallback() {
        let dir = env::temp_dir().join(format!(
            "selandia-wp-ipc-unit-{}-{}",
            std::process::id(),
            BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Non-socket regular file must NOT be unlinked.
        let regular = dir.join("not-a-socket");
        fs::write(&regular, b"keep-me").unwrap();
        assert!(bind_private_socket(&regular).await.is_err());
        assert_eq!(fs::read(&regular).unwrap(), b"keep-me");

        // Staged bind inside a shared directory still yields a `0o600` socket accepting connects.
        let sock = dir.join("wp.sock");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let listener = bind_private_socket(&sock).await.unwrap();
        let meta = fs::symlink_metadata(&sock).unwrap();
        assert!(meta.file_type().is_socket());
        assert_eq!(meta.mode() & 0o777, 0o600);
        drop(listener);
        let _ = fs::remove_dir_all(&dir);

        // Default socket path must never fall back to shared `/tmp`.
        let def = default_socket_path();
        assert!(!def.starts_with("/tmp"));
    }
}
