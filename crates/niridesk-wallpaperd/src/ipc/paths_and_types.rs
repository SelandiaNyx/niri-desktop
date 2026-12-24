//! Private socket path resolution, IPC error taxonomy, and NDJSON request/response/event types
//! for `niridesk-wallpaperd`.
//!
//! Never falls back to world-writable `/tmp`: prefers `$XDG_RUNTIME_DIR`, then verified `0o700`
//! `/run/user/<uid>`, then `$XDG_STATE_HOME` / `$HOME/.local/state/niridesk-wallpaperd/`.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::AtomicU64;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::oneshot;

use crate::crossfade::DEFAULT_CROSSFADE_MS;
use crate::fit::{WallpaperFitMode, WallpaperLayer};
use crate::image_decode::MediaKind;

/// Canonical socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_FILENAME: &str = "niridesk-wallpaperd.sock";

/// Safety cap for a single incoming NDJSON request line (64 KiB).
pub(super) const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

pub(super) static BIND_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn current_uid() -> u32 {
    // SAFETY: `getuid()` is thread-safe and infallible.
    unsafe { libc::getuid() }
}

fn current_unix_home_dir() -> Option<PathBuf> {
    let uid = current_uid();
    // SAFETY: `libc::passwd` is a plain C struct safe to zero-initialize before `getpwuid_r`.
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
/// `$XDG_STATE_HOME/niridesk-wallpaperd/` or `$HOME/.local/state/niridesk-wallpaperd/`.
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
            .join("niridesk-wallpaperd")
            .join(DEFAULT_SOCKET_FILENAME));
    }
    if let Some(home) = env::var_os("HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(current_unix_home_dir)
    {
        return Ok(home
            .join(".local/state/niridesk-wallpaperd")
            .join(DEFAULT_SOCKET_FILENAME));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "cannot resolve private IPC socket directory (XDG_RUNTIME_DIR, /run/user/<uid>, XDG_STATE_HOME, and HOME are all unavailable)",
    ))
}

/// Resolve the default IPC socket path: `$XDG_RUNTIME_DIR/niridesk-wallpaperd.sock`, falling back
/// to `/run/user/<uid>/niridesk-wallpaperd.sock` (never shared `/tmp`).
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

    #[error("another niridesk-wallpaperd instance is already listening at {0}")]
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
