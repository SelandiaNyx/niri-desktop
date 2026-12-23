//! Niri input/desktop KDL configurators (`InputSettingsKdl`, `DesktopSettingsKdl`),
//! XDG default application routing (`xdg-mime`), JSON appearance/language user preferences,
//! and `systemd-timedated` IANA timezone inspection/switching.
//!
//! - **Managed paths & protocols**: Niri KDL fragments (`conf/input.kdl`,
//!   `conf/desktop-settings.kdl`) validated via `niri validate -c`; XDG state JSON files
//!   (`$XDG_STATE_HOME/niridesk/{appearance,language}.json`); `xdg-mime` CLI;
//!   `/usr/share/zoneinfo` + `/etc/localtime`; system D-Bus `org.freedesktop.timedate1`.
//! - **Explicitly does NOT touch**: Monitor output geometry (`conf/display-settings.kdl`),
//!   GPU render guards (`conf/render-guard.kdl`), custom keybinds (`conf/custom-binds.kdl`),
//!   or arbitrary `/etc` configuration files.
//! - **Fault-isolation & degradation**: KDL writes are gated through atomic `niri validate -c`;
//!   corrupt JSON files fall back to safe defaults; missing `xdg-mime` or `timedated` returns
//!   empty/default state or clean `SystemOpsError` without affecting unrelated subsystems.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use niridesk_ipc::DockEdge;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::task::JoinSet;

use crate::db::state_root_dir;
use crate::niri::atomic_write_kdl_validated;

use super::{SystemOpsError, atomic_write_file, command_in_path, default_true_val};

fn escape_kdl_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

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

fn is_valid_kdl_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 6 || hex.len() == 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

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

impl InputSettingsKdl {
    pub fn validate_ranges(&self) -> Result<(), SystemOpsError> {
        if self.xkb_layout.trim().is_empty()
            || !self
                .xkb_layout
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-' | '+'))
        {
            return Err(SystemOpsError::Validation("invalid XKB layout string".into()));
        }
        if !(100..=2000).contains(&self.repeat_delay_ms) {
            return Err(SystemOpsError::Validation(
                "keyboard repeat-delay must be in 100..=2000 ms".into(),
            ));
        }
        if !(1..=100).contains(&self.repeat_rate) {
            return Err(SystemOpsError::Validation(
                "keyboard repeat-rate must be in 1..=100".into(),
            ));
        }
        if !(-1.0..=1.0).contains(&self.mouse_accel_speed)
            || !(-1.0..=1.0).contains(&self.touchpad_accel_speed)
        {
            return Err(SystemOpsError::Validation(
                "pointer accel-speed must be in -1.0..=1.0".into(),
            ));
        }
        if !matches!(self.mouse_accel_profile.as_str(), "flat" | "adaptive")
            || !matches!(self.touchpad_accel_profile.as_str(), "flat" | "adaptive")
        {
            return Err(SystemOpsError::Validation(
                "accel-profile must be flat or adaptive".into(),
            ));
        }
        if !matches!(
            self.touchpad_scroll_method.as_str(),
            "two-finger" | "edge" | "on-button-down" | "no-scroll"
        ) {
            return Err(SystemOpsError::Validation(
                "invalid touchpad scroll-method".into(),
            ));
        }
        if let Some(ref map) = self.touchpad_tap_button_map
            && !matches!(map.as_str(), "left-right-middle" | "left-middle-right")
        {
            return Err(SystemOpsError::Validation(
                "touchpad tap-button-map must be left-right-middle or left-middle-right".into(),
            ));
        }
        if let Some(ms) = self.cursor_hide_after_inactive_ms
            && !(1..=600_000).contains(&ms)
        {
            return Err(SystemOpsError::Validation(
                "cursor hide-after-inactive-ms must be in 1..=600000".into(),
            ));
        }
        if let Some(ref mode) = self.warp_mouse_to_focus
            && !mode.is_empty()
            && !matches!(mode.as_str(), "center-xy" | "center-xy-always")
        {
            return Err(SystemOpsError::Validation(
                "warp-mouse-to-focus mode must be empty, center-xy, or center-xy-always".into(),
            ));
        }
        if !(16..=96).contains(&self.xcursor_size) {
            return Err(SystemOpsError::Validation(
                "xcursor-size must be in 16..=96".into(),
            ));
        }
        self.gestures.validate_ranges()?;
        Ok(())
    }

    /// Parse `niri/conf/input.kdl` into structured `InputSettingsKdl`.
    pub fn parse_kdl(src: &str) -> Self {
        let mut cfg = Self::default();
        let mut depth: usize = 0;
        let mut section_stack: Vec<(usize, &'static str)> = Vec::new();

        for raw in src.lines() {
            let line = strip_kdl_line_comment(raw);
            if line.is_empty() {
                continue;
            }
            let (opens, closes) = count_kdl_braces_outside_quotes(line);
            if opens > 0 {
                let target_depth = depth + 1;
                if kdl_line_opens_block(line, "input") {
                    section_stack.push((target_depth, "input"));
                    cfg.workspace_auto_back_and_forth = false;
                    cfg.warp_mouse_to_focus = None;
                } else if kdl_line_opens_block(line, "keyboard") {
                    section_stack.push((target_depth, "keyboard"));
                    cfg.numlock = false;
                    cfg.xkb_variant.clear();
                    cfg.xkb_options.clear();
                } else if kdl_line_opens_block(line, "touchpad") {
                    section_stack.push((target_depth, "touchpad"));
                    cfg.touchpad_tap = false;
                    cfg.touchpad_dwt = false;
                    cfg.touchpad_natural_scroll = false;
                    cfg.touchpad_left_handed = false;
                    cfg.touchpad_disabled_on_external_mouse = false;
                    cfg.touchpad_tap_button_map = None;
                } else if kdl_line_opens_block(line, "mouse") {
                    section_stack.push((target_depth, "mouse"));
                    cfg.mouse_natural_scroll = false;
                    cfg.mouse_left_handed = false;
                } else if kdl_line_opens_block(line, "cursor") {
                    section_stack.push((target_depth, "cursor"));
                    cfg.cursor_hide_when_typing = false;
                    cfg.cursor_hide_after_inactive_ms = None;
                } else if kdl_line_opens_block(line, "gestures") {
                    section_stack.push((target_depth, "gestures"));
                } else if kdl_line_opens_block(line, "hot-corners") {
                    section_stack.push((target_depth, "hot-corners"));
                    cfg.gestures.hot_corners_top_left = false;
                    cfg.gestures.hot_corners_top_right = false;
                    cfg.gestures.hot_corners_bottom_left = false;
                    cfg.gestures.hot_corners_bottom_right = false;
                } else if kdl_line_opens_block(line, "dnd-edge-view-scroll") {
                    section_stack.push((target_depth, "dnd-edge-view-scroll"));
                    cfg.gestures.dnd_edge_view_scroll_enabled = true;
                } else if kdl_line_opens_block(line, "dnd-edge-workspace-switch") {
                    section_stack.push((target_depth, "dnd-edge-workspace-switch"));
                    cfg.gestures.dnd_edge_workspace_switch_enabled = true;
                }
            }

            let section = section_stack.last().map(|&(_, s)| s).unwrap_or("");
            if section == "keyboard" {
                if let Some(val) = extract_kdl_quoted_after(line, "layout") {
                    cfg.xkb_layout = val;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "variant") {
                    cfg.xkb_variant = val;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "options") {
                    cfg.xkb_options = val;
                }
                if let Some(n) = extract_kdl_number_after::<u32>(line, "repeat-delay") {
                    cfg.repeat_delay_ms = n;
                }
                if let Some(n) = extract_kdl_number_after::<u32>(line, "repeat-rate") {
                    cfg.repeat_rate = n;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "track-layout") {
                    cfg.track_layout = val;
                }
                if find_kdl_token(line, "numlock").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.numlock = true;
                }
            } else if section == "touchpad" {
                if find_kdl_token(line, "tap").is_some() && find_kdl_token(line, "off").is_none() {
                    cfg.touchpad_tap = true;
                }
                if find_kdl_token(line, "dwt").is_some() && find_kdl_token(line, "off").is_none() {
                    cfg.touchpad_dwt = true;
                }
                if find_kdl_token(line, "natural-scroll").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.touchpad_natural_scroll = true;
                }
                if find_kdl_token(line, "left-handed").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.touchpad_left_handed = true;
                }
                if find_kdl_token(line, "disabled-on-external-mouse").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.touchpad_disabled_on_external_mouse = true;
                }
                if let Some(n) = extract_kdl_number_after::<f64>(line, "accel-speed") {
                    cfg.touchpad_accel_speed = n;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "accel-profile") {
                    cfg.touchpad_accel_profile = val;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "scroll-method") {
                    cfg.touchpad_scroll_method = val;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "tap-button-map") {
                    cfg.touchpad_tap_button_map = Some(val);
                }
            } else if section == "mouse" {
                if find_kdl_token(line, "natural-scroll").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.mouse_natural_scroll = true;
                }
                if find_kdl_token(line, "left-handed").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.mouse_left_handed = true;
                }
                if let Some(n) = extract_kdl_number_after::<f64>(line, "accel-speed") {
                    cfg.mouse_accel_speed = n;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "accel-profile") {
                    cfg.mouse_accel_profile = val;
                }
                if let Some(n) = extract_kdl_number_after::<f64>(line, "scroll-factor") {
                    cfg.mouse_scroll_factor = n;
                }
            } else if section == "cursor" {
                if let Some(val) = extract_kdl_quoted_after(line, "xcursor-theme") {
                    cfg.xcursor_theme = val;
                }
                if let Some(n) = extract_kdl_number_after::<u32>(line, "xcursor-size") {
                    cfg.xcursor_size = n;
                }
                if find_kdl_token(line, "hide-when-typing").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.cursor_hide_when_typing = true;
                }
                if let Some(ms) = extract_kdl_number_after::<u32>(line, "hide-after-inactive-ms") {
                    cfg.cursor_hide_after_inactive_ms = Some(ms);
                }
            } else if section == "hot-corners" {
                if find_kdl_token(line, "off").is_some() {
                    cfg.gestures.hot_corners_top_left = false;
                    cfg.gestures.hot_corners_top_right = false;
                    cfg.gestures.hot_corners_bottom_left = false;
                    cfg.gestures.hot_corners_bottom_right = false;
                } else {
                    if find_kdl_token(line, "top-left").is_some() {
                        cfg.gestures.hot_corners_top_left = true;
                    }
                    if find_kdl_token(line, "top-right").is_some() {
                        cfg.gestures.hot_corners_top_right = true;
                    }
                    if find_kdl_token(line, "bottom-left").is_some() {
                        cfg.gestures.hot_corners_bottom_left = true;
                    }
                    if find_kdl_token(line, "bottom-right").is_some() {
                        cfg.gestures.hot_corners_bottom_right = true;
                    }
                }
            } else if section == "dnd-edge-view-scroll" {
                if let Some(v) = extract_kdl_number_after::<u32>(line, "trigger-width") {
                    cfg.gestures.dnd_edge_view_scroll_trigger_width = v;
                }
                if let Some(v) = extract_kdl_number_after::<u32>(line, "delay-ms") {
                    cfg.gestures.dnd_edge_view_scroll_delay_ms = v;
                }
                if let Some(v) = extract_kdl_number_after::<u32>(line, "max-speed") {
                    cfg.gestures.dnd_edge_view_scroll_max_speed = v;
                }
            } else if section == "dnd-edge-workspace-switch" {
                if let Some(v) = extract_kdl_number_after::<u32>(line, "trigger-height") {
                    cfg.gestures.dnd_edge_workspace_switch_trigger_height = v;
                }
                if let Some(v) = extract_kdl_number_after::<u32>(line, "delay-ms") {
                    cfg.gestures.dnd_edge_workspace_switch_delay_ms = v;
                }
                if let Some(v) = extract_kdl_number_after::<u32>(line, "max-speed") {
                    cfg.gestures.dnd_edge_workspace_switch_max_speed = v;
                }
            }

            if section == "input" || section.is_empty() {
                if find_kdl_token(line, "workspace-auto-back-and-forth").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.workspace_auto_back_and_forth = true;
                }
                if find_kdl_token(line, "warp-mouse-to-focus").is_some()
                    && find_kdl_token(line, "off").is_none()
                {
                    cfg.warp_mouse_to_focus =
                        Some(extract_kdl_quoted_after(line, "mode").unwrap_or_default());
                }
            }

            depth = (depth + opens).saturating_sub(closes);
            section_stack.retain(|&(d, _)| d <= depth);
        }

        cfg
    }

    pub fn load_from(path: &Path) -> Result<Self, SystemOpsError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        Ok(Self::parse_kdl(&fs::read_to_string(path)?))
    }

    /// Render valid Niri 26.04 `conf/input.kdl`.
    pub fn render_kdl(&self) -> Result<String, SystemOpsError> {
        self.validate_ranges()?;
        let mut out = String::from("// Managed by NiriDesk Studio — validated via `niri validate -c`\ninput {\n    keyboard {\n        xkb {\n");
        out.push_str(&format!(
            "            layout \"{}\"\n",
            escape_kdl_str(self.xkb_layout.trim())
        ));
        if !self.xkb_variant.trim().is_empty() {
            out.push_str(&format!(
                "            variant \"{}\"\n",
                escape_kdl_str(self.xkb_variant.trim())
            ));
        }
        if !self.xkb_options.trim().is_empty() {
            out.push_str(&format!(
                "            options \"{}\"\n",
                escape_kdl_str(self.xkb_options.trim())
            ));
        }
        out.push_str("        }\n");
        out.push_str(&format!("        repeat-delay {}\n", self.repeat_delay_ms));
        out.push_str(&format!("        repeat-rate {}\n", self.repeat_rate));
        if matches!(self.track_layout.as_str(), "global" | "window") {
            out.push_str(&format!("        track-layout \"{}\"\n", self.track_layout));
        }
        if self.numlock {
            out.push_str("        numlock\n");
        }
        out.push_str("    }\n    touchpad {\n");
        if self.touchpad_tap {
            out.push_str("        tap\n");
        }
        if self.touchpad_dwt {
            out.push_str("        dwt\n");
        }
        if self.touchpad_natural_scroll {
            out.push_str("        natural-scroll\n");
        }
        if self.touchpad_left_handed {
            out.push_str("        left-handed\n");
        }
        if self.touchpad_disabled_on_external_mouse {
            out.push_str("        disabled-on-external-mouse\n");
        }
        out.push_str(&format!(
            "        accel-speed {:.2}\n",
            self.touchpad_accel_speed
        ));
        out.push_str(&format!(
            "        accel-profile \"{}\"\n",
            escape_kdl_str(&self.touchpad_accel_profile)
        ));
        out.push_str(&format!(
            "        scroll-method \"{}\"\n",
            escape_kdl_str(&self.touchpad_scroll_method)
        ));
        if let Some(ref map) = self.touchpad_tap_button_map {
            out.push_str(&format!(
                "        tap-button-map \"{}\"\n",
                escape_kdl_str(map)
            ));
        }
        out.push_str("    }\n    mouse {\n");
        if self.mouse_natural_scroll {
            out.push_str("        natural-scroll\n");
        }
        if self.mouse_left_handed {
            out.push_str("        left-handed\n");
        }
        out.push_str(&format!(
            "        accel-speed {:.2}\n",
            self.mouse_accel_speed
        ));
        out.push_str(&format!(
            "        accel-profile \"{}\"\n",
            escape_kdl_str(&self.mouse_accel_profile)
        ));
        if (self.mouse_scroll_factor - 1.0).abs() > 0.01
            && (0.1..=5.0).contains(&self.mouse_scroll_factor)
        {
            out.push_str(&format!(
                "        scroll-factor {:.2}\n",
                self.mouse_scroll_factor
            ));
        }
        out.push_str("    }\n");
        if self.workspace_auto_back_and_forth {
            out.push_str("    workspace-auto-back-and-forth\n");
        }
        if let Some(ref mode) = self.warp_mouse_to_focus {
            if mode.is_empty() {
                out.push_str("    warp-mouse-to-focus\n");
            } else {
                out.push_str(&format!(
                    "    warp-mouse-to-focus mode=\"{}\"\n",
                    escape_kdl_str(mode)
                ));
            }
        }
        out.push_str("}\n\ncursor {\n");
        if !self.xcursor_theme.trim().is_empty() {
            out.push_str(&format!(
                "    xcursor-theme \"{}\"\n",
                escape_kdl_str(self.xcursor_theme.trim())
            ));
        }
        out.push_str(&format!("    xcursor-size {}\n", self.xcursor_size));
        if self.cursor_hide_when_typing {
            out.push_str("    hide-when-typing\n");
        }
        if let Some(ms) = self.cursor_hide_after_inactive_ms {
            out.push_str(&format!("    hide-after-inactive-ms {ms}\n"));
        }
        out.push_str("}\n\ngestures {\n");
        if self.gestures.any_hot_corner_enabled() {
            out.push_str("    hot-corners {\n");
            if self.gestures.hot_corners_top_left {
                out.push_str("        top-left\n");
            }
            if self.gestures.hot_corners_top_right {
                out.push_str("        top-right\n");
            }
            if self.gestures.hot_corners_bottom_left {
                out.push_str("        bottom-left\n");
            }
            if self.gestures.hot_corners_bottom_right {
                out.push_str("        bottom-right\n");
            }
            out.push_str("    }\n");
        } else {
            out.push_str("    hot-corners { off; }\n");
        }
        if self.gestures.dnd_edge_view_scroll_enabled {
            out.push_str(&format!(
                "    dnd-edge-view-scroll {{\n        trigger-width {}\n        delay-ms {}\n        max-speed {}\n    }}\n",
                self.gestures.dnd_edge_view_scroll_trigger_width,
                self.gestures.dnd_edge_view_scroll_delay_ms,
                self.gestures.dnd_edge_view_scroll_max_speed,
            ));
        }
        if self.gestures.dnd_edge_workspace_switch_enabled {
            out.push_str(&format!(
                "    dnd-edge-workspace-switch {{\n        trigger-height {}\n        delay-ms {}\n        max-speed {}\n    }}\n",
                self.gestures.dnd_edge_workspace_switch_trigger_height,
                self.gestures.dnd_edge_workspace_switch_delay_ms,
                self.gestures.dnd_edge_workspace_switch_max_speed,
            ));
        }
        out.push_str("}\n");
        Ok(out)
    }

    /// Atomically write `input.kdl` gated by `niri validate -c <root_config>`.
    pub async fn save_validated(
        &self,
        root_config: &Path,
        input_kdl_path: &Path,
    ) -> Result<(), SystemOpsError> {
        let rendered = self.render_kdl()?;
        atomic_write_kdl_validated(root_config, input_kdl_path, &rendered).await?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopSettingsKdl {
    pub gaps: u32,
    pub struts_left: i32,
    pub struts_right: i32,
    pub struts_top: i32,
    pub struts_bottom: i32,
    pub focus_ring_enabled: bool,
    pub focus_ring_width: u32,
    #[serde(default)]
    pub focus_ring_explicit: bool,
    pub border_enabled: bool,
    pub border_width: u32,
    pub default_column_width: f64,
    pub preset_column_widths: Vec<f64>,
    pub center_focused_column: String,
    pub always_center_single_column: bool,
    pub focus_follows_mouse: bool,
    pub animations_enabled: bool,
    pub animation_slowdown: f64,
    pub startup_commands: Vec<Vec<String>>,
    #[serde(default)]
    pub overview: OverviewSettingsKdl,
}

impl Default for DesktopSettingsKdl {
    fn default() -> Self {
        Self {
            gaps: 16,
            struts_left: 0,
            struts_right: 0,
            struts_top: 0,
            struts_bottom: 0,
            focus_ring_enabled: true,
            focus_ring_width: 3,
            focus_ring_explicit: false,
            border_enabled: false,
            border_width: 2,
            default_column_width: 0.5,
            preset_column_widths: vec![0.25, 0.33333, 0.5, 0.66667, 0.75, 1.0],
            center_focused_column: "on-overflow".to_string(),
            always_center_single_column: true,
            focus_follows_mouse: true,
            animations_enabled: true,
            animation_slowdown: 1.0,
            startup_commands: Vec::new(),
            overview: OverviewSettingsKdl::default(),
        }
    }
}

impl DesktopSettingsKdl {
    pub fn validate_ranges(&self) -> Result<(), SystemOpsError> {
        if self.gaps > 64 {
            return Err(SystemOpsError::Validation("gaps must be in 0..=64".into()));
        }
        for s in [
            self.struts_left,
            self.struts_right,
            self.struts_top,
            self.struts_bottom,
        ] {
            if !(-256..=512).contains(&s) {
                return Err(SystemOpsError::Validation(
                    "struts must be in -256..=512".into(),
                ));
            }
        }
        if !(1..=16).contains(&self.focus_ring_width) || !(1..=16).contains(&self.border_width) {
            return Err(SystemOpsError::Validation(
                "ring/border width must be in 1..=16".into(),
            ));
        }
        if !(0.15..=1.0).contains(&self.default_column_width) {
            return Err(SystemOpsError::Validation(
                "default column width proportion must be in 0.15..=1.0".into(),
            ));
        }
        if !matches!(
            self.center_focused_column.as_str(),
            "never" | "on-overflow" | "always"
        ) {
            return Err(SystemOpsError::Validation(
                "center-focused-column must be never, on-overflow, or always".into(),
            ));
        }
        if !(0.1..=5.0).contains(&self.animation_slowdown) {
            return Err(SystemOpsError::Validation(
                "animation slowdown must be in 0.1..=5.0".into(),
            ));
        }
        self.overview.validate_ranges()?;
        Ok(())
    }

    pub fn parse_kdl(src: &str) -> Self {
        let mut cfg = Self {
            focus_follows_mouse: false,
            focus_ring_explicit: false,
            ..Self::default()
        };
        let mut depth: usize = 0;
        let mut block_stack: Vec<(usize, &'static str)> = Vec::new();
        let mut parsed_presets = Vec::new();

        for raw in src.lines() {
            let line = strip_kdl_line_comment(raw);
            if line.is_empty() {
                continue;
            }

            let (opens, closes) = count_kdl_braces_outside_quotes(line);
            if opens > 0 {
                let target_depth = depth + 1;
                if kdl_line_opens_block(line, "layout") {
                    block_stack.push((target_depth, "layout"));
                    cfg.always_center_single_column = false;
                } else if kdl_line_opens_block(line, "struts") {
                    block_stack.push((target_depth, "struts"));
                } else if kdl_line_opens_block(line, "focus-ring") {
                    block_stack.push((target_depth, "focus-ring"));
                    cfg.focus_ring_explicit = true;
                    if find_kdl_token(line, "off").is_some() {
                        cfg.focus_ring_enabled = false;
                    }
                } else if kdl_line_opens_block(line, "border") {
                    block_stack.push((target_depth, "border"));
                    cfg.border_enabled = find_kdl_token(line, "off").is_none();
                } else if kdl_line_opens_block(line, "preset-column-widths") {
                    block_stack.push((target_depth, "presets"));
                } else if kdl_line_opens_block(line, "default-column-width") {
                    block_stack.push((target_depth, "default-col"));
                } else if kdl_line_opens_block(line, "animations") {
                    block_stack.push((target_depth, "animations"));
                    if find_kdl_token(line, "off").is_some() {
                        cfg.animations_enabled = false;
                    }
                } else if kdl_line_opens_block(line, "overview") {
                    block_stack.push((target_depth, "overview"));
                } else if kdl_line_opens_block(line, "workspace-shadow") {
                    block_stack.push((target_depth, "workspace-shadow"));
                    if find_kdl_token(line, "off").is_some() {
                        cfg.overview.workspace_shadow_enabled = Some(false);
                    } else if find_kdl_token(line, "on").is_some() {
                        cfg.overview.workspace_shadow_enabled = Some(true);
                    }
                }
            }

            if find_kdl_token(line, "focus-follows-mouse").is_some()
                && find_kdl_token(line, "off").is_none()
            {
                cfg.focus_follows_mouse = true;
            }
            if let Some(g) = extract_kdl_number_after::<u32>(line, "gaps") {
                cfg.gaps = g;
            }
            if let Some(c) = extract_kdl_quoted_after(line, "center-focused-column") {
                cfg.center_focused_column = c;
            }
            if find_kdl_token(line, "always-center-single-column").is_some()
                && find_kdl_token(line, "off").is_none()
            {
                cfg.always_center_single_column = true;
            }

            let block = block_stack.last().map(|&(_, b)| b).unwrap_or("");
            match block {
                "struts" => {
                    if let Some(v) = extract_kdl_number_after::<i32>(line, "left") {
                        cfg.struts_left = v;
                    }
                    if let Some(v) = extract_kdl_number_after::<i32>(line, "right") {
                        cfg.struts_right = v;
                    }
                    if let Some(v) = extract_kdl_number_after::<i32>(line, "top") {
                        cfg.struts_top = v;
                    }
                    if let Some(v) = extract_kdl_number_after::<i32>(line, "bottom") {
                        cfg.struts_bottom = v;
                    }
                }
                "focus-ring" => {
                    if find_kdl_token(line, "off").is_some() {
                        cfg.focus_ring_enabled = false;
                    }
                    if let Some(w) = extract_kdl_number_after::<u32>(line, "width") {
                        cfg.focus_ring_width = w;
                    }
                }
                "border" => {
                    if find_kdl_token(line, "off").is_some() {
                        cfg.border_enabled = false;
                    } else if find_kdl_token(line, "on").is_some() {
                        cfg.border_enabled = true;
                    }
                    if let Some(w) = extract_kdl_number_after::<u32>(line, "width") {
                        cfg.border_width = w;
                    }
                }
                "default-col" => {
                    if let Some(p) = extract_kdl_number_after::<f64>(line, "proportion") {
                        cfg.default_column_width = p;
                    }
                }
                "presets" => {
                    if let Some(p) = extract_kdl_number_after::<f64>(line, "proportion") {
                        parsed_presets.push(p);
                    }
                }
                "animations" => {
                    if find_kdl_token(line, "off").is_some() {
                        cfg.animations_enabled = false;
                    }
                    if let Some(s) = extract_kdl_number_after::<f64>(line, "slowdown") {
                        cfg.animation_slowdown = s;
                    }
                }
                "overview" => {
                    if let Some(z) = extract_kdl_number_after::<f64>(line, "zoom") {
                        cfg.overview.zoom = Some(z);
                    }
                    if let Some(c) = extract_kdl_quoted_after(line, "backdrop-color") {
                        cfg.overview.backdrop_color = Some(c);
                    }
                }
                "workspace-shadow" => {
                    if find_kdl_token(line, "off").is_some() {
                        cfg.overview.workspace_shadow_enabled = Some(false);
                    } else if find_kdl_token(line, "on").is_some() {
                        cfg.overview.workspace_shadow_enabled = Some(true);
                    }
                }
                _ => {}
            }

            if let Some(rest) = line.strip_prefix("spawn-at-startup") {
                let args = extract_all_kdl_quoted(rest);
                if !args.is_empty() {
                    cfg.startup_commands.push(args);
                }
            }

            depth = (depth + opens).saturating_sub(closes);
            block_stack.retain(|&(d, _)| d <= depth);
        }

        if !parsed_presets.is_empty() {
            cfg.preset_column_widths = parsed_presets;
        }
        cfg
    }

    pub fn load_from(path: &Path) -> Result<Self, SystemOpsError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        Ok(Self::parse_kdl(&fs::read_to_string(path)?))
    }

    /// Render valid Niri 26.04 `conf/desktop-settings.kdl`.
    pub fn render_kdl(&self) -> Result<String, SystemOpsError> {
        self.validate_ranges()?;
        let mut out = String::from("// Managed by NiriDesk native desktop settings.\n");

        if self.focus_follows_mouse {
            out.push_str("\ninput {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n}\n");
        }

        out.push_str("\nlayout {\n");
        out.push_str(&format!("    gaps {}\n", self.gaps));
        if self.struts_left != 0
            || self.struts_right != 0
            || self.struts_top != 0
            || self.struts_bottom != 0
        {
            out.push_str("    struts {\n");
            out.push_str(&format!("        left {}\n", self.struts_left));
            out.push_str(&format!("        right {}\n", self.struts_right));
            out.push_str(&format!("        top {}\n", self.struts_top));
            out.push_str(&format!("        bottom {}\n", self.struts_bottom));
            out.push_str("    }\n");
        }
        out.push_str(&format!(
            "    center-focused-column \"{}\"\n",
            escape_kdl_str(&self.center_focused_column)
        ));
        if self.always_center_single_column {
            out.push_str("    always-center-single-column\n");
        }
        out.push_str(&format!(
            "    default-column-width {{ proportion {:.5}; }}\n",
            self.default_column_width
        ));
        if !self.preset_column_widths.is_empty() {
            out.push_str("    preset-column-widths {\n");
            for p in &self.preset_column_widths {
                if (0.1..=1.0).contains(p) {
                    out.push_str(&format!("        proportion {:.5}\n", p));
                }
            }
            out.push_str("    }\n");
        }
        if !self.focus_ring_enabled {
            out.push_str("    focus-ring { off; }\n");
        } else if self.focus_ring_explicit
            || self.focus_ring_width != Self::default().focus_ring_width
        {
            out.push_str(&format!(
                "    focus-ring {{\n        width {}\n    }}\n",
                self.focus_ring_width
            ));
        }
        if self.border_enabled {
            out.push_str(&format!(
                "    border {{\n        on\n        width {}\n    }}\n",
                self.border_width
            ));
        } else {
            out.push_str("    border { off; }\n");
        }
        out.push_str("}\n");

        out.push_str("\nanimations {\n");
        if !self.animations_enabled {
            out.push_str("    off\n");
        } else {
            out.push_str(&format!("    slowdown {:.2}\n", self.animation_slowdown));
        }
        out.push_str("}\n");

        if !self.overview.is_empty() {
            out.push_str("\noverview {\n");
            if let Some(z) = self.overview.zoom {
                out.push_str(&format!("    zoom {z:.2}\n"));
            }
            if let Some(ref c) = self.overview.backdrop_color {
                let trimmed = c.trim();
                if !trimmed.is_empty() {
                    out.push_str(&format!(
                        "    backdrop-color \"{}\"\n",
                        escape_kdl_str(trimmed)
                    ));
                }
            }
            match self.overview.workspace_shadow_enabled {
                Some(true) => out.push_str("    workspace-shadow { on; }\n"),
                Some(false) => out.push_str("    workspace-shadow { off; }\n"),
                None => {}
            }
            out.push_str("}\n");
        }

        for cmd in &self.startup_commands {
            if cmd.is_empty() {
                continue;
            }
            out.push_str("spawn-at-startup");
            for arg in cmd {
                out.push_str(&format!(" \"{}\"", escape_kdl_str(arg)));
            }
            out.push('\n');
        }

        Ok(out)
    }

    /// Atomically write `desktop-settings.kdl` gated by `niri validate -c <root_config>`.
    pub async fn save_validated(
        &self,
        root_config: &Path,
        desktop_kdl_path: &Path,
    ) -> Result<(), SystemOpsError> {
        let rendered = self.render_kdl()?;
        atomic_write_kdl_validated(root_config, desktop_kdl_path, &rendered).await?;
        Ok(())
    }
}

fn strip_kdl_line_comment(raw: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b'/' && idx + 1 < bytes.len() && bytes[idx + 1] == b'/' {
            return raw[..idx].trim();
        }
        idx += 1;
    }
    raw.trim()
}

fn count_kdl_braces_outside_quotes(line: &str) -> (usize, usize) {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut opens = 0_usize;
    let mut closes = 0_usize;
    for b in line.bytes() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else {
            match b {
                b'"' => in_quotes = true,
                b'{' => opens += 1,
                b'}' => closes += 1,
                _ => {}
            }
        }
    }
    (opens, closes)
}

fn kdl_line_opens_block(line: &str, keyword: &str) -> bool {
    let Some(idx) = find_kdl_token(line, keyword) else {
        return false;
    };
    line[idx + keyword.len()..].contains('{')
}

fn find_kdl_token(line: &str, keyword: &str) -> Option<usize> {
    if keyword.is_empty() {
        return None;
    }
    let bytes = line.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = line[search_from..].find(keyword) {
        let idx = search_from + rel;
        let left_ok = idx == 0
            || bytes[idx - 1].is_ascii_whitespace()
            || matches!(bytes[idx - 1], b'{' | b';');
        let after_idx = idx + keyword.len();
        let right_ok = after_idx >= bytes.len()
            || bytes[after_idx].is_ascii_whitespace()
            || matches!(bytes[after_idx], b'{' | b';' | b'"' | b'=');
        if left_ok && right_ok {
            return Some(idx);
        }
        search_from = idx + keyword.len();
    }
    None
}

fn extract_kdl_quoted_after(line: &str, keyword: &str) -> Option<String> {
    let idx = find_kdl_token(line, keyword)?;
    let rest = line[idx + keyword.len()..].trim_start();
    let start = rest.find('"')? + 1;
    let mut out = String::new();
    let mut chars = rest[start..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                out.push(esc);
            }
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_all_kdl_quoted(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut cur = String::new();
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
                    }
                } else if inner == '"' {
                    break;
                } else {
                    cur.push(inner);
                }
            }
            out.push(cur);
        }
    }
    out
}

fn extract_kdl_number_after<T: std::str::FromStr>(line: &str, keyword: &str) -> Option<T> {
    let idx = find_kdl_token(line, keyword)?;
    let after = &line[idx + keyword.len()..];
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let tok = after
        .split_whitespace()
        .next()?
        .trim_end_matches([';', '}']);
    tok.parse::<T>().ok()
}

/// XDG MIME default application categories managed in Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultAppRole {
    Browser,
    FileManager,
    Terminal,
    Editor,
    ImageViewer,
    VideoPlayer,
}

impl DefaultAppRole {
    pub const ALL: [Self; 6] = [
        Self::Browser,
        Self::FileManager,
        Self::Terminal,
        Self::Editor,
        Self::ImageViewer,
        Self::VideoPlayer,
    ];

    pub const fn mime_types(self) -> &'static [&'static str] {
        match self {
            Self::Browser => &[
                "x-scheme-handler/http",
                "x-scheme-handler/https",
                "text/html",
            ],
            Self::FileManager => &["inode/directory"],
            Self::Terminal => &["x-scheme-handler/terminal"],
            Self::Editor => &["text/plain"],
            Self::ImageViewer => &["image/png", "image/jpeg", "image/webp"],
            Self::VideoPlayer => &["video/mp4", "video/x-matroska", "video/webm"],
        }
    }
}

/// Query current default `.desktop` IDs for all 6 `DefaultAppRole`s concurrently via `xdg-mime`.
pub async fn query_default_apps() -> HashMap<DefaultAppRole, Option<String>> {
    let mut out = HashMap::new();
    if !command_in_path("xdg-mime") {
        for role in DefaultAppRole::ALL {
            out.insert(role, None);
        }
        return out;
    }

    let mut set = JoinSet::new();
    for role in DefaultAppRole::ALL {
        let primary_mime = role.mime_types()[0];
        set.spawn(async move {
            let val = tokio::time::timeout(
                Duration::from_secs(2),
                Command::new("xdg-mime")
                    .args(["query", "default", primary_mime])
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());
            (role, val)
        });
    }
    while let Some(res) = set.join_next().await {
        if let Ok((role, val)) = res {
            out.insert(role, val);
        }
    }
    out
}

/// Assign `desktop_id` (e.g. `"firefox.desktop"`) to all MIME types for `role` via `xdg-mime default`.
pub async fn set_default_app(
    role: DefaultAppRole,
    desktop_id: &str,
) -> Result<(), SystemOpsError> {
    let trimmed = desktop_id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || !trimmed.ends_with(".desktop")
        || trimmed.contains('/')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid desktop entry ID: {trimmed}"
        )));
    }
    if !command_in_path("xdg-mime") {
        return Err(SystemOpsError::CommandFailed(
            "xdg-mime is not installed".into(),
        ));
    }
    let mut cmd = Command::new("xdg-mime");
    cmd.arg("default")
        .arg(trimmed)
        .args(role.mime_types())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let res = tokio::time::timeout(Duration::from_secs(5), cmd.output())
        .await
        .map_err(|_| SystemOpsError::CommandFailed("xdg-mime default timed out".into()))??;
    if !res.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&res.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Structured reader/writer for `~/.local/state/niridesk/appearance.json` & `language.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppearanceConfigFile {
    #[serde(default = "default_niridesk_preset")]
    pub preset: String,
    #[serde(default = "default_dark_mode")]
    pub color_mode: String,
    #[serde(default = "default_comfort_eye")]
    pub eye_care: String,
    #[serde(default)]
    pub corner_profile: Option<String>,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_ui_font_name")]
    pub font: String,
    #[serde(default = "default_ui_font_size")]
    pub font_size: f64,
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    #[serde(default = "default_mono_font_name")]
    pub mono_font: String,
    #[serde(default = "default_mono_font_size")]
    pub mono_size: f64,
    #[serde(default)]
    pub icon_theme: Option<String>,
    #[serde(default)]
    pub audio_overamp: bool,
    #[serde(default = "default_panel_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true_val")]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    /// Explicit opt-in gate for Phase 1B Dynamic Wallpaper Color Extraction (defaults to `false`
    /// so legacy configs containing dormant `wallpaper_colors: true` never overwrite curated presets).
    #[serde(default)]
    pub dynamic_palette_active: bool,
    #[serde(default)]
    pub dynamic_variant: Option<String>,
    #[serde(default)]
    pub dynamic_seeds: Vec<String>,
    /// `None` = automatic (`true` in dynamic mode, `false` for static presets); `Some(b)` = explicit user preference.
    #[serde(default)]
    pub optical_frost_ring: Option<bool>,
    /// Optional OKLCH hue nudge in degrees (`-30.0..=30.0`) for dynamic wallpaper palettes.
    #[serde(default)]
    pub hue_nudge_deg: Option<f32>,
    /// Optional OKLCH chroma multiplier (`0.50..=1.35`) for dynamic wallpaper palettes.
    #[serde(default)]
    pub chroma_scale: Option<f32>,
    #[serde(default)]
    pub rail_edge: DockEdge,
    #[serde(default)]
    pub rail_style: niridesk_ipc::RailStyle,
    #[serde(default = "default_true_val")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub custom_opacity: Option<bool>,
    #[serde(default = "default_stage_ui_residence")]
    pub stage_ui_residence: String,
    #[serde(default = "default_ui_gtk_renderer")]
    pub ui_gtk_renderer: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_stage_ui_residence() -> String {
    "balanced_resident".to_string()
}
fn default_ui_gtk_renderer() -> String {
    "vulkan_first".to_string()
}

fn default_niridesk_preset() -> String {
    "niridesk_architectural".to_string()
}
fn default_dark_mode() -> String {
    "dark".to_string()
}
fn default_comfort_eye() -> String {
    "comfort".to_string()
}
fn default_ui_font_name() -> String {
    "Noto Sans CJK SC".to_string()
}
fn default_ui_font_size() -> f64 {
    14.0
}
fn default_font_scale() -> f32 {
    1.0
}
fn default_mono_font_name() -> String {
    "JetBrainsMono Nerd Font".to_string()
}
fn default_mono_font_size() -> f64 {
    11.5
}
fn default_panel_opacity() -> f64 {
    0.95
}

impl Default for AppearanceConfigFile {
    fn default() -> Self {
        Self {
            preset: default_niridesk_preset(),
            color_mode: default_dark_mode(),
            eye_care: default_comfort_eye(),
            corner_profile: None,
            reduced_motion: false,
            font: default_ui_font_name(),
            font_size: default_ui_font_size(),
            font_scale: 1.0,
            mono_font: default_mono_font_name(),
            mono_size: default_mono_font_size(),
            icon_theme: None,
            audio_overamp: false,
            opacity: default_panel_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            dynamic_palette_active: false,
            dynamic_variant: None,
            dynamic_seeds: Vec::new(),
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
            rail_edge: DockEdge::Left,
            rail_style: niridesk_ipc::RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            custom_opacity: None,
            stage_ui_residence: default_stage_ui_residence(),
            ui_gtk_renderer: default_ui_gtk_renderer(),
            extra: Map::new(),
        }
    }
}

impl AppearanceConfigFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("appearance.json")
    }

    pub fn load_from(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<(), SystemOpsError> {
        let mut clamped = self.clone();
        clamped.opacity = if clamped.opacity.is_finite() {
            clamped.opacity.clamp(0.65, 1.0)
        } else {
            Self::default().opacity
        };
        clamped.font_scale = if clamped.font_scale.is_finite() {
            clamped.font_scale.clamp(0.85, 1.35)
        } else {
            Self::default().font_scale
        };
        clamped.hue_nudge_deg = clamped
            .hue_nudge_deg
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-30.0, 30.0));
        clamped.chroma_scale = clamped
            .chroma_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.50, 1.35));
        clamped.stage_ui_residence = match clamped
            .stage_ui_residence
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "balanced_resident" | "balanced-resident" | "balanced" | "resident" => {
                "balanced_resident".to_string()
            }
            "eco_on_demand" | "eco-on-demand" | "eco" | "on_demand" | "on-demand" => {
                "eco_on_demand".to_string()
            }
            "ultra_low_latency" | "ultra-low-latency" | "ultra" | "prewarm" => {
                "ultra_low_latency".to_string()
            }
            _ => default_stage_ui_residence(),
        };
        clamped.ui_gtk_renderer = match clamped
            .ui_gtk_renderer
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "vulkan_first" | "vulkan-first" | "vulkan" => "vulkan_first".to_string(),
            "gl_forced" | "gl-forced" | "gl" | "opengl" => "gl_forced".to_string(),
            "auto" | "automatic" => "auto".to_string(),
            _ => default_ui_gtk_renderer(),
        };
        let mut bytes = serde_json::to_vec_pretty(&clamped)?;
        bytes.push(b'\n');
        atomic_write_file(path, &bytes, 0o644)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageConfigFile {
    #[serde(default = "default_zh_locale")]
    pub ui_language: String,
    #[serde(default)]
    pub session_locale: String,
    #[serde(default = "default_true_val")]
    pub clock_sync_system_tz: bool,
    #[serde(default)]
    pub clock_timezone: String,
}

fn default_zh_locale() -> String {
    "zh_CN".to_string()
}

impl Default for LanguageConfigFile {
    fn default() -> Self {
        Self {
            ui_language: default_zh_locale(),
            session_locale: String::new(),
            clock_sync_system_tz: true,
            clock_timezone: String::new(),
        }
    }
}

impl LanguageConfigFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("language.json")
    }

    pub fn load_from(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Return the active independent clock IANA timezone when `clock_sync_system_tz` is `false`
    /// and `clock_timezone` is a valid installed IANA timezone identifier.
    pub fn effective_clock_timezone(&self) -> Option<&str> {
        if self.clock_sync_system_tz {
            return None;
        }
        let tz = self.clock_timezone.trim();
        if !tz.is_empty() && is_valid_iana_timezone(tz) {
            Some(tz)
        } else {
            None
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), SystemOpsError> {
        let normalized = if self.ui_language.starts_with("en") {
            "en_US"
        } else {
            "zh_CN"
        };
        let clean_tz = self.clock_timezone.trim();
        let valid_tz = if !clean_tz.is_empty() && is_valid_iana_timezone(clean_tz) {
            clean_tz.to_string()
        } else {
            String::new()
        };
        let clean = Self {
            ui_language: normalized.to_string(),
            session_locale: self.session_locale.clone(),
            clock_sync_system_tz: self.clock_sync_system_tz || valid_tz.is_empty(),
            clock_timezone: valid_tz,
        };
        let mut bytes = serde_json::to_vec_pretty(&clean)?;
        bytes.push(b'\n');
        atomic_write_file(path, &bytes, 0o600)?;
        Ok(())
    }
}

// ============================================================================
// System Timezone Inspection & Polkit-Authenticated Switcher
// ============================================================================

const ZONEINFO_ROOT: &str = "/usr/share/zoneinfo";

/// Validate that `tz` is a safe, installed IANA timezone identifier under `/usr/share/zoneinfo`.
pub fn is_valid_iana_timezone(tz: &str) -> bool {
    let trimmed = tz.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("..")
        || trimmed.contains("//")
    {
        return false;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
    {
        return false;
    }
    Path::new(ZONEINFO_ROOT).join(trimmed).is_file()
}

/// Read the active OS system timezone directly from `/etc/localtime` without spawning subprocesses.
pub fn read_system_timezone() -> String {
    if let Ok(resolved) = fs::canonicalize("/etc/localtime") {
        let s = resolved.to_string_lossy();
        if let Some(rel) = s.strip_prefix("/usr/share/zoneinfo/")
            && !rel.is_empty()
        {
            return rel.to_string();
        }
    }
    if let Ok(raw) = fs::read_to_string("/etc/timezone") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && is_valid_iana_timezone(trimmed) {
            return trimmed.to_string();
        }
    }
    "UTC".to_string()
}

/// Enumerate installed canonical IANA timezones from `/usr/share/zoneinfo/zone1970.tab` (+ `UTC`).
pub fn list_available_timezones() -> Vec<String> {
    let mut zones: Vec<String> = Vec::with_capacity(440);
    if let Ok(raw) = fs::read_to_string(Path::new(ZONEINFO_ROOT).join("zone1970.tab")) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(tz) = trimmed.split('\t').nth(2) {
                let tz = tz.trim();
                if is_valid_iana_timezone(tz) {
                    zones.push(tz.to_string());
                }
            }
        }
    }
    for essential in [
        "UTC",
        "Asia/Shanghai",
        "America/New_York",
        "America/Los_Angeles",
        "Asia/Tokyo",
        "Asia/Singapore",
        "Asia/Hong_Kong",
        "Asia/Taipei",
        "Europe/London",
        "Europe/Berlin",
        "Australia/Sydney",
    ] {
        if is_valid_iana_timezone(essential) {
            zones.push(essential.to_string());
        }
    }
    zones.sort();
    zones.dedup();
    zones
}

/// Switch the OS system timezone via `systemd-timedated` (`org.freedesktop.timedate1.SetTimezone`)
/// with interactive Polkit authentication enabled.
pub async fn set_system_timezone(tz: &str) -> Result<(), SystemOpsError> {
    let clean = tz.trim();
    if !is_valid_iana_timezone(clean) {
        return Err(SystemOpsError::Validation(format!(
            "invalid IANA timezone: {clean}"
        )));
    }
    let conn = zbus::Connection::system().await?;
    conn.call_method(
        Some("org.freedesktop.timedate1"),
        "/org/freedesktop/timedate1",
        Some("org.freedesktop.timedate1"),
        "SetTimezone",
        &(clean, true),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::*;
    use crate::system_ops::current_unix_ms;

    #[tokio::test]
    async fn input_and_desktop_kdl_configurators_roundtrip_and_pass_real_niri_validate() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-sysops-kdl-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(tmp.join("conf")).unwrap();
        let root_cfg = tmp.join("config.kdl");
        let input_path = tmp.join("conf/input.kdl");
        let desktop_path = tmp.join("conf/desktop-settings.kdl");
        fs::write(
            &root_cfg,
            "include \"conf/input.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
        )
        .unwrap();

        let input_cfg = InputSettingsKdl {
            xkb_layout: "us,cn".to_string(),
            repeat_delay_ms: 220,
            repeat_rate: 45,
            mouse_accel_speed: 0.15,
            mouse_accel_profile: "flat".to_string(),
            touchpad_tap: true,
            touchpad_natural_scroll: true,
            ..InputSettingsKdl::default()
        };
        let desktop_cfg = DesktopSettingsKdl {
            gaps: 12,
            struts_left: 4,
            focus_ring_width: 3,
            default_column_width: 0.5,
            animations_enabled: true,
            animation_slowdown: 0.9,
            startup_commands: vec![vec!["fcitx5".to_string(), "-d".to_string()]],
            ..DesktopSettingsKdl::default()
        };

        // Write initial valid placeholders so `config.kdl` resolves both includes
        fs::write(&input_path, input_cfg.render_kdl().unwrap()).unwrap();
        fs::write(&desktop_path, desktop_cfg.render_kdl().unwrap()).unwrap();

        if command_in_path("niri") {
            input_cfg
                .save_validated(&root_cfg, &input_path)
                .await
                .expect("input.kdl passes niri validate");
            desktop_cfg
                .save_validated(&root_cfg, &desktop_path)
                .await
                .expect("desktop-settings.kdl passes niri validate");
        }

        let reparsed_in = InputSettingsKdl::load_from(&input_path).unwrap();
        assert_eq!(reparsed_in.xkb_layout, "us,cn");
        assert_eq!(reparsed_in.repeat_delay_ms, 220);
        assert_eq!(reparsed_in.repeat_rate, 45);

        let reparsed_desk = DesktopSettingsKdl::load_from(&desktop_path).unwrap();
        assert_eq!(reparsed_desk.gaps, 12);
        assert_eq!(reparsed_desk.struts_left, 4);
        assert_eq!(
            reparsed_desk.startup_commands,
            vec![vec!["fcitx5".to_string(), "-d".to_string()]]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn kdl_roundtrip_false_booleans_urls_and_theme_focus_ring_work() {
        // 1. InputSettingsKdl: disabling numlock / touchpad_* / workspace-auto-back-and-forth must survive roundtrip!
        let custom_in = InputSettingsKdl {
            numlock: false,
            touchpad_tap: false,
            touchpad_dwt: false,
            touchpad_natural_scroll: false,
            workspace_auto_back_and_forth: false,
            cursor_hide_when_typing: false,
            ..InputSettingsKdl::default()
        };
        let rendered_in = custom_in.render_kdl().unwrap();
        let reparsed_in = InputSettingsKdl::parse_kdl(&rendered_in);
        assert!(!reparsed_in.numlock);
        assert!(!reparsed_in.touchpad_tap);
        assert!(!reparsed_in.touchpad_dwt);
        assert!(!reparsed_in.touchpad_natural_scroll);
        assert!(!reparsed_in.workspace_auto_back_and_forth);
        assert!(!reparsed_in.cursor_hide_when_typing);

        // 2. DesktopSettingsKdl: quote-aware `//` comment stripping preserves URLs, `always_center_single_column=false`
        // survives roundtrip, and default focus-ring does NOT emit `width 3` over theme.kdl.
        let custom_desk = DesktopSettingsKdl {
            always_center_single_column: false,
            focus_ring_enabled: true,
            focus_ring_width: 3,
            focus_ring_explicit: false,
            startup_commands: vec![vec![
                "xdg-open".to_string(),
                "https://example.com/a//b".to_string(),
            ]],
            ..DesktopSettingsKdl::default()
        };
        let rendered_desk = custom_desk.render_kdl().unwrap();
        assert!(
            !rendered_desk.contains("focus-ring"),
            "must not override theme-owned focus-ring width unless explicitly configured"
        );
        let reparsed_desk = DesktopSettingsKdl::parse_kdl(&rendered_desk);
        assert!(!reparsed_desk.always_center_single_column);
        assert_eq!(
            reparsed_desk.startup_commands,
            vec![vec![
                "xdg-open".to_string(),
                "https://example.com/a//b".to_string(),
            ]]
        );
    }

    #[tokio::test]
    async fn input_kdl_preserves_tap_button_map_hide_after_inactive_and_warp_mouse() {
        // 1. Live `niri/conf/input.kdl` lossless parse -> render -> re-parse round-trip
        let live_input =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../niri/conf/input.kdl");
        let parsed_live = InputSettingsKdl::load_from(&live_input).unwrap();
        assert_eq!(
            parsed_live.touchpad_tap_button_map.as_deref(),
            Some("left-right-middle")
        );
        assert_eq!(parsed_live.cursor_hide_after_inactive_ms, Some(3000));
        assert_eq!(parsed_live.warp_mouse_to_focus, None);

        let rerendered = parsed_live.render_kdl().unwrap();
        assert!(rerendered.contains("tap-button-map \"left-right-middle\""));
        assert!(rerendered.contains("hide-after-inactive-ms 3000"));
        assert_eq!(InputSettingsKdl::parse_kdl(&rerendered), parsed_live);

        // 2. Custom `warp-mouse-to-focus` + `left-middle-right` + disabled `hide-after-inactive-ms`
        let custom = InputSettingsKdl {
            touchpad_tap_button_map: Some("left-middle-right".into()),
            cursor_hide_after_inactive_ms: None,
            warp_mouse_to_focus: Some("center-xy".into()),
            ..InputSettingsKdl::default()
        };
        let rendered_custom = custom.render_kdl().unwrap();
        assert!(rendered_custom.contains("tap-button-map \"left-middle-right\""));
        assert!(rendered_custom.contains("warp-mouse-to-focus mode=\"center-xy\""));
        assert!(!rendered_custom.contains("hide-after-inactive-ms"));
        assert_eq!(InputSettingsKdl::parse_kdl(&rendered_custom), custom);

        // 3. Bare `warp-mouse-to-focus` without `mode` attribute + real `niri validate -c` check
        let bare = InputSettingsKdl {
            warp_mouse_to_focus: Some(String::new()),
            ..InputSettingsKdl::default()
        };
        let rendered_bare = bare.render_kdl().unwrap();
        assert!(rendered_bare.contains("    warp-mouse-to-focus\n"));
        assert_eq!(InputSettingsKdl::parse_kdl(&rendered_bare), bare);

        if command_in_path("niri") {
            let tmp_dir = env::temp_dir().join(format!(
                "niridesk-input-kdl-val-{}-{}",
                std::process::id(),
                current_unix_ms()
            ));
            fs::create_dir_all(&tmp_dir).unwrap();
            let tmp_kdl = tmp_dir.join("input.kdl");
            bare.save_validated(&tmp_kdl, &tmp_kdl)
                .await
                .expect("bare warp-mouse-to-focus + tap-button-map must pass niri validate");
            custom
                .save_validated(&tmp_kdl, &tmp_kdl)
                .await
                .expect("mode=\"center-xy\" must pass niri validate");
            let _ = fs::remove_dir_all(&tmp_dir);
        }
    }

    #[test]
    fn fuzz_kdl_parsers_never_panics() {
        let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
        let kdl_tokens = [
            "input {", "binds {", "touchpad {", "mouse {", "cursor {", "focus-ring {", "layout {",
            "spawn-at-startup", "tap-button-map", "hide-after-inactive-ms", "warp-mouse-to-focus",
            "mode=\"center-xy\"", "numlock", "off", "true", "false", "//", "/*", "*/", "{", "}",
            "\"", "#\"", "\"#", "\n", " ", "\\", "999999999999", "-999", "\u{65e5}", "\0",
        ];

        for i in 0..650 {
            let mut kdl = String::new();
            for _ in 0..((i % 24) + 1) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                kdl.push_str(kdl_tokens[(seed >> 32) as usize % kdl_tokens.len()]);
            }

            let _ = InputSettingsKdl::parse_kdl(&kdl);
            let _ = DesktopSettingsKdl::parse_kdl(&kdl);
        }
    }

    #[test]
    fn appearance_config_roundtrips_and_clamps_hue_nudge_and_chroma_scale() {
        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-app-tuning-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let path = tmp_dir.join("appearance.json");

        // Legacy JSON missing both fields deserializes cleanly as `None`.
        fs::write(&path, r#"{"preset":"niridesk_architectural"}"#).unwrap();
        let legacy = AppearanceConfigFile::load_from(&path);
        assert_eq!(legacy.hue_nudge_deg, None);
        assert_eq!(legacy.chroma_scale, None);

        // In-range values round-trip faithfully.
        let cfg = AppearanceConfigFile {
            hue_nudge_deg: Some(15.5),
            chroma_scale: Some(1.2),
            ..AppearanceConfigFile::default()
        };
        cfg.save_to(&path).unwrap();
        let loaded = AppearanceConfigFile::load_from(&path);
        assert_eq!(loaded.hue_nudge_deg, Some(15.5));
        assert_eq!(loaded.chroma_scale, Some(1.2));

        // Out-of-range values clamp safely, and non-finite becomes `None`.
        let clamped_cfg = AppearanceConfigFile {
            hue_nudge_deg: Some(99.0),
            chroma_scale: Some(0.1),
            ..AppearanceConfigFile::default()
        };
        clamped_cfg.save_to(&path).unwrap();
        let loaded_clamped = AppearanceConfigFile::load_from(&path);
        assert_eq!(loaded_clamped.hue_nudge_deg, Some(30.0));
        assert_eq!(loaded_clamped.chroma_scale, Some(0.50));

        let nan_cfg = AppearanceConfigFile {
            hue_nudge_deg: Some(f32::NAN),
            chroma_scale: Some(f32::INFINITY),
            ..AppearanceConfigFile::default()
        };
        nan_cfg.save_to(&path).unwrap();
        let loaded_nan = AppearanceConfigFile::load_from(&path);
        assert_eq!(loaded_nan.hue_nudge_deg, None);
        assert_eq!(loaded_nan.chroma_scale, None);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn gestures_and_overview_kdl_roundtrip_and_pass_niri_validate() {
        assert_eq!(InputSettingsKdl::default().xcursor_theme, "Adwaita");

        let custom_in = InputSettingsKdl {
            gestures: GesturesSettingsKdl {
                hot_corners_top_left: true,
                hot_corners_bottom_right: true,
                dnd_edge_view_scroll_enabled: true,
                dnd_edge_view_scroll_trigger_width: 40,
                dnd_edge_view_scroll_delay_ms: 120,
                dnd_edge_view_scroll_max_speed: 1800,
                dnd_edge_workspace_switch_enabled: true,
                dnd_edge_workspace_switch_trigger_height: 60,
                dnd_edge_workspace_switch_delay_ms: 150,
                dnd_edge_workspace_switch_max_speed: 1200,
                ..GesturesSettingsKdl::default()
            },
            ..InputSettingsKdl::default()
        };
        let rendered_in = custom_in.render_kdl().unwrap();
        assert!(rendered_in.contains("top-left"));
        assert!(rendered_in.contains("bottom-right"));
        assert!(rendered_in.contains("dnd-edge-view-scroll"));
        assert!(rendered_in.contains("dnd-edge-workspace-switch"));
        let reparsed_in = InputSettingsKdl::parse_kdl(&rendered_in);
        assert_eq!(reparsed_in.gestures, custom_in.gestures);

        let custom_desk = DesktopSettingsKdl {
            overview: OverviewSettingsKdl {
                zoom: Some(0.55),
                backdrop_color: Some("#1e1e2e".into()),
                workspace_shadow_enabled: Some(true),
            },
            ..DesktopSettingsKdl::default()
        };
        let rendered_desk = custom_desk.render_kdl().unwrap();
        assert!(rendered_desk.contains("overview {"));
        assert!(rendered_desk.contains("zoom 0.55"));
        assert!(rendered_desk.contains("backdrop-color \"#1e1e2e\""));
        assert!(rendered_desk.contains("workspace-shadow { on; }"));
        let reparsed_desk = DesktopSettingsKdl::parse_kdl(&rendered_desk);
        assert_eq!(reparsed_desk.overview, custom_desk.overview);

        // Invalid overview hex / zoom rejected before writing
        let bad_desk = DesktopSettingsKdl {
            overview: OverviewSettingsKdl {
                zoom: Some(2.0),
                ..OverviewSettingsKdl::default()
            },
            ..DesktopSettingsKdl::default()
        };
        assert!(bad_desk.render_kdl().is_err());

        if command_in_path("niri") {
            let tmp_dir = env::temp_dir().join(format!(
                "niridesk-gestures-ov-{}-{}",
                std::process::id(),
                current_unix_ms()
            ));
            fs::create_dir_all(&tmp_dir).unwrap();
            let in_path = tmp_dir.join("input.kdl");
            let desk_path = tmp_dir.join("desktop-settings.kdl");
            custom_in
                .save_validated(&in_path, &in_path)
                .await
                .expect("gestures input.kdl must pass niri validate");
            custom_desk
                .save_validated(&desk_path, &desk_path)
                .await
                .expect("overview desktop-settings.kdl must pass niri validate");
            let _ = fs::remove_dir_all(&tmp_dir);
        }
    }
}
