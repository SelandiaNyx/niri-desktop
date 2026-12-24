//! Niri `conf/input.kdl` parser, validator, renderer, and atomic validated writer.
//!
//! - **What this file owns**: [`InputSettingsKdl`] covering keyboard/XKB, touchpad, mouse,
//!   cursor, `warp-mouse-to-focus`, and `gestures` blocks.
//! - **Explicitly does NOT own**: `conf/desktop-settings.kdl` (`desktop_kdl.rs`) or monitor
//!   output geometry (`conf/display-settings.kdl`).
//! - **Safety invariant**: Every write runs `atomic_write_kdl_validated` (`niri validate -c`).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::niri::atomic_write_kdl_validated;
use crate::system_ops::SystemOpsError;

use super::gestures_overview_kdl::GesturesSettingsKdl;
use super::kdl_helpers::{
    count_kdl_braces_outside_quotes, escape_kdl_str, extract_kdl_number_after,
    extract_kdl_quoted_after, find_kdl_token, kdl_line_opens_block, strip_kdl_line_comment,
};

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
        match crate::fs_safe::read_string_bounded_strict(path, 512 * 1024, false) {
            Ok(raw) => Ok(Self::parse_kdl(&raw)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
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
