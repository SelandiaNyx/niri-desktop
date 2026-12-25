//! Niri 26.04 `conf/input.kdl` renderer and `niri validate -c` gated atomic writer.
//!
//! - **What this file owns**: `InputSettingsKdl::render_kdl` and `InputSettingsKdl::save_validated`.
//! - **Explicitly does NOT own**: Parsing (`parse.rs`) or standalone range checks (`validate.rs`).
//! - **Safety invariant**: Calls `self.validate_ranges()?` before rendering, escapes all string
//!   values for KDL, emits the Studio-managed header comment, and commits every disk write via
//!   `atomic_write_kdl_validated` (`niri validate -c`).

use std::path::Path;

use crate::niri::atomic_write_kdl_validated;
use crate::system_ops::SystemOpsError;

use super::super::kdl_helpers::escape_kdl_str;
use super::InputSettingsKdl;

impl InputSettingsKdl {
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
