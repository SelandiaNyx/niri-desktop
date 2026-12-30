//! Dynamic DRM render-node discovery, GPU/software encoder selection, and `ffmpeg` CLI builder
//! for the pure-Rust `niridesk-capture record` screen recorder.
//!
//! Decomposed into cohesive submodules under `crates/niridesk-capture/src/recorder/encoder/`:
//! - `process_utils`: bounded anonymous output and executable resolution for the FFmpeg probe.
//! - `discovery_and_args`: numeric `renderD*` discovery, strict vendor-aware encoder selection
//!   (never mis-selecting NVENC on non-NVIDIA hosts), option-injection-safe `ffmpeg` argv builder.
//! - `synthetic`: bounded, descriptor-only MP4 self-test independent of the display and GPU.
//! - `tests`: unit tests covering discovery order, encoder fallback, guards, and timeouts.

mod discovery_and_args;
mod process_utils;
mod synthetic;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

pub(super) use discovery_and_args::to_descriptor;
pub use discovery_and_args::{
    build_ffmpeg_record_args, discover_primary_render_node, discover_render_node_in,
    ffmpeg_encoders_contains, select_encoder_backend,
};
pub use process_utils::probe_ffmpeg_encoders;
pub(super) use process_utils::{MAX_FFMPEG_STDERR_BYTES, SANITIZED_PATH, resolve_bin_in_abs_path};
pub use synthetic::verify_synthetic_encode_mp4;

/// Recording target mode requested on the `niridesk-capture record` command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordTargetArg {
    /// Capture primary/first Wayland output (`zwlr_screencopy_manager_v1`).
    Screen,
    /// Acquire stream authorization via XDG Desktop Portal ScreenCast (`org.freedesktop.portal.ScreenCast`).
    Portal,
    /// Ask the system picker for one window. Never crop the screen to infer a window.
    FocusedWindow,
    /// Capture a named Wayland connector output (e.g. `"HDMI-A-1"` or `"eDP-1"`).
    Output(String),
}

impl RecordTargetArg {
    pub fn from_cli_str(raw: &str) -> Self {
        match raw.trim() {
            "screen" | "all" => Self::Screen,
            "portal" => Self::Portal,
            "focused" | "window" => Self::FocusedWindow,
            other => Self::Output(other.to_string()),
        }
    }

    pub fn as_cli_str(&self) -> &str {
        match self {
            Self::Screen => "screen",
            Self::Portal => "portal",
            Self::FocusedWindow => "focused",
            Self::Output(name) => name.as_str(),
        }
    }
}

/// Requested output video codec.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordCodecArg {
    #[default]
    Auto,
    Av1,
    Hevc,
    H264,
}

impl RecordCodecArg {
    pub fn from_cli_str(raw: &str) -> Result<Self, CaptureError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "av1" => Ok(Self::Av1),
            "hevc" | "h265" => Ok(Self::Hevc),
            "h264" | "avc" => Ok(Self::H264),
            other => Err(CaptureError::Cli(format!(
                "invalid --codec '{other}' (expected auto, av1, hevc, or h264)"
            ))),
        }
    }

    pub const fn as_cli_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }
}

/// Resolved hardware or software encoding backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareEncoderBackend {
    Vaapi,
    Nvenc,
    SoftwareX264,
}

impl HardwareEncoderBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vaapi => "vaapi",
            Self::Nvenc => "nvenc",
            Self::SoftwareX264 => "software_x264",
        }
    }
}

/// Complete encoder selection emitted by [`select_encoder_backend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderSelection {
    pub backend: HardwareEncoderBackend,
    pub ffmpeg_encoder: String,
    pub render_node: Option<PathBuf>,
    pub driver: Option<String>,
    pub requested_codec: RecordCodecArg,
}

/// Pure specification used to render an `ffmpeg` recording command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegRecordSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output_path: PathBuf,
    pub selection: EncoderSelection,
    pub include_desktop_audio: bool,
    pub include_microphone: bool,
    pub desktop_audio_source: String,
    pub microphone_source: String,
}
