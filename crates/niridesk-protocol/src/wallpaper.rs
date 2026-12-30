//! NDJSON wallpaper service payloads, canonical names and parsing aliases.
//! No Wayland or media-decoder dependencies. The daemon maps layers to Wayland
//! at the point of use. IPC owns framing, socket ownership and reply channels.

use serde::{Deserialize, Serialize};

mod managed;
pub use managed::{
    MANAGED_VERSION, ManagedAssignment, ManagedChange, ManagedOutput, ManagedPhase, ManagedRequest,
    ManagedState,
};

/// Default transition duration and the maximum accepted by the renderer.
pub const DEFAULT_CROSSFADE_MS: u64 = 300;
pub const MAX_CROSSFADE_MS: u64 = 5_000;

/// Target `zwlr_layer_shell_v1` layer for wallpaper surfaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperLayer {
    /// Compositor background layer (`Niri` `place-within-backdrop` / behind overview).
    #[default]
    Background,
    /// Bottom shell layer (just above background, below tiled windows).
    Bottom,
}

impl WallpaperLayer {
    /// Parse a layer name, matching `WallpaperEnginePrefs::sanitized_layer()` semantics.
    /// Defaults to `Background` for `"background"` and `Bottom` for `"bottom"`;
    /// returns `None` for unrecognized values.
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "background" | "bg" => Some(Self::Background),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    /// Sanitize an arbitrary string to a valid layer (defaults to `Background`).
    pub fn parse_lossy(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self::Background)
    }

    /// Canonical wire/CLI string (`"background"` or `"bottom"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Bottom => "bottom",
        }
    }
}

/// Supported wallpaper display/aspect-ratio adaptation modes across resolutions.
///
/// Variant names and parsing aliases match `niridesk_sys::wallpaper_engine::WallpaperFitMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFitMode {
    /// Automatically choose `Cover` when aspect ratios are close (`<= 1.25x` mismatch)
    /// and `Contain` when wildly different (e.g. portrait/square on 16:9).
    #[default]
    Auto,
    /// Proportional fill covering the entire display edge-to-edge (may crop excess margins).
    Cover,
    /// Proportional fit showing 100% of the wallpaper with no cropping.
    Contain,
    /// Non-proportional stretch filling the exact display bounds.
    Stretch,
    /// Native 1:1 centered size (scaled down proportionally if larger than the display).
    Center,
}

impl WallpaperFitMode {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Cover,
        Self::Contain,
        Self::Stretch,
        Self::Center,
    ];

    /// Parse a fit mode string (matching `niridesk-sys` aliases).
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "smart" | "adaptive" | "" => Self::Auto,
            "cover" | "fill" | "crop" => Self::Cover,
            "contain" | "fit" | "letterbox" | "inside" => Self::Contain,
            "stretch" | "fill-stretch" | "fill_stretch" | "distort" => Self::Stretch,
            "center" | "original" | "original_center" | "none" | "unscaled" => Self::Center,
            _ => Self::Auto,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cover => "cover",
            Self::Contain => "contain",
            Self::Stretch => "stretch",
            Self::Center => "center",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Image,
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
    /// Versioned, conditional operations. Independent daemons retain their
    /// original Load/Status/Shutdown contract.
    Managed {
        request: ManagedRequest,
    },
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
    Managed {
        state: ManagedState,
    },
    Ok {
        message: String,
    },
    Pong {
        pid: u32,
        version: String,
    },
    Status(DaemonStatus),
    Subscribed,
    Error {
        message: String,
    },
    ManagedOutputs {
        state: ManagedState,
        outputs: Vec<ManagedOutput>,
    },
}

/// Asynchronous NDJSON push events streamed to `Subscribe` clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WallpaperEvent {
    /// Emitted immediately upon native `MPV_EVENT_END_FILE` with `MPV_END_FILE_REASON_EOF`.
    VideoEof {
        output: String,
        path: String,
    },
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
