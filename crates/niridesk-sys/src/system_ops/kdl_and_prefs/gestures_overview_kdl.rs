//! Niri 26.04 `gestures` and `overview` KDL configuration schemas and range validators.
//!
//! - **What this file owns**: [`GesturesSettingsKdl`] and [`OverviewSettingsKdl`] embedded in
//!   `InputSettingsKdl` and `DesktopSettingsKdl`.
//! - **Explicitly does NOT own**: Full KDL parsing/rendering (`input_kdl.rs`, `desktop_kdl.rs`).

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

use super::kdl_helpers::is_valid_kdl_hex_color;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GesturesSettingsKdl {
    #[serde(default)]
    pub hot_corners_top_left: bool,
    #[serde(default)]
    pub hot_corners_top_right: bool,
    #[serde(default)]
    pub hot_corners_bottom_left: bool,
    #[serde(default)]
    pub hot_corners_bottom_right: bool,
    #[serde(default)]
    pub dnd_edge_view_scroll_enabled: bool,
    #[serde(default = "default_dnd_trigger_width")]
    pub dnd_edge_view_scroll_trigger_width: u32,
    #[serde(default = "default_dnd_delay_ms")]
    pub dnd_edge_view_scroll_delay_ms: u32,
    #[serde(default = "default_dnd_max_speed")]
    pub dnd_edge_view_scroll_max_speed: u32,
    #[serde(default)]
    pub dnd_edge_workspace_switch_enabled: bool,
    #[serde(default = "default_dnd_trigger_height")]
    pub dnd_edge_workspace_switch_trigger_height: u32,
    #[serde(default = "default_dnd_delay_ms")]
    pub dnd_edge_workspace_switch_delay_ms: u32,
    #[serde(default = "default_dnd_max_speed")]
    pub dnd_edge_workspace_switch_max_speed: u32,
}

fn default_dnd_trigger_width() -> u32 {
    30
}
fn default_dnd_trigger_height() -> u32 {
    50
}
fn default_dnd_delay_ms() -> u32 {
    100
}
fn default_dnd_max_speed() -> u32 {
    1500
}

impl Default for GesturesSettingsKdl {
    fn default() -> Self {
        Self {
            hot_corners_top_left: false,
            hot_corners_top_right: false,
            hot_corners_bottom_left: false,
            hot_corners_bottom_right: false,
            dnd_edge_view_scroll_enabled: false,
            dnd_edge_view_scroll_trigger_width: default_dnd_trigger_width(),
            dnd_edge_view_scroll_delay_ms: default_dnd_delay_ms(),
            dnd_edge_view_scroll_max_speed: default_dnd_max_speed(),
            dnd_edge_workspace_switch_enabled: false,
            dnd_edge_workspace_switch_trigger_height: default_dnd_trigger_height(),
            dnd_edge_workspace_switch_delay_ms: default_dnd_delay_ms(),
            dnd_edge_workspace_switch_max_speed: default_dnd_max_speed(),
        }
    }
}

impl GesturesSettingsKdl {
    pub fn any_hot_corner_enabled(&self) -> bool {
        self.hot_corners_top_left
            || self.hot_corners_top_right
            || self.hot_corners_bottom_left
            || self.hot_corners_bottom_right
    }

    pub fn validate_ranges(&self) -> Result<(), SystemOpsError> {
        if !(1..=500).contains(&self.dnd_edge_view_scroll_trigger_width) {
            return Err(SystemOpsError::Validation(
                "dnd-edge-view-scroll trigger-width must be in 1..=500".into(),
            ));
        }
        if !(1..=500).contains(&self.dnd_edge_workspace_switch_trigger_height) {
            return Err(SystemOpsError::Validation(
                "dnd-edge-workspace-switch trigger-height must be in 1..=500".into(),
            ));
        }
        if self.dnd_edge_view_scroll_delay_ms > 5000
            || self.dnd_edge_workspace_switch_delay_ms > 5000
        {
            return Err(SystemOpsError::Validation(
                "gesture dnd delay-ms must be in 0..=5000".into(),
            ));
        }
        if !(1..=10_000).contains(&self.dnd_edge_view_scroll_max_speed)
            || !(1..=10_000).contains(&self.dnd_edge_workspace_switch_max_speed)
        {
            return Err(SystemOpsError::Validation(
                "gesture dnd max-speed must be in 1..=10000".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OverviewSettingsKdl {
    #[serde(default)]
    pub zoom: Option<f64>,
    #[serde(default)]
    pub backdrop_color: Option<String>,
    #[serde(default)]
    pub workspace_shadow_enabled: Option<bool>,
}

impl OverviewSettingsKdl {
    pub fn is_empty(&self) -> bool {
        self.zoom.is_none()
            && self
                .backdrop_color
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            && self.workspace_shadow_enabled.is_none()
    }

    pub fn validate_ranges(&self) -> Result<(), SystemOpsError> {
        if let Some(z) = self.zoom
            && (!z.is_finite() || !(0.25..=1.0).contains(&z))
        {
            return Err(SystemOpsError::Validation(
                "overview zoom must be in 0.25..=1.0".into(),
            ));
        }
        if let Some(ref c) = self.backdrop_color {
            if c.chars()
                .any(|ch| ch.is_control() || (ch.is_whitespace() && !ch.is_ascii()))
            {
                return Err(SystemOpsError::Validation(
                    "overview backdrop-color must not contain control or non-ASCII whitespace characters".into(),
                ));
            }
            let trimmed = c.trim();
            if !trimmed.is_empty() && !is_valid_kdl_hex_color(trimmed) {
                return Err(SystemOpsError::Validation(
                    "overview backdrop-color must be #rrggbb or #rrggbbaa".into(),
                ));
            }
        }
        Ok(())
    }
}
