//! Error types shared across `niridesk-capture`.

use std::io;

use niridesk_wayland::ScreencopyError;
use thiserror::Error;

/// Unified error type for capture, annotation rendering, image I/O, clipboard, OCR, and CLI parsing.
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("Wayland screencopy error: {0}")]
    Screencopy(#[from] ScreencopyError),

    #[error("Cairo rendering error: {0}")]
    Cairo(#[from] cairo::Error),

    #[error("Cairo surface borrow error: {0}")]
    CairoBorrow(#[from] cairo::BorrowError),

    #[error("PNG I/O error: {0}")]
    CairoIo(#[from] cairo::IoError),

    #[error("filesystem or process I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("capture cancelled by user")]
    Cancelled,

    #[error("invalid CLI arguments: {0}")]
    Cli(String),

    #[error("required system tool not found in PATH: {0}")]
    MissingTool(String),

    #[error("external command failed: {0}")]
    CommandFailed(String),

    #[error("image decode/encode error: {0}")]
    Image(String),

    #[error("no focused window available for window capture")]
    NoFocusedWindow,

    #[error("window selection timed out")]
    WindowPickTimeout,

    #[error("selected window is unavailable or protected")]
    WindowUnavailable,

    #[error("the compositor does not offer isolated window capture without a clipboard copy")]
    WindowCopyRequired,

    #[error("GTK display unavailable (cannot launch interactive overlay in headless session)")]
    NoDisplay,

    #[error("self-test verification failed: {0}")]
    SelfTest(String),
}
