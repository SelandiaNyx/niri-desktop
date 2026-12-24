//! Shared data structures and color/dimension helpers for the Stage optical rail layout.

use niridesk_design::ResolvedTheme;

use crate::cli::StageEdge;
use crate::layout::{IntRect, StageSurfaceGeometry};

/// Interactive hit-target classification inside the Stage optical rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailHitTarget {
    Launcher,
    Workspace(u8),
    AppWindow(u64),
    Clock,
    Recording,
    CastPill,
    MediaCapsule,
    TelemetryCpu,
    TelemetryGpu,
    TelemetryMem,
    TelemetryNet,
    TrayItem(String),
    Volume,
    Network,
    Bluetooth,
    WirelessBattery,
    PerfMode,
    Notifications,
    AiDrawer,
    QuickDeck,
    CustomCapsule(String),
}

impl RailHitTarget {
    /// Stable tooltip lookup key sent to `niridesk-shell` via `StageRailAction::HoverTargetChanged`.
    pub fn tooltip_key(&self) -> String {
        match self {
            Self::Launcher => "launcher".to_string(),
            Self::Workspace(idx) => format!("ws:{idx}"),
            Self::AppWindow(wid) => format!("app:{wid}"),
            Self::Clock => "clock".to_string(),
            Self::Recording => "recording".to_string(),
            Self::CastPill => "cast".to_string(),
            Self::MediaCapsule => "media".to_string(),
            Self::TelemetryCpu => "telem_cpu".to_string(),
            Self::TelemetryGpu => "telem_gpu".to_string(),
            Self::TelemetryMem => "telem_mem".to_string(),
            Self::TelemetryNet => "telem_net".to_string(),
            Self::TrayItem(id) => format!("tray:{id}"),
            Self::Volume => "vol".to_string(),
            Self::Network => "net".to_string(),
            Self::Bluetooth => "bt".to_string(),
            Self::WirelessBattery => "batt".to_string(),
            Self::PerfMode => "perf".to_string(),
            Self::Notifications => "notif".to_string(),
            Self::AiDrawer => "ai".to_string(),
            Self::QuickDeck => "deck".to_string(),
            Self::CustomCapsule(id) => format!("capsule:{id}"),
        }
    }
}

/// Horizontal text alignment inside [`RailTextDraw::rect`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RailTextAlign {
    #[default]
    Center,
    Left,
    Right,
}

/// Interactive hit-box inside surface-local logical coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailHitBox {
    pub rect: IntRect,
    pub target: RailHitTarget,
}

/// Solid/translucent rounded UI pill, hairline divider, hover highlight, or indicator dot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RailFillRect {
    pub rect: IntRect,
    pub radius_px: f32,
    pub rgba: [f32; 4],
}

/// Text label placement rasterized via [`crate::ffi::text_atlas::TextAtlas`].
#[derive(Debug, Clone, PartialEq)]
pub struct RailTextDraw {
    pub rect: IntRect,
    pub text: String,
    pub logical_px: f32,
    pub bold: bool,
    pub mono: bool,
    pub color_rgba: [u8; 4],
    pub align: RailTextAlign,
}

/// HiDPI RGBA8 icon placement sampled from [`super::icon_cache::TrayIconCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailIconDraw {
    pub rect: IntRect,
    pub icon_hash: u64,
    pub fallback_badge: bool,
}

/// Fill direction for [`RailMeterBar`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RailMeterAxis {
    #[default]
    Horizontal,
    VerticalUp,
}

/// Axis-aware level gauge or media progress bar inside the optical rail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RailMeterBar {
    pub track_rect: IntRect,
    pub fill_fraction: f32,
    pub fill_rgba: [f32; 4],
    pub track_rgba: [f32; 4],
    pub axis: RailMeterAxis,
}

/// Complete per-frame logical layout + UI draw lists for `niridesk-stage --role full`.
#[derive(Debug, Clone)]
pub struct RailSceneLayout {
    pub geometry: StageSurfaceGeometry,
    pub hit_boxes: Vec<RailHitBox>,
    pub fills: Vec<RailFillRect>,
    pub texts: Vec<RailTextDraw>,
    pub icons: Vec<RailIconDraw>,
    pub meters: Vec<RailMeterBar>,
}

impl RailSceneLayout {
    /// Locate the interactive hit-box containing logical coordinate `(px, py)`.
    pub fn hit_box_at(&self, px: f64, py: f64) -> Option<&RailHitBox> {
        self.hit_boxes.iter().find(|b| b.rect.contains(px, py))
    }

    /// Locate the interactive sub-element containing logical coordinate `(px, py)`.
    pub fn hit_target(&self, px: f64, py: f64) -> Option<&RailHitTarget> {
        self.hit_box_at(px, py).map(|b| &b.target)
    }
}

/// Resolve the authoritative cross-axis thickness of the rail matching GTK4 Spatial Glass v2:
/// horizontal rails (`Top`/`Bottom`) use a sleek `44px` height; vertical rails use the archetype's
/// `rail_width_px` (`48` / `52` / `44`).
pub fn rail_cross_thickness_px(theme: &ResolvedTheme, edge: StageEdge) -> i32 {
    if edge.is_vertical() {
        i32::from(theme.geometry.rail_width_px).clamp(44, 56)
    } else {
        44
    }
}

/// Resolve screen-edge margin matching `theme.geometry.island_margin_px` (`6..=10px`).
pub fn rail_edge_margin_px(theme: &ResolvedTheme) -> i32 {
    i32::from(theme.geometry.island_margin_px).clamp(6, 10)
}

pub(super) fn rgb_to_f32(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

pub(super) fn rgb_to_u8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}

