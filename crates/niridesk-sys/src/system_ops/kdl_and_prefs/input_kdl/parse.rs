//! Quote-aware parser and bounded file loader for Niri `conf/input.kdl`.
//!
//! - **What this file owns**: `InputSettingsKdl::parse_kdl` and `InputSettingsKdl::load_from`.
//! - **Explicitly does NOT own**: Range validation (`validate.rs`), KDL rendering (`render.rs`),
//!   or surgical in-place comment-preserving cursor edits (`desktop_appearance::gtk_and_kdl`).
//! - **Safety invariant**: Strips line comments outside quotes only, tracks block nesting safely
//!   against unbalanced braces, resets boolean/optional flags only when their owning block is
//!   explicitly present (preserving default cursor theme/size when omitted), and enforces a
//!   512 KiB read cap via `read_string_bounded_strict`.

use std::path::Path;

use crate::system_ops::SystemOpsError;

use super::super::kdl_helpers::{
    count_kdl_braces_outside_quotes, extract_kdl_number_after, extract_kdl_quoted_after,
    find_kdl_token, kdl_line_opens_block, strip_kdl_line_comment,
};
use super::InputSettingsKdl;

impl InputSettingsKdl {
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
                if let Some(n) = extract_kdl_number_after::<f64>(line, "accel-speed")
                    && n.is_finite()
                {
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
                if let Some(n) = extract_kdl_number_after::<f64>(line, "accel-speed")
                    && n.is_finite()
                {
                    cfg.mouse_accel_speed = n;
                }
                if let Some(val) = extract_kdl_quoted_after(line, "accel-profile") {
                    cfg.mouse_accel_profile = val;
                }
                if let Some(n) = extract_kdl_number_after::<f64>(line, "scroll-factor")
                    && n.is_finite()
                {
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
}
