//! Core MangoHud data types: 4 display presets, 4 corner placements, and probe status snapshot.
//!
//! - **What this file owns**: [`MangoHudPreset`], [`MangoHudPosition`], [`MangoHudStatus`],
//!   and their canonical slug / config-value conversions.
//! - **Explicitly does NOT own**: config parsing (`parse.rs`), rendering (`render.rs`),
//!   or filesystem probing/writing (`io.rs`).
//! - **Design invariant**: Enum variants serialize stably for Studio IPC/state snapshots
//!   (`snake_case` for presets, `kebab-case` for screen corners).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Four curated MangoHud overlay display styles (`~/.config/MangoHud/MangoHud.conf`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MangoHudPreset {
    /// Minimal: FPS counter only with transparent background and crisp text outline.
    Minimal,
    /// Horizontal: compact single-row bar showing core FPS/frametime/GPU/CPU/VRAM/RAM metrics.
    #[default]
    Horizontal,
    /// Detailed: vertical gaming telemetry panel with 1% lows, frametime graph, temps, clocks, power, driver & Wine/GameMode info.
    Detailed,
    /// Full: complete diagnostic HUD with MangoHud `full`, per-core bars, histogram, process memory, disk IO, network, clock & version.
    Full,
}

impl MangoHudPreset {
    pub const ALL: [Self; 4] = [Self::Minimal, Self::Horizontal, Self::Detailed, Self::Full];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Horizontal => "horizontal",
            Self::Detailed => "detailed",
            Self::Full => "full",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "minimal" | "fps" | "fps_only" => Some(Self::Minimal),
            "horizontal" | "bar" | "basic" => Some(Self::Horizontal),
            "detailed" | "extended" => Some(Self::Detailed),
            "full" | "all" | "complete" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Screen corner placement for MangoHud (`position=` directive).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MangoHudPosition {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl MangoHudPosition {
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    pub const fn as_conf_value(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    pub fn from_conf_value(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            _ => None,
        }
    }
}

/// Current read-only probe snapshot of user MangoHud installation and active preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MangoHudStatus {
    pub installed: bool,
    pub config_path: PathBuf,
    pub config_exists: bool,
    pub active_preset: MangoHudPreset,
    pub position: MangoHudPosition,
    pub pci_dev: Option<String>,
}
