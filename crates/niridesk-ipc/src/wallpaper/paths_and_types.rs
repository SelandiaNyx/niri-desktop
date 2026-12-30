//! Private socket path resolution, IPC error taxonomy, and NDJSON request/response/event types
//! for `niridesk-wallpaperd`.
//!
//! Never falls back to world-writable `/tmp`: prefers `$XDG_RUNTIME_DIR`, then verified `0o700`
//! `/run/user/<uid>`, then `$XDG_STATE_HOME` / `$HOME/.local/state/niridesk-wallpaperd/`.

use std::io;
use std::path::PathBuf;

pub use niridesk_fs::sockets::{
    DEFAULT_WALLPAPER_SOCKET_FILENAME as DEFAULT_SOCKET_FILENAME,
    default_wallpaper_socket_path as default_socket_path,
    resolve_default_wallpaper_socket_path as resolve_default_socket_path,
};

use thiserror::Error;
use tokio::sync::oneshot;

pub use niridesk_protocol::wallpaper::{
    DaemonStatus, IpcRequest, IpcResponse, LoadRequest, ManagedRequest, ManagedState, OutputStatus,
    SetFitModeRequest, WallpaperEvent,
};

/// Safety cap for a single incoming NDJSON request line (64 KiB).
pub(super) const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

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

/// Command envelope forwarded from the async IPC server to the daemon main loop.
pub struct IncomingIpcCommand {
    pub request: IpcRequest,
    /// The kernel supplies the caller identity. A legacy daemon can still
    /// serve standalone clients on systems without peer pidfd support.
    pub caller: Option<crate::renderer::RendererPeer>,
    pub reply_tx: oneshot::Sender<IpcResponse>,
}
