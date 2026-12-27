//! Niri `conf/desktop-settings.kdl` parser, validator, renderer, and atomic validated writer.
//!
//! - **What this file owns**: [`DesktopSettingsKdl`] covering layout gaps/struts, focus-ring/border,
//!   column widths, animations, `overview`, and `spawn-at-startup` entries.
//! - **Explicitly does NOT own**: `conf/input.kdl` (`input_kdl.rs`) or theme token colors
//!   (`theme/theme.kdl`).
//! - **Safety invariant**: Every write runs `atomic_write_kdl_validated` (`niri validate -c`).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::niri::atomic_write_kdl_validated;
use crate::system_ops::SystemOpsError;

use super::gestures_overview_kdl::OverviewSettingsKdl;
use super::kdl_helpers::{
    count_kdl_braces_outside_quotes, escape_kdl_str, extract_all_kdl_quoted,
    extract_kdl_number_after, extract_kdl_quoted_after, find_kdl_token, has_control_or_bidi,
    kdl_line_opens_block, strip_kdl_line_comment,
};

const MAX_PRESET_WIDTHS: usize = 32;
const MAX_STARTUP_COMMANDS: usize = 64;
const MAX_STARTUP_ARGS: usize = 64;
const MAX_STARTUP_ARG_BYTES: usize = 4096;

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
        if !self.default_column_width.is_finite()
            || !(0.15..=1.0).contains(&self.default_column_width)
        {
            return Err(SystemOpsError::Validation(
                "default column width proportion must be in 0.15..=1.0".into(),
            ));
        }
        if self.preset_column_widths.len() > MAX_PRESET_WIDTHS
            || self
                .preset_column_widths
                .iter()
                .any(|p| !p.is_finite() || !(0.1..=1.0).contains(p))
        {
            return Err(SystemOpsError::Validation(
                "preset column widths must contain at most 32 finite values in 0.1..=1.0".into(),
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
        if !self.animation_slowdown.is_finite() || !(0.1..=5.0).contains(&self.animation_slowdown) {
            return Err(SystemOpsError::Validation(
                "animation slowdown must be in 0.1..=5.0".into(),
            ));
        }
        if self.startup_commands.len() > MAX_STARTUP_COMMANDS {
            return Err(SystemOpsError::Validation(
                "startup commands exceed maximum limit of 64".into(),
            ));
        }
        for cmd in &self.startup_commands {
            if cmd.len() > MAX_STARTUP_ARGS {
                return Err(SystemOpsError::Validation(
                    "startup command exceeds maximum of 64 arguments".into(),
                ));
            }
            for arg in cmd {
                if arg.len() > MAX_STARTUP_ARG_BYTES || has_control_or_bidi(arg) {
                    return Err(SystemOpsError::Validation(
                        "startup command argument contains forbidden control/Bidi chars or exceeds length limit"
                            .into(),
                    ));
                }
            }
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
                    if let Some(p) = extract_kdl_number_after::<f64>(line, "proportion")
                        && p.is_finite()
                    {
                        cfg.default_column_width = p;
                    }
                }
                "presets" => {
                    if parsed_presets.len() < MAX_PRESET_WIDTHS
                        && let Some(p) = extract_kdl_number_after::<f64>(line, "proportion")
                        && p.is_finite()
                    {
                        parsed_presets.push(p);
                    }
                }
                "animations" => {
                    if find_kdl_token(line, "off").is_some() {
                        cfg.animations_enabled = false;
                    }
                    if let Some(s) = extract_kdl_number_after::<f64>(line, "slowdown")
                        && s.is_finite()
                    {
                        cfg.animation_slowdown = s;
                    }
                }
                "overview" => {
                    if let Some(z) = extract_kdl_number_after::<f64>(line, "zoom")
                        && z.is_finite()
                    {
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

            if cfg.startup_commands.len() < MAX_STARTUP_COMMANDS
                && let Some(rest) = line.strip_prefix("spawn-at-startup")
                && rest.starts_with(char::is_whitespace)
            {
                let mut args = extract_all_kdl_quoted(rest);
                args.truncate(MAX_STARTUP_ARGS);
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
        match crate::fs_safe::read_string_bounded_strict(path, 512 * 1024, false) {
            Ok(raw) => Ok(Self::parse_kdl(&raw)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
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
