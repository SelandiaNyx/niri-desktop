//! Native `zwlr_layer_shell_v1` multi-output fractional-scale Wayland wallpaper daemon
//! integrating `libmpv`, `EGL 1.5` / `GLES 3.2` GPU crossfade, and the NDJSON Unix socket IPC.

use std::ffi::c_void;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;

use thiserror::Error;

use crate::crossfade::DEFAULT_CROSSFADE_MS;
use crate::fit::WallpaperLayer;
use crate::ipc::{IpcError, LoadRequest, default_socket_path};
use crate::renderer::RenderError;

mod app_commands;
mod app_render;
mod event_loop;
mod harness_and_tests;
mod managed;
mod output_state;

pub use event_loop::run_daemon;
pub use harness_and_tests::HeadlessDaemonHarness;

use app_commands::DaemonApp;
use output_state::{WaylandOutputState, apply_layer_to_output};

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("Wayland connection failed: {0}")]
    WaylandConnect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    WaylandDispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire error: {0}")]
    WaylandBackend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("EGL/GLES renderer error: {0}")]
    Render(#[from] RenderError),

    #[error("IPC server error: {0}")]
    Ipc(#[from] IpcError),

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Startup configuration for `niridesk-wallpaperd`.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Set only for a dedicated renderer launched directly by Shell.
    pub managed_parent: Option<niridesk_ipc::renderer::RendererPeer>,
    pub socket_path: PathBuf,
    pub default_layer: WallpaperLayer,
    pub default_hwdec: String,
    pub default_crossfade_ms: u64,
    pub initial_wallpaper: Option<LoadRequest>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            managed_parent: None,
            socket_path: default_socket_path(),
            default_layer: WallpaperLayer::Background,
            default_hwdec: "vaapi".to_string(),
            default_crossfade_ms: DEFAULT_CROSSFADE_MS,
            initial_wallpaper: None,
        }
    }
}

/// Canonical 17-character Unicode Bidi / zero-width format character predicate.
pub(super) fn is_bidi_format_char(c: char) -> bool {
    niridesk_design::tokens::is_bidi_format_char(c)
}

/// Create a non-blocking `O_CLOEXEC | O_NONBLOCK` wakeup pipe `(read_end, write_end)`.
pub(super) fn create_wakeup_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1_i32; 2];
    // SAFETY: `pipe2` initializes both file descriptors atomically with `O_CLOEXEC | O_NONBLOCK`.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Both fds are freshly created and owned by us.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

pub(super) fn drain_wakeup_pipe(fd: RawFd) {
    let mut buf = [0_u8; 64];
    loop {
        // SAFETY: Reading from non-blocking wakeup pipe into local stack buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}
