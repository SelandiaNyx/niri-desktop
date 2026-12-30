//! Top-level NDJSON request, response, and event envelopes for `niridesk-stage`.

use serde::{Deserialize, Serialize};

use super::overlays::{StageOsdState, StageOutputInfo, StageRailOutputPolicy, StageTooltipState};
use super::rail::{StageRailAction, StageRailState, default_dock_edge, default_rail_style};
use super::types::{StageDisplayPrefs, StageRole, default_true};

fn default_stage_chroma_scale() -> f32 {
    1.0
}

fn default_scale_120() -> u32 {
    120
}

/// NDJSON request message sent from clients to `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageRequest {
    Ping,
    LoadWallpaper {
        path: String,
        #[serde(default)]
        display: StageDisplayPrefs,
    },
    /// Hide/clear the `Layer::Background` wallpaper surface so `niridesk-wallpaperd` can present
    /// live video without terminating a `StageRole::Full` daemon hosting the optical rail.
    ClearWallpaper,
    /// Give a ready renderer the initial Full Stage background. Re-evaluate
    /// ownership on the dispatcher, even if a client already checked Ping.
    RetireDefaultWallpaper,
    /// Give up a particular image only while that exact source is still
    /// visible. Explicit ClearWallpaper remains available to older clients.
    RetireWallpaperImage {
        path: String,
    },
    SetDisplayPrefs {
        display: StageDisplayPrefs,
    },
    SetTheme {
        preset_id: String,
        dark: bool,
        #[serde(default)]
        eye_care: Option<String>,
        #[serde(default)]
        corner_profile: Option<String>,
        #[serde(default)]
        reduced_motion: bool,
        #[serde(default)]
        opacity_override: Option<f32>,
        #[serde(default)]
        optical_frost_ring: bool,
        #[serde(default)]
        dynamic_seed_hex: Option<String>,
        #[serde(default)]
        dynamic_variant: Option<String>,
        #[serde(default)]
        hue_nudge_deg: f32,
        #[serde(default = "default_stage_chroma_scale")]
        chroma_scale: f32,
    },
    SetWindowAdjacent {
        adjacent: bool,
    },
    SetRailEdge {
        edge: String,
    },
    /// Push updated workspaces, running apps, clock, telemetry, and hash-only tray metadata.
    SyncRailState {
        state: Box<StageRailState>,
    },
    /// Upload HiDPI RGBA8 pixels for one hash-keyed tray/app icon strictly on cache miss.
    UploadTrayIcon {
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    },
    /// Present or update the click-through optical `Micro-OSD` `Layer::Overlay`.
    ShowOsd {
        state: Box<StageOsdState>,
    },
    /// Immediately detach and hide the optical `Micro-OSD` `Layer::Overlay`.
    HideOsd,
    /// Present or glide-update the click-through optical `Rail Tooltip` `Layer::Overlay`.
    ShowTooltip {
        state: Box<StageTooltipState>,
    },
    /// Immediately detach and hide the optical `Rail Tooltip` `Layer::Overlay`.
    HideTooltip,
    /// Update `OutputManager` multi-monitor placement policy and compositor output hints.
    SetOutputPolicy {
        policy: StageRailOutputPolicy,
        #[serde(default)]
        primary_output: Option<String>,
        #[serde(default)]
        focused_output: Option<String>,
    },
    Subscribe,
    Shutdown,
    /// Read the policy actually held by this Stage and its submitted rail
    /// surfaces. This is separate from SetOutputPolicy's acceptance reply.
    InspectRailPlacement,
}

/// Evidence for the current set of rail surfaces. Submitted means EGL swap
/// succeeded for every target, not that a physical panel has scanned it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageRailPresentation {
    Pending,
    Hidden,
    Submitted,
    Fallback,
}

/// NDJSON synchronous response emitted by `niridesk-stage` for each [`StageRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageResponse {
    Pong {
        pid: u32,
        role: StageRole,
        bound_render_node: Option<String>,
        main_device_matches: bool,
        swap_interval: i32,
        active_wallpaper: Option<String>,
        window_adjacent: bool,
        adaptive_fade: f32,
        #[serde(default = "default_true")]
        wallpaper_visible: bool,
        #[serde(default)]
        rail_visible: bool,
        #[serde(default = "default_rail_style")]
        rail_style: String,
        #[serde(default = "default_dock_edge")]
        dock_edge: String,
        #[serde(default = "default_scale_120")]
        output_scale_120: u32,
        #[serde(default)]
        osd_visible: bool,
        #[serde(default)]
        tooltip_visible: bool,
        #[serde(default)]
        output_policy: StageRailOutputPolicy,
        #[serde(default)]
        outputs: Vec<StageOutputInfo>,
    },
    Ok {
        #[serde(default)]
        message: Option<String>,
    },
    Subscribed,
    Error {
        message: String,
    },
    RailPlacement {
        pid: u32,
        policy: StageRailOutputPolicy,
        primary_output: Option<String>,
        focused_output: Option<String>,
        presentation: StageRailPresentation,
    },
}

/// Asynchronous NDJSON event broadcast to all clients that sent [`StageRequest::Subscribe`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StageEvent {
    WallpaperLoaded {
        path: String,
        width: u32,
        height: u32,
    },
    ColorFieldUpdated {
        path: String,
        seeds_hex: Vec<String>,
        /// Edge 95th-percentile relative luminance in permille (`0..=1000`),
        /// ordered `[top, right, bottom, left]` to match `ThemeUniformBlock::edge_luma_p95`.
        edge_luma_p95_permille: [u16; 4],
        mean_luma_permille: u16,
        scene_cut: bool,
    },
    AdaptiveFadeChanged {
        window_adjacent: bool,
        adaptive_fade: f32,
    },
    /// User interaction on the Stage optical rail delegated back to `niridesk-shell`.
    RailAction { action: StageRailAction },
    /// Emitted strictly on cache miss or HiDPI scale change to request physical-sized icon pixels.
    NeedTrayIcon {
        item_id: String,
        icon_hash: u64,
        target_px: u16,
    },
}
