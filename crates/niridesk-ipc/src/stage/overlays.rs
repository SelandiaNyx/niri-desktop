//! Wire types for `niridesk-stage` optical micro-overlays (`Micro-OSD` & `Rail Tooltip`)
//! and per-output multi-monitor `OutputManager` policy/state (`v0.4.0`).
//!
//! # Safety & Invariants
//! - All string lengths, progress ratios (`0.0..=1.0`), bottom margins (`24..=160`), timeouts
//!   (`150..=5000 ms`), and monitor coordinates are strictly bounded via `.sanitized()` before
//!   reaching any GLES layout builder or Wayland layer-surface call.

use serde::{Deserialize, Serialize};

use super::types::sanitize_label;

/// Default `Micro-OSD` auto-dismiss duration (`ms`).
pub const DEFAULT_STAGE_OSD_TIMEOUT_MS: u32 = 1400;
/// Minimum allowed `Micro-OSD` auto-dismiss duration (`ms`).
pub const MIN_STAGE_OSD_TIMEOUT_MS: u32 = 150;
/// Maximum allowed `Micro-OSD` auto-dismiss duration (`ms`).
pub const MAX_STAGE_OSD_TIMEOUT_MS: u32 = 5000;

fn default_bottom_margin_px() -> i32 {
    56
}

fn default_osd_timeout_ms() -> u32 {
    DEFAULT_STAGE_OSD_TIMEOUT_MS
}

fn default_tooltip_edge() -> String {
    "left".to_string()
}

fn default_mon_w() -> i32 {
    1920
}

fn default_mon_h() -> i32 {
    1080
}

fn default_scale_120() -> u32 {
    120
}

/// Semantic accent tone applied to the Stage optical `Micro-OSD` pill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageOsdTone {
    #[default]
    Normal,
    Warn,
    Muted,
}

/// Sanitized payload rendered by `niridesk-stage`'s lazy `niridesk-stage-osd` `Layer::Overlay`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageOsdState {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub value_label: Option<String>,
    /// Optional normalized bar fill (`0.0..=1.0`; `None` hides the gauge).
    #[serde(default)]
    pub progress: Option<f32>,
    /// Optional cached UI icon slot key (e.g. `"vol"`, `"perf"`, `"notif"`).
    #[serde(default)]
    pub icon_slot: Option<String>,
    /// Optional solid RGB color-picker swatch circle displayed instead of an icon dot.
    #[serde(default)]
    pub swatch_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub tone: StageOsdTone,
    #[serde(default = "default_bottom_margin_px")]
    pub bottom_margin_px: i32,
    #[serde(default = "default_osd_timeout_ms")]
    pub timeout_ms: u32,
}

impl Default for StageOsdState {
    fn default() -> Self {
        Self {
            title: String::new(),
            value_label: None,
            progress: None,
            icon_slot: None,
            swatch_rgb: None,
            tone: StageOsdTone::Normal,
            bottom_margin_px: default_bottom_margin_px(),
            timeout_ms: default_osd_timeout_ms(),
        }
    }
}

impl StageOsdState {
    /// Return a defensive copy bounding strings, numeric ranges, margin, and auto-hide timeout.
    pub fn sanitized(&self) -> Self {
        let progress = self
            .progress
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
        Self {
            title: sanitize_label(&self.title, 48),
            value_label: self
                .value_label
                .as_deref()
                .map(|s| sanitize_label(s, 18))
                .filter(|s| !s.is_empty()),
            progress,
            icon_slot: self
                .icon_slot
                .as_deref()
                .map(|s| sanitize_label(s, 24))
                .filter(|s| !s.is_empty()),
            swatch_rgb: self.swatch_rgb,
            tone: self.tone,
            bottom_margin_px: self.bottom_margin_px.clamp(24, 160),
            timeout_ms: self
                .timeout_ms
                .clamp(MIN_STAGE_OSD_TIMEOUT_MS, MAX_STAGE_OSD_TIMEOUT_MS),
        }
    }
}

/// Sanitized 1-or-2-line tooltip payload rendered by `niridesk-stage-tooltip` `Layer::Overlay`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTooltipState {
    #[serde(default)]
    pub primary: String,
    #[serde(default)]
    pub tech_id: Option<String>,
    #[serde(default)]
    pub secondary: Option<String>,
    #[serde(default = "default_tooltip_edge")]
    pub edge: String,
    #[serde(default)]
    pub anchor_x: i32,
    #[serde(default)]
    pub anchor_y: i32,
    #[serde(default = "default_mon_w")]
    pub monitor_w: i32,
    #[serde(default = "default_mon_h")]
    pub monitor_h: i32,
}

impl Default for StageTooltipState {
    fn default() -> Self {
        Self {
            primary: String::new(),
            tech_id: None,
            secondary: None,
            edge: default_tooltip_edge(),
            anchor_x: 0,
            anchor_y: 0,
            monitor_w: default_mon_w(),
            monitor_h: default_mon_h(),
        }
    }
}

impl StageTooltipState {
    /// Return a defensive copy sanitizing text, normalizing dock edge, and clamping monitor size.
    pub fn sanitized(&self) -> Self {
        let edge = match self.edge.trim().to_ascii_lowercase().as_str() {
            "right" => "right".to_string(),
            "top" => "top".to_string(),
            "bottom" => "bottom".to_string(),
            _ => "left".to_string(),
        };
        let monitor_w = self.monitor_w.clamp(640, 16384);
        let monitor_h = self.monitor_h.clamp(480, 16384);
        Self {
            primary: sanitize_label(&self.primary, 48),
            tech_id: self
                .tech_id
                .as_deref()
                .map(|s| sanitize_label(s, 28))
                .filter(|s| !s.is_empty()),
            secondary: self
                .secondary
                .as_deref()
                .map(|s| sanitize_label(s, 72))
                .filter(|s| !s.is_empty()),
            edge,
            anchor_x: self.anchor_x.clamp(-256, monitor_w + 256),
            anchor_y: self.anchor_y.clamp(-256, monitor_h + 256),
            monitor_w,
            monitor_h,
        }
    }
}

/// Multi-monitor placement policy for `niridesk-stage`'s optical rail (`OutputManager`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageRailOutputPolicy {
    /// Render the optical rail on the resolved primary output only (zero overhead on single-screen).
    #[default]
    Primary,
    /// Follow the compositor's currently focused output when known (falls back to primary).
    Focused,
    /// Replicate the optical rail across every connected Wayland output independently.
    All,
}

impl StageRailOutputPolicy {
    pub const ALL: [Self; 3] = [Self::Primary, Self::Focused, Self::All];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Focused => "focused",
            Self::All => "all",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "primary" | "main" => Some(Self::Primary),
            "focused" | "active" | "follow" => Some(Self::Focused),
            "all" | "every" | "mirror" => Some(Self::All),
            _ => None,
        }
    }
}

/// Read-only per-output metadata snapshot exposed by `StageResponse::Pong`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageOutputInfo {
    #[serde(default)]
    pub registry_name: u32,
    #[serde(default)]
    pub connector: Option<String>,
    #[serde(default)]
    pub logical_w: i32,
    #[serde(default)]
    pub logical_h: i32,
    #[serde(default = "default_scale_120")]
    pub scale_120: u32,
    #[serde(default)]
    pub refresh_mhz: i32,
}
