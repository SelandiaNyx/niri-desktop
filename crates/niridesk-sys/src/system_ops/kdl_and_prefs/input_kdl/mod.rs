//! Niri `conf/input.kdl` parser, validator, renderer, and atomic validated writer.
//!
//! - **What this file owns**: [`InputSettingsKdl`] schema, serde defaults, and submodule facade
//!   re-exporting range validation (`validate.rs`), quote-aware KDL parsing/loading (`parse.rs`),
//!   and validated rendering/atomic saving (`render.rs`).
//! - **Explicitly does NOT own**: `conf/desktop-settings.kdl` (`desktop_kdl.rs`), monitor output
//!   geometry (`conf/display-settings.kdl`), or surgical cursor-only patching
//!   (`desktop_appearance::patch_input_kdl_cursor`).
//! - **Safety invariant**: Every write runs `atomic_write_kdl_validated` (`niri validate -c`),
//!   and omitted cursor fields fall back to safe defaults (`Adwaita`, `24`, `3000 ms`).

mod parse;
mod render;
mod validate;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use super::gestures_overview_kdl::GesturesSettingsKdl;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputSettingsKdl {
    pub xkb_layout: String,
    pub xkb_variant: String,
    pub xkb_options: String,
    pub repeat_delay_ms: u32,
    pub repeat_rate: u32,
    pub numlock: bool,
    pub track_layout: String,
    pub mouse_accel_speed: f64,
    pub mouse_accel_profile: String,
    pub mouse_natural_scroll: bool,
    pub mouse_left_handed: bool,
    pub mouse_scroll_factor: f64,
    pub touchpad_tap: bool,
    pub touchpad_dwt: bool,
    pub touchpad_natural_scroll: bool,
    pub touchpad_accel_speed: f64,
    pub touchpad_accel_profile: String,
    pub touchpad_scroll_method: String,
    pub touchpad_left_handed: bool,
    pub touchpad_disabled_on_external_mouse: bool,
    pub workspace_auto_back_and_forth: bool,
    pub xcursor_theme: String,
    pub xcursor_size: u32,
    pub cursor_hide_when_typing: bool,
    #[serde(default = "default_tap_button_map")]
    pub touchpad_tap_button_map: Option<String>,
    #[serde(default = "default_cursor_hide_after_inactive_ms")]
    pub cursor_hide_after_inactive_ms: Option<u32>,
    #[serde(default)]
    pub warp_mouse_to_focus: Option<String>,
    #[serde(default)]
    pub gestures: GesturesSettingsKdl,
}

fn default_tap_button_map() -> Option<String> {
    Some("left-right-middle".to_string())
}

fn default_cursor_hide_after_inactive_ms() -> Option<u32> {
    Some(3000)
}

impl Default for InputSettingsKdl {
    fn default() -> Self {
        Self {
            xkb_layout: "us".to_string(),
            xkb_variant: String::new(),
            xkb_options: String::new(),
            repeat_delay_ms: 250,
            repeat_rate: 40,
            numlock: true,
            track_layout: "global".to_string(),
            mouse_accel_speed: 0.0,
            mouse_accel_profile: "flat".to_string(),
            mouse_natural_scroll: false,
            mouse_left_handed: false,
            mouse_scroll_factor: 1.0,
            touchpad_tap: true,
            touchpad_dwt: true,
            touchpad_natural_scroll: true,
            touchpad_accel_speed: 0.0,
            touchpad_accel_profile: "adaptive".to_string(),
            touchpad_scroll_method: "two-finger".to_string(),
            touchpad_left_handed: false,
            touchpad_disabled_on_external_mouse: false,
            workspace_auto_back_and_forth: true,
            xcursor_theme: "Adwaita".to_string(),
            xcursor_size: 24,
            cursor_hide_when_typing: true,
            touchpad_tap_button_map: default_tap_button_map(),
            cursor_hide_after_inactive_ms: default_cursor_hide_after_inactive_ms(),
            warp_mouse_to_focus: None,
            gestures: GesturesSettingsKdl::default(),
        }
    }
}
