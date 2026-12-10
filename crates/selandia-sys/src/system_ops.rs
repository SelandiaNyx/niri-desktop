//! Comprehensive system control, input/desktop KDL configurator, SwayNC-compatible notification
//! rule engine, zero-spawn `/proc` task & GPU routing inspector, systemd/journalctl/UDisks2/pacman/
//! container/security probes, categorized config editor with unified diff & undo, 7-layer health
//! audit, and transactional Factory Defaults restorer.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use selandia_ipc::DockEdge;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::process::Command;
use zbus::{Connection, Proxy, Variant};

use crate::apps_and_store::GpuLaunchMode;
use crate::audio::pulse_library_version;
use crate::db::{StateStore, StoreError, sha256_hex, state_root_dir};
use crate::hardware::{
    DiskTelemetry, ThermalSensor, discover_gpus, sample_disk_statvfs,
};
use crate::niri::{
    NiriError, atomic_write_kdl_validated, default_niri_config_path, validate_niri_config,
};

#[derive(Debug, Error)]
pub enum SystemOpsError {
    #[error("system I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri configuration error: {0}")]
    Niri(#[from] NiriError),

    #[error("SQLite store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("permission or safety guard rejected operation: {0}")]
    PermissionDenied(String),

    #[error("command failed: {0}")]
    CommandFailed(String),
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.selandia-ops-tmp-{}-{}",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
        std::process::id(),
        current_unix_ms()
    ));
    fs::write(&tmp, bytes)?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn escape_kdl_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

// ============================================================================
// 1. Input & Desktop KDL Configurator, `xdg-mime`, `appearance.json` & `language.json`
// ============================================================================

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
            xcursor_theme: "Bibata-Modern-Classic".to_string(),
            xcursor_size: 24,
            cursor_hide_when_typing: true,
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
        if !(16..=96).contains(&self.xcursor_size) {
            return Err(SystemOpsError::Validation(
                "xcursor-size must be in 16..=96".into(),
            ));
        }
        Ok(())
    }

    /// Parse `niri/conf/input.kdl` into structured `InputSettingsKdl`.
    pub fn parse_kdl(src: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = "";

        for raw in src.lines() {
            let line = raw.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("keyboard") && line.contains('{') {
                section = "keyboard";
            } else if line.starts_with("touchpad") && line.contains('{') {
                section = "touchpad";
            } else if line.starts_with("mouse") && line.contains('{') {
                section = "mouse";
            } else if line.starts_with("cursor") && line.contains('{') {
                section = "cursor";
                cfg.cursor_hide_when_typing = false;
            }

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
            } else if section == "touchpad" {
                if line == "tap" || line.starts_with("tap ") || line.starts_with("tap;") {
                    cfg.touchpad_tap = true;
                }
                if line == "dwt" || line.starts_with("dwt ") || line.starts_with("dwt;") {
                    cfg.touchpad_dwt = true;
                }
                if line.contains("natural-scroll") {
                    cfg.touchpad_natural_scroll = true;
                }
                if line.contains("left-handed") {
                    cfg.touchpad_left_handed = true;
                }
                if line.contains("disabled-on-external-mouse") {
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
            } else if section == "mouse" {
                if line.contains("natural-scroll") {
                    cfg.mouse_natural_scroll = true;
                }
                if line.contains("left-handed") {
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
                if line.contains("hide-when-typing") {
                    cfg.cursor_hide_when_typing = true;
                }
            }

            if line == "workspace-auto-back-and-forth" {
                cfg.workspace_auto_back_and_forth = true;
            }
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
        let mut out = String::from("// Managed by Selandia Studio — validated via `niri validate -c`\ninput {\n    keyboard {\n        xkb {\n");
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
        out.push_str("}\n\ngestures {\n    hot-corners { off; }\n}\n");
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
        Ok(())
    }

    pub fn parse_kdl(src: &str) -> Self {
        let mut cfg = Self {
            focus_follows_mouse: false,
            ..Self::default()
        };
        let mut block = "";
        let mut parsed_presets = Vec::new();

        for raw in src.lines() {
            let line = raw.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }

            if line.starts_with("struts") && line.contains('{') {
                block = "struts";
            } else if line.starts_with("focus-ring") && line.contains('{') {
                block = "focus-ring";
                if line.contains("off") {
                    cfg.focus_ring_enabled = false;
                }
            } else if line.starts_with("border") && line.contains('{') {
                block = "border";
                cfg.border_enabled = !line.contains("off");
            } else if line.starts_with("preset-column-widths") && line.contains('{') {
                block = "presets";
            } else if line.starts_with("default-column-width") && line.contains('{') {
                block = "default-col";
                if let Some(p) = extract_kdl_number_after::<f64>(line, "proportion") {
                    cfg.default_column_width = p;
                }
            } else if line.starts_with("animations") && line.contains('{') {
                block = "animations";
                if line.contains("off") {
                    cfg.animations_enabled = false;
                }
            }

            if line.contains("focus-follows-mouse") {
                cfg.focus_follows_mouse = true;
            }
            if let Some(g) = extract_kdl_number_after::<u32>(line, "gaps") {
                cfg.gaps = g;
            }
            if let Some(c) = extract_kdl_quoted_after(line, "center-focused-column") {
                cfg.center_focused_column = c;
            }
            if line == "always-center-single-column" {
                cfg.always_center_single_column = true;
            }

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
                    if line == "off" || line == "off;" {
                        cfg.focus_ring_enabled = false;
                    }
                    if let Some(w) = extract_kdl_number_after::<u32>(line, "width") {
                        cfg.focus_ring_width = w;
                    }
                }
                "border" => {
                    if line == "off" || line == "off;" {
                        cfg.border_enabled = false;
                    } else if line == "on" || line == "on;" {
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
                    if line == "off" || line == "off;" {
                        cfg.animations_enabled = false;
                    }
                    if let Some(s) = extract_kdl_number_after::<f64>(line, "slowdown") {
                        cfg.animation_slowdown = s;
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

            if line == "}" {
                block = "";
            }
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
        let mut out =
            String::from("// Managed by Selandia native desktop settings.\n");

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
        if self.focus_ring_enabled {
            out.push_str(&format!(
                "    focus-ring {{\n        width {}\n    }}\n",
                self.focus_ring_width
            ));
        } else {
            out.push_str("    focus-ring { off; }\n");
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

fn find_kdl_token(line: &str, keyword: &str) -> Option<usize> {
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
            || matches!(bytes[after_idx], b'{' | b';' | b'"');
        if left_ok && right_ok {
            return Some(idx);
        }
        search_from = idx + 1;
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

/// Query current default `.desktop` IDs for all 6 `DefaultAppRole`s via `xdg-mime`.
pub async fn query_default_apps() -> HashMap<DefaultAppRole, Option<String>> {
    let mut out = HashMap::new();
    for role in DefaultAppRole::ALL {
        let primary_mime = role.mime_types()[0];
        let val = if command_in_path("xdg-mime") {
            Command::new("xdg-mime")
                .args(["query", "default", primary_mime])
                .stdin(Stdio::null())
                .output()
                .await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        out.insert(role, val);
    }
    out
}

/// Assign `desktop_id` (e.g. `"firefox.desktop"`) to all MIME types for `role` via `xdg-mime default`.
pub async fn set_default_app(
    role: DefaultAppRole,
    desktop_id: &str,
) -> Result<(), SystemOpsError> {
    let trimmed = desktop_id.trim();
    if trimmed.is_empty() || !trimmed.ends_with(".desktop") || trimmed.contains('/') {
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
    cmd.arg("default").arg(trimmed).args(role.mime_types());
    let res = cmd.stdin(Stdio::null()).output().await?;
    if !res.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&res.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

/// Structured reader/writer for `~/.local/state/selandia-niri/appearance.json` & `language.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppearanceConfigFile {
    #[serde(default = "default_nyx_preset")]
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
    #[serde(default = "default_panel_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true_val")]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    #[serde(default)]
    pub rail_edge: DockEdge,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_nyx_preset() -> String {
    "nyx_architectural".to_string()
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
fn default_true_val() -> bool {
    true
}

impl Default for AppearanceConfigFile {
    fn default() -> Self {
        Self {
            preset: default_nyx_preset(),
            color_mode: default_dark_mode(),
            eye_care: default_comfort_eye(),
            corner_profile: None,
            reduced_motion: false,
            font: default_ui_font_name(),
            font_size: default_ui_font_size(),
            font_scale: 1.0,
            mono_font: default_mono_font_name(),
            mono_size: default_mono_font_size(),
            opacity: default_panel_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            rail_edge: DockEdge::Left,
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
        clamped.opacity = clamped.opacity.clamp(0.65, 1.0);
        clamped.font_scale = clamped.font_scale.clamp(0.85, 1.35);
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
// 1b. System Timezone Inspection & Polkit-Authenticated Switcher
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

// ============================================================================
// 2. Per-App Notification Rules (`NotificationRuleEngine` — SwayNC-Compatible)
// ============================================================================

const MAX_REGEX_STEPS: usize = 32_768;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationRuleAction {
    /// Display toast popup and store in drawer normally.
    ShowNormal,
    /// Suppress popup toast and silently archive into the notification drawer (`state = "muted"`).
    MuteToDrawer,
    /// Drop completely without showing popup or archiving (`state = "ignored"`).
    IgnoreCompletely,
    /// Override notification urgency (`0` = Low, `1` = Normal, `2` = Critical).
    OverrideUrgency(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true_val")]
    pub enabled: bool,
    #[serde(default)]
    pub app_name_regex: Option<String>,
    #[serde(default)]
    pub summary_regex: Option<String>,
    #[serde(default)]
    pub body_regex: Option<String>,
    #[serde(default)]
    pub category_regex: Option<String>,
    #[serde(default)]
    pub desktop_entry_regex: Option<String>,
    #[serde(default)]
    pub urgency_regex: Option<String>,
    pub action: NotificationRuleAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationEvalInput<'a> {
    pub app_name: &'a str,
    pub summary: &'a str,
    pub body: &'a str,
    pub category: &'a str,
    pub desktop_entry: &'a str,
    pub urgency: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRuleDecision {
    pub show_popup: bool,
    pub archive_to_drawer: bool,
    pub effective_urgency: u8,
    pub matched_rule_id: Option<String>,
}

/// Pure-Rust bounded regex engine supporting SwayNC patterns (`(?i)`, `^`, `$`, `.`, `*`, `+`, `?`,
/// `[a-z0-9]`, `[^...]`, `(a|b)`, `(?:...)`, `\d`, `\w`, `\s`, escapes, and `NOTEMPTY` non-empty match).
#[derive(Debug, Clone)]
struct CompiledPattern {
    node: RegexAst,
    case_insensitive: bool,
    multiline: bool,
}

#[derive(Debug, Clone)]
enum RegexAst {
    Empty,
    AnchorStart,
    AnchorEnd,
    AnyChar,
    Literal(char),
    Shorthand(char),
    CharClass {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
    CaseInsensitive(Box<RegexAst>),
    Repeat {
        inner: Box<RegexAst>,
        min: usize,
        max: Option<usize>,
    },
    Seq(Vec<RegexAst>),
    Alt(Vec<RegexAst>),
}

impl CompiledPattern {
    fn compile(pattern: &str, multiline: bool) -> Result<Self, String> {
        let mut case_insensitive = false;
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let node = parse_regex_alt(&chars, &mut pos, false, &mut case_insensitive)?;
        if pos != chars.len() {
            return Err("unexpected unmatched ')' in regex".into());
        }
        Ok(Self {
            node,
            case_insensitive,
            multiline,
        })
    }

    /// SwayNC `NOTEMPTY` search: returns `true` iff there is a non-empty match (`end > start`) in `haystack`.
    fn is_match_notempty(&self, haystack: &str) -> bool {
        if haystack.is_empty() {
            return false;
        }
        let chars: Vec<char> = haystack.chars().collect();
        for start in 0..=chars.len() {
            let mut steps = 0_usize;
            let ends = eval_regex_node(
                &self.node,
                &chars,
                start,
                self.case_insensitive,
                self.multiline,
                &mut steps,
            );
            if ends.into_iter().any(|end| end > start) {
                return true;
            }
        }
        false
    }
}

fn parse_regex_alt(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    global_ci: &mut bool,
) -> Result<RegexAst, String> {
    let mut branches = vec![parse_regex_seq(chars, pos, in_group, global_ci)?];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_regex_seq(chars, pos, in_group, global_ci)?);
    }
    if branches.len() == 1 {
        Ok(branches.pop().unwrap())
    } else {
        Ok(RegexAst::Alt(branches))
    }
}

fn parse_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    global_ci: &mut bool,
) -> Result<RegexAst, String> {
    let mut items = Vec::new();
    while *pos < chars.len() {
        let ch = chars[*pos];
        if ch == '|' || (in_group && ch == ')') {
            break;
        }
        if ch == ')' {
            return Err("unmatched ')'".into());
        }
        let atom = parse_regex_atom(chars, pos, global_ci)?;
        let quantified = if *pos < chars.len() {
            match chars[*pos] {
                '*' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: None,
                    }
                }
                '+' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 1,
                        max: None,
                    }
                }
                '?' => {
                    *pos += 1;
                    RegexAst::Repeat {
                        inner: Box::new(atom),
                        min: 0,
                        max: Some(1),
                    }
                }
                _ => atom,
            }
        } else {
            atom
        };
        if !matches!(quantified, RegexAst::Empty) {
            items.push(quantified);
        }
    }
    match items.len() {
        0 => Ok(RegexAst::Empty),
        1 => Ok(items.pop().unwrap()),
        _ => Ok(RegexAst::Seq(items)),
    }
}

fn parse_regex_atom(
    chars: &[char],
    pos: &mut usize,
    global_ci: &mut bool,
) -> Result<RegexAst, String> {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '^' => Ok(RegexAst::AnchorStart),
        '$' => Ok(RegexAst::AnchorEnd),
        '.' => Ok(RegexAst::AnyChar),
        '*' | '+' | '?' => Err("dangling quantifier".into()),
        '(' => {
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
                let mut local_ci = false;
                while *pos < chars.len() && matches!(chars[*pos], 'i' | 'm' | 's') {
                    if chars[*pos] == 'i' {
                        local_ci = true;
                    }
                    *pos += 1;
                }
                if *pos < chars.len() && chars[*pos] == ')' {
                    // Inline flag modifier e.g. `(?i)` anywhere in expression
                    *pos += 1;
                    if local_ci {
                        *global_ci = true;
                    }
                    return Ok(RegexAst::Empty);
                }
                if *pos < chars.len() && chars[*pos] == ':' {
                    // Non-capturing or scoped-flag group `(?:...)` / `(?i:...)`
                    *pos += 1;
                    let inner = parse_regex_alt(chars, pos, true, global_ci)?;
                    if *pos >= chars.len() || chars[*pos] != ')' {
                        return Err("unclosed '(?:' group".into());
                    }
                    *pos += 1;
                    return if local_ci {
                        Ok(RegexAst::CaseInsensitive(Box::new(inner)))
                    } else {
                        Ok(inner)
                    };
                }
                return Err("unsupported '(?' regex extension".into());
            }
            let inner = parse_regex_alt(chars, pos, true, global_ci)?;
            if *pos >= chars.len() || chars[*pos] != ')' {
                return Err("unclosed '(' group".into());
            }
            *pos += 1;
            Ok(inner)
        }
        '[' => {
            let mut negated = false;
            if *pos < chars.len() && chars[*pos] == '^' {
                negated = true;
                *pos += 1;
            }
            let mut ranges = Vec::new();
            let mut first = true;
            while *pos < chars.len() {
                let c = chars[*pos];
                if c == ']' && !first {
                    *pos += 1;
                    return Ok(RegexAst::CharClass { negated, ranges });
                }
                first = false;
                *pos += 1;
                let start_ch = if c == '\\' {
                    if *pos >= chars.len() {
                        return Err("trailing '\\' in char class".into());
                    }
                    let esc = chars[*pos];
                    *pos += 1;
                    unescape_regex_char(esc)
                } else {
                    c
                };

                if *pos + 1 < chars.len() && chars[*pos] == '-' && chars[*pos + 1] != ']' {
                    *pos += 1;
                    let end_raw = chars[*pos];
                    *pos += 1;
                    let end_ch = if end_raw == '\\' {
                        if *pos >= chars.len() {
                            return Err("trailing '\\' in char range".into());
                        }
                        let esc = chars[*pos];
                        *pos += 1;
                        unescape_regex_char(esc)
                    } else {
                        end_raw
                    };
                    ranges.push((start_ch, end_ch));
                } else {
                    ranges.push((start_ch, start_ch));
                }
            }
            Err("unclosed '[' character class".into())
        }
        '\\' => {
            if *pos >= chars.len() {
                return Err("trailing '\\' escape".into());
            }
            let esc = chars[*pos];
            *pos += 1;
            match esc {
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => Ok(RegexAst::Shorthand(esc)),
                other => Ok(RegexAst::Literal(unescape_regex_char(other))),
            }
        }
        lit => Ok(RegexAst::Literal(lit)),
    }
}

fn unescape_regex_char(c: char) -> char {
    match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}

fn chars_match(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.to_lowercase().eq(b.to_lowercase())
    } else {
        a == b
    }
}

fn eval_regex_node(
    node: &RegexAst,
    chars: &[char],
    idx: usize,
    ci: bool,
    multiline: bool,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > MAX_REGEX_STEPS {
        return Vec::new();
    }

    match node {
        RegexAst::Empty => vec![idx],
        RegexAst::AnchorStart => {
            if idx == 0 || (multiline && idx > 0 && chars[idx - 1] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnchorEnd => {
            if idx == chars.len() || (multiline && idx < chars.len() && chars[idx] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnyChar => {
            if idx < chars.len() && chars[idx] != '\n' {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Literal(expected) => {
            if idx < chars.len() && chars_match(chars[idx], *expected, ci) {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Shorthand(kind) => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let ok = match *kind {
                'd' => c.is_ascii_digit(),
                'D' => !c.is_ascii_digit(),
                'w' => c.is_alphanumeric() || c == '_',
                'W' => !(c.is_alphanumeric() || c == '_'),
                's' => c.is_whitespace(),
                'S' => !c.is_whitespace(),
                _ => false,
            };
            if ok { vec![idx + 1] } else { Vec::new() }
        }
        RegexAst::CharClass { negated, ranges } => {
            if idx >= chars.len() {
                return Vec::new();
            }
            let c = chars[idx];
            let mut in_range = false;
            for &(lo, hi) in ranges {
                if ci {
                    let c_lo = c.to_ascii_lowercase();
                    if c_lo >= lo.to_ascii_lowercase() && c_lo <= hi.to_ascii_lowercase() {
                        in_range = true;
                        break;
                    }
                } else if c >= lo && c <= hi {
                    in_range = true;
                    break;
                }
            }
            if in_range ^ *negated {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::CaseInsensitive(inner) => {
            eval_regex_node(inner, chars, idx, true, multiline, steps)
        }
        RegexAst::Seq(items) => {
            let mut positions = vec![idx];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for np in eval_regex_node(item, chars, p, ci, multiline, steps) {
                        if !next.contains(&np) {
                            next.push(np);
                        }
                    }
                }
                if next.is_empty() {
                    return Vec::new();
                }
                positions = next;
            }
            positions
        }
        RegexAst::Alt(branches) => {
            let mut out = Vec::new();
            for br in branches {
                for np in eval_regex_node(br, chars, idx, ci, multiline, steps) {
                    if !out.contains(&np) {
                        out.push(np);
                    }
                }
            }
            out
        }
        RegexAst::Repeat { inner, min, max } => {
            let max_iters = max.unwrap_or(chars.len().saturating_sub(idx) + 1);
            let mut valid_results = Vec::new();
            let mut frontier = vec![idx];
            let mut count = 0_usize;

            if *min == 0 {
                valid_results.push(idx);
            }

            while count < max_iters && !frontier.is_empty() {
                count += 1;
                let mut next_frontier = Vec::new();
                for p in frontier {
                    for np in eval_regex_node(inner, chars, p, ci, multiline, steps) {
                        // Prevent zero-width infinite repetition loops
                        if np > p && !next_frontier.contains(&np) {
                            next_frontier.push(np);
                        }
                    }
                }
                if count >= *min {
                    for &np in &next_frontier {
                        if !valid_results.contains(&np) {
                            valid_results.push(np);
                        }
                    }
                }
                frontier = next_frontier;
            }
            // Prefer greedy longest matches first
            valid_results.sort_unstable_by(|a, b| b.cmp(a));
            valid_results
        }
    }
}

struct CompiledNotificationRule {
    meta: NotificationRule,
    valid: bool,
    app_name: Option<CompiledPattern>,
    summary: Option<CompiledPattern>,
    body: Option<CompiledPattern>,
    category: Option<CompiledPattern>,
    desktop_entry: Option<CompiledPattern>,
    urgency: Option<CompiledPattern>,
}

/// SwayNC-compatible compiled notification rule engine persisted in `StateStore` / JSON.
pub struct NotificationRuleEngine {
    rules: Vec<CompiledNotificationRule>,
}

impl Default for NotificationRuleEngine {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl NotificationRuleEngine {
    pub fn new(raw_rules: Vec<NotificationRule>) -> Self {
        let mut rules = Vec::with_capacity(raw_rules.len());
        for meta in raw_rules {
            let mut valid = true;
            let compile_opt = |opt: &Option<String>, ml: bool, valid_flag: &mut bool| {
                opt.as_ref()
                    .filter(|s| !s.is_empty())
                    .and_then(|pat| match CompiledPattern::compile(pat, ml) {
                        Ok(c) => Some(c),
                        Err(_) => {
                            *valid_flag = false;
                            None
                        }
                    })
            };

            let app_name = compile_opt(&meta.app_name_regex, true, &mut valid);
            let summary = compile_opt(&meta.summary_regex, true, &mut valid);
            // SwayNC compiles `body` without `MULTILINE` and all other text fields with `MULTILINE`.
            let body = compile_opt(&meta.body_regex, false, &mut valid);
            let category = compile_opt(&meta.category_regex, true, &mut valid);
            let desktop_entry = compile_opt(&meta.desktop_entry_regex, true, &mut valid);
            let urgency = compile_opt(&meta.urgency_regex, true, &mut valid);

            rules.push(CompiledNotificationRule {
                meta,
                valid,
                app_name,
                summary,
                body,
                category,
                desktop_entry,
                urgency,
            });
        }
        Self { rules }
    }

    /// Import legacy SwayNC `config.json` `notification-visibility` rules dictionary.
    pub fn from_swaync_json(swaync_config: &Value) -> Self {
        let mut parsed = Vec::new();
        if let Some(vis) = swaync_config
            .get("notification-visibility")
            .and_then(Value::as_object)
        {
            for (rule_key, entry) in vis {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                let state = obj.get("state").and_then(Value::as_str).unwrap_or("enabled");
                let override_urg = obj
                    .get("override-urgency")
                    .and_then(Value::as_str)
                    .and_then(|u| match u.to_ascii_lowercase().as_str() {
                        "low" => Some(0_u8),
                        "normal" => Some(1_u8),
                        "critical" => Some(2_u8),
                        _ => None,
                    });

                let action = match (state, override_urg) {
                    ("ignored", _) => NotificationRuleAction::IgnoreCompletely,
                    ("muted", _) => NotificationRuleAction::MuteToDrawer,
                    (_, Some(u)) => NotificationRuleAction::OverrideUrgency(u),
                    _ => NotificationRuleAction::ShowNormal,
                };

                let str_field = |k: &str| {
                    obj.get(k)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                };

                parsed.push(NotificationRule {
                    id: rule_key.clone(),
                    name: rule_key.clone(),
                    enabled: state != "disabled",
                    app_name_regex: str_field("app-name"),
                    summary_regex: str_field("summary"),
                    body_regex: str_field("body"),
                    category_regex: str_field("category"),
                    desktop_entry_regex: str_field("desktop-entry"),
                    urgency_regex: str_field("urgency"),
                    action,
                });
            }
        }
        Self::new(parsed)
    }

    pub fn rules(&self) -> Vec<NotificationRule> {
        self.rules.iter().map(|r| r.meta.clone()).collect()
    }

    pub fn default_json_path() -> PathBuf {
        state_root_dir().join("notification_rules.json")
    }

    /// Load rules from `StateStore` (`notification_rules` SQLite table), falling back to `notification_rules.json`.
    pub fn load(store: Option<&StateStore>, json_fallback: Option<&Path>) -> Self {
        if let Some(st) = store
            && let Ok(rows) = st.load_notification_rule_rows()
            && !rows.is_empty()
        {
            let parsed: Vec<NotificationRule> = rows
                .into_iter()
                .filter_map(|j| serde_json::from_str(&j).ok())
                .collect();
            return Self::new(parsed);
        }
        let path = json_fallback
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::default_json_path);
        if let Ok(bytes) = fs::read(&path)
            && let Ok(parsed) = serde_json::from_slice::<Vec<NotificationRule>>(&bytes)
        {
            return Self::new(parsed);
        }
        Self::default()
    }

    /// Persist rules to both `StateStore` (`notification_rules`) and `notification_rules.json`.
    pub fn save(
        &self,
        store: Option<&mut StateStore>,
        json_path: Option<&Path>,
    ) -> Result<(), SystemOpsError> {
        let list = self.rules();
        if let Some(st) = store {
            let mut rows = Vec::with_capacity(list.len());
            for r in &list {
                rows.push((r.id.clone(), serde_json::to_string(r)?));
            }
            st.save_notification_rule_rows(&rows)?;
        }
        if let Some(p) = json_path {
            let mut bytes = serde_json::to_vec_pretty(&list)?;
            bytes.push(b'\n');
            atomic_write_file(p, &bytes, 0o600)?;
        }
        Ok(())
    }

    /// Evaluate incoming notification fields against ordered rules (first matching enabled rule wins).
    pub fn evaluate(&self, input: &NotificationEvalInput<'_>) -> NotificationRuleDecision {
        let urgency_name = match input.urgency {
            0 => "Low",
            2 => "Critical",
            _ => "Normal",
        };

        for rule in &self.rules {
            if !rule.meta.enabled || !rule.valid {
                continue;
            }
            if let Some(ref pat) = rule.app_name
                && !pat.is_match_notempty(input.app_name)
            {
                continue;
            }
            if let Some(ref pat) = rule.summary
                && !pat.is_match_notempty(input.summary)
            {
                continue;
            }
            if let Some(ref pat) = rule.body
                && !pat.is_match_notempty(input.body)
            {
                continue;
            }
            if let Some(ref pat) = rule.category
                && !pat.is_match_notempty(input.category)
            {
                continue;
            }
            if let Some(ref pat) = rule.desktop_entry
                && !pat.is_match_notempty(input.desktop_entry)
            {
                continue;
            }
            if let Some(ref pat) = rule.urgency
                && !pat.is_match_notempty(urgency_name)
            {
                continue;
            }

            return match rule.meta.action {
                NotificationRuleAction::ShowNormal => NotificationRuleDecision {
                    show_popup: true,
                    archive_to_drawer: true,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::MuteToDrawer => NotificationRuleDecision {
                    show_popup: false,
                    archive_to_drawer: true,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::IgnoreCompletely => NotificationRuleDecision {
                    show_popup: false,
                    archive_to_drawer: false,
                    effective_urgency: input.urgency.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
                NotificationRuleAction::OverrideUrgency(u) => NotificationRuleDecision {
                    show_popup: true,
                    archive_to_drawer: true,
                    effective_urgency: u.min(2),
                    matched_rule_id: Some(rule.meta.id.clone()),
                },
            };
        }

        NotificationRuleDecision {
            show_popup: true,
            archive_to_drawer: true,
            effective_urgency: input.urgency.min(2),
            matched_rule_id: None,
        }
    }
}

// ============================================================================
// 3. Zero-Spawn `/proc` Process & GPU Task Inspector + Per-App GPU Routing
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub pid: i32,
    pub uid: u32,
    pub owned_by_current_user: bool,
    pub name: String,
    pub cmdline: String,
    pub cpu_percent: f32,
    pub rss_kib: u64,
    pub uses_drm_gpu: bool,
}

/// Zero-spawn `/proc/<pid>/{stat,status,cmdline,fd}` top CPU & RSS process sampler.
pub struct ProcessSampler {
    prev_proc_ticks: HashMap<i32, u64>,
    prev_sampled_at: Option<Instant>,
    clk_tck: f64,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        // SAFETY: `sysconf(_SC_CLK_TCK)` is thread-safe and takes no pointers.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let clk_tck = if hz > 0 { hz as f64 } else { 100.0 };
        let mut s = Self {
            prev_proc_ticks: HashMap::new(),
            prev_sampled_at: None,
            clk_tck,
        };
        let _ = s.sample_top_processes(1);
        s
    }

    /// Sample live processes directly from `/proc`, returning `(top_by_cpu, top_by_rss)`.
    pub fn sample_top_processes(&mut self, limit: usize) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
        // SAFETY: `getuid()` is thread-safe and infallible.
        let current_uid = unsafe { libc::getuid() };
        let now = Instant::now();
        let dt_secs = self
            .prev_sampled_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        let mut next_ticks = HashMap::new();
        let mut entries = Vec::new();

        if let Ok(dir) = fs::read_dir("/proc") {
            for item in dir.flatten() {
                let fname = item.file_name();
                let Some(pid_str) = fname.to_str() else {
                    continue;
                };
                let Ok(pid) = pid_str.parse::<i32>() else {
                    continue;
                };
                if pid <= 0 {
                    continue;
                }
                let proc_dir = item.path();
                let Some((comm, proc_ticks)) = read_proc_stat_comm_and_ticks(&proc_dir) else {
                    continue;
                };
                let Some((uid, rss_kib)) = read_proc_status_uid_and_rss(&proc_dir) else {
                    continue;
                };

                next_ticks.insert(pid, proc_ticks);
                let cpu_percent = if dt_secs >= 0.02
                    && let Some(&prev_t) = self.prev_proc_ticks.get(&pid)
                    && proc_ticks >= prev_t
                {
                    let delta_cpu_secs = ((proc_ticks - prev_t) as f64) / self.clk_tck;
                    ((delta_cpu_secs / dt_secs) * 100.0) as f32
                } else {
                    0.0
                };

                let cmdline = read_proc_cmdline(&proc_dir).unwrap_or_else(|| comm.clone());
                let uses_drm_gpu =
                    uid == current_uid && check_proc_uses_drm(&proc_dir.join("fd"));

                entries.push(ProcessEntry {
                    pid,
                    uid,
                    owned_by_current_user: uid == current_uid,
                    name: comm,
                    cmdline,
                    cpu_percent,
                    rss_kib,
                    uses_drm_gpu,
                });
            }
        }

        self.prev_proc_ticks = next_ticks;
        self.prev_sampled_at = Some(now);

        let mut by_cpu = entries.clone();
        by_cpu.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.rss_kib.cmp(&a.rss_kib))
        });
        by_cpu.truncate(limit);

        let mut by_rss = entries;
        by_rss.sort_by(|a, b| b.rss_kib.cmp(&a.rss_kib).then_with(|| a.pid.cmp(&b.pid)));
        by_rss.truncate(limit);

        (by_cpu, by_rss)
    }
}

fn read_proc_stat_comm_and_ticks(proc_dir: &Path) -> Option<(String, u64)> {
    let raw = fs::read_to_string(proc_dir.join("stat")).ok()?;
    let open = raw.find('(')?;
    let (comm_and_before, after_paren) = raw.rsplit_once(") ")?;
    let comm = comm_and_before[open + 1..].to_string();
    let mut fields = after_paren.split_whitespace();
    // Fields after `) `: 0=state, ..., 11=utime (field 14), 12=stime (field 15)
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some((comm, utime.saturating_add(stime)))
}

fn read_proc_status_uid_and_rss(proc_dir: &Path) -> Option<(u32, u64)> {
    let raw = fs::read_to_string(proc_dir.join("status")).ok()?;
    let mut uid = None;
    let mut rss_kib = 0_u64;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next()?.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    Some((uid?, rss_kib))
}

fn read_proc_cmdline(proc_dir: &Path) -> Option<String> {
    let bytes = fs::read(proc_dir.join("cmdline")).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .take(8)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn check_proc_uses_drm(fd_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(fd_dir) else {
        return false;
    };
    for entry in entries.flatten().take(128) {
        if let Ok(target) = fs::read_link(entry.path())
            && target.starts_with("/dev/dri")
        {
            return true;
        }
    }
    false
}

/// Safely send `SIGTERM` or `SIGKILL` to `pid` ONLY if `pid > 1`, `pid != self`, and owned by the current UID.
pub fn terminate_user_process(pid: i32, force_sigkill: bool) -> Result<(), SystemOpsError> {
    if pid <= 1 || (pid as u32) == std::process::id() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to signal protected PID {pid}"
        )));
    }
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let Some((target_uid, _)) = read_proc_status_uid_and_rss(&proc_dir) else {
        return Err(SystemOpsError::Validation(format!(
            "process {pid} no longer exists"
        )));
    };
    // SAFETY: `getuid()` is thread-safe and infallible.
    let current_uid = unsafe { libc::getuid() };
    if target_uid != current_uid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "process {pid} belongs to UID {target_uid}, not current UID {current_uid}"
        )));
    }

    let sig = if force_sigkill {
        libc::SIGKILL
    } else {
        libc::SIGTERM
    };
    // SAFETY: Verified `pid > 1`, `pid != self`, and owned by `current_uid`.
    let rc = unsafe { libc::kill(pid, sig) };
    if rc < 0 {
        return Err(SystemOpsError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GpuPrefJsonRecord {
    mode: String,
    #[serde(default)]
    updated_at_ms: u64,
}

/// Load per-app GPU routing preferences (`Intel Arc B580 dGPU` vs `iGPU` vs `Auto`) from `gpu_app_prefs.json`.
pub fn load_gpu_app_routing_prefs(state_dir: &Path) -> HashMap<String, GpuLaunchMode> {
    let path = state_dir.join("gpu_app_prefs.json");
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, Value>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (desktop_id, val) in raw {
        let mode_str = val
            .get("mode")
            .and_then(Value::as_str)
            .or_else(|| val.as_str())
            .unwrap_or("auto");
        map.insert(desktop_id, GpuLaunchMode::from_legacy_str(mode_str));
    }
    map
}

/// Update or remove a per-application GPU routing rule in `gpu_app_prefs.json`.
pub fn set_gpu_app_routing_pref(
    state_dir: &Path,
    desktop_id: &str,
    mode: GpuLaunchMode,
) -> Result<(), SystemOpsError> {
    let mut current = load_gpu_app_routing_prefs(state_dir);
    if mode == GpuLaunchMode::Auto {
        current.remove(desktop_id);
    } else {
        current.insert(desktop_id.to_string(), mode);
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, GpuPrefJsonRecord> = HashMap::new();
    for (k, m) in current {
        let slug = match m {
            GpuLaunchMode::Dgpu => "dgpu",
            GpuLaunchMode::Igpu => "igpu",
            GpuLaunchMode::Auto => "auto",
        };
        serialized.insert(
            k,
            GpuPrefJsonRecord {
                mode: slug.to_string(),
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_file(&state_dir.join("gpu_app_prefs.json"), &bytes, 0o600)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamingSchedulerStatus {
    pub scx_kernel_supported: bool,
    pub scx_state: String,
    pub scx_active_ops: Option<String>,
    pub scx_scheds_installed: bool,
    pub gamemoded_installed: bool,
    pub gamemoded_active: bool,
}

/// Probe Linux `sched_ext` (`scx-scheds`) and Feral `gamemoded` status without privilege escalation.
pub async fn probe_scx_and_gamemode() -> GamingSchedulerStatus {
    let scx_state_path = Path::new("/sys/kernel/sched_ext/state");
    let scx_kernel_supported = scx_state_path.exists();
    let scx_state = fs::read_to_string(scx_state_path)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unavailable".to_string());
    let scx_active_ops = fs::read_to_string("/sys/kernel/sched_ext/root/ops")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let scx_scheds_installed =
        command_in_path("scx_lavd") || command_in_path("scx_bpfland") || command_in_path("scx_rusty");
    let gamemoded_installed = command_in_path("gamemoded");
    let gamemoded_active = if gamemoded_installed && command_in_path("systemctl") {
        systemctl_is_active("gamemoded.service", true).await
    } else {
        false
    };

    GamingSchedulerStatus {
        scx_kernel_supported,
        scx_state,
        scx_active_ops,
        scx_scheds_installed,
        gamemoded_installed,
        gamemoded_active,
    }
}

// ============================================================================
// 4. Systemd, Journalctl, Storage/UDisks2, Packages/Containers, Remote & Security
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemdUnitAction {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl SystemdUnitAction {
    pub const fn as_cli_verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdServiceInfo {
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub description: String,
    pub user_scope: bool,
}

pub async fn systemctl_is_active(unit: &str, user_scope: bool) -> bool {
    if !command_in_path("systemctl") || !is_safe_systemd_unit_name(unit) {
        return false;
    }
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let Ok(out) = cmd
        .args(["is-active", unit])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .await
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).trim() == "active"
}

fn is_safe_systemd_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// List `systemd --user` or system `.service`/`.timer` units using JSON output (`systemctl list-units -o json`).
pub async fn list_systemd_services(
    user_scope: bool,
    keyword_filter: Option<&str>,
) -> Result<Vec<SystemdServiceInfo>, SystemOpsError> {
    if !command_in_path("systemctl") {
        return Ok(Vec::new());
    }
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    let out = cmd
        .args([
            "list-units",
            "--type=service,timer",
            "--all",
            "--no-pager",
            "--output=json",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .await?;

    let Ok(arr) = serde_json::from_slice::<Vec<Value>>(&out.stdout) else {
        return Ok(Vec::new());
    };

    let kw = keyword_filter.unwrap_or("").trim().to_lowercase();
    let mut units = Vec::new();
    for item in arr {
        let unit = item
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if unit.is_empty() {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !kw.is_empty()
            && !unit.to_lowercase().contains(&kw)
            && !description.to_lowercase().contains(&kw)
        {
            continue;
        }
        units.push(SystemdServiceInfo {
            unit,
            load_state: item
                .get("load")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            active_state: item
                .get("active")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            sub_state: item
                .get("sub")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            description,
            user_scope,
        });
    }
    Ok(units)
}

/// Control a user-session `systemd --user` unit (`start`, `stop`, `restart`, `enable`, `disable`).
pub async fn control_systemd_user_unit(
    unit: &str,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    if !is_safe_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }
    let out = Command::new("systemctl")
        .args(["--user", action.as_cli_verb(), unit])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .await?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogFilter {
    pub user_scope: bool,
    pub unit: Option<String>,
    /// Syslog priority ceiling (`0` emerg .. `3` err, `4` warning, `6` info, `7` debug).
    pub max_priority: Option<u8>,
    pub keyword: String,
    pub limit: usize,
}

impl Default for JournalLogFilter {
    fn default() -> Self {
        Self {
            user_scope: true,
            unit: None,
            max_priority: None,
            keyword: String::new(),
            limit: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogEntry {
    pub timestamp_usec: u64,
    pub priority: u8,
    pub unit: String,
    pub pid: Option<u32>,
    pub message: String,
}

/// Parse NDJSON lines from `journalctl -o json` and apply optional keyword filtering.
pub fn parse_journalctl_json_lines(ndjson: &str, keyword_filter: &str) -> Vec<JournalLogEntry> {
    let kw = keyword_filter.trim().to_lowercase();
    let mut entries = Vec::new();
    for line in ndjson.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let message = match obj.get("MESSAGE") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(bytes)) => {
                let raw: Vec<u8> = bytes
                    .iter()
                    .filter_map(|v| v.as_u64().map(|n| n as u8))
                    .collect();
                String::from_utf8_lossy(&raw).into_owned()
            }
            _ => continue,
        };

        let unit = obj
            .get("_SYSTEMD_USER_UNIT")
            .or_else(|| obj.get("_SYSTEMD_UNIT"))
            .or_else(|| obj.get("SYSLOG_IDENTIFIER"))
            .and_then(Value::as_str)
            .unwrap_or("system")
            .to_string();

        if !kw.is_empty()
            && !message.to_lowercase().contains(&kw)
            && !unit.to_lowercase().contains(&kw)
        {
            continue;
        }

        let timestamp_usec = obj
            .get("__REALTIME_TIMESTAMP")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let priority = obj
            .get("PRIORITY")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u8>().ok())
                    .or_else(|| v.as_u64().map(|n| n as u8))
            })
            .unwrap_or(6);
        let pid = obj
            .get("_PID")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok());

        entries.push(JournalLogEntry {
            timestamp_usec,
            priority,
            unit,
            pid,
            message,
        });
    }
    entries
}

/// Read structured logs via `journalctl -o json -n <limit>`.
pub async fn query_journalctl_logs(
    filter: &JournalLogFilter,
) -> Result<Vec<JournalLogEntry>, SystemOpsError> {
    if !command_in_path("journalctl") {
        return Ok(Vec::new());
    }
    let limit = filter.limit.clamp(1, 500);
    let mut cmd = Command::new("journalctl");
    if filter.user_scope {
        cmd.arg("--user");
    }
    cmd.args(["-o", "json", "--no-pager", "-n", &limit.to_string()]);
    if let Some(ref u) = filter.unit
        && is_safe_systemd_unit_name(u)
    {
        cmd.args(["-u", u]);
    }
    if let Some(prio) = filter.max_priority {
        cmd.args(["-p", &prio.min(7).to_string()]);
    }

    let out = cmd.stdin(Stdio::null()).output().await?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_journalctl_json_lines(&text, &filter.keyword))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableDriveInfo {
    pub block_device: String,
    pub label: String,
    pub fstype: String,
    pub size_bytes: u64,
    pub mountpoint: Option<String>,
    pub removable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub mounts: Vec<DiskTelemetry>,
    pub nvme_thermals: Vec<ThermalSensor>,
    pub removable_drives: Vec<RemovableDriveInfo>,
}

const PROTECTED_SYSTEM_MOUNTPOINTS: &[&str] = &[
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/usr",
    "/var",
    "/.snapshots",
];

/// Probe filesystem mounts (`statvfs`), NVMe thermals, and removable USB/NVMe drives (`lsblk -J -b`).
pub async fn probe_storage_overview() -> StorageOverview {
    let mut mounts = Vec::new();
    let mut seen_mps = HashSet::new();
    if let Ok(proc_mounts) = fs::read_to_string("/proc/mounts") {
        for line in proc_mounts.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 3 {
                continue;
            }
            let dev = parts[0];
            let mp = parts[1];
            let fstype = parts[2];
            if !dev.starts_with("/dev/")
                || matches!(fstype, "squashfs" | "tmpfs" | "devtmpfs" | "overlay")
            {
                continue;
            }
            let mp_path = PathBuf::from(mp);
            if seen_mps.insert(mp_path.clone())
                && let Ok(stat) = sample_disk_statvfs(&mp_path)
            {
                mounts.push(stat);
            }
        }
    }

    let nvme_thermals = crate::hardware::HardwareMonitor::new()
        .sample()
        .map(|s| s.nvme_temps)
        .unwrap_or_default();

    let mut removable_drives = Vec::new();
    if command_in_path("lsblk")
        && let Ok(out) = Command::new("lsblk")
            .args([
                "-J",
                "-b",
                "-o",
                "PATH,LABEL,FSTYPE,SIZE,MOUNTPOINT,RM,HOTPLUG,TYPE",
            ])
            .stdin(Stdio::null())
            .output()
            .await
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(devs) = val.get("blockdevices").and_then(Value::as_array)
    {
        collect_lsblk_removable(devs, &mut removable_drives);
    }

    StorageOverview {
        mounts,
        nvme_thermals,
        removable_drives,
    }
}

fn collect_lsblk_removable(nodes: &[Value], out: &mut Vec<RemovableDriveInfo>) {
    for node in nodes {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            collect_lsblk_removable(children, out);
        }
        let dev_type = node.get("type").and_then(Value::as_str).unwrap_or("");
        let fstype = node
            .get("fstype")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if fstype.is_empty() || fstype == "swap" || dev_type == "disk" && node.get("children").is_some() {
            continue;
        }
        let rm = node.get("rm").and_then(Value::as_bool).unwrap_or(false)
            || node.get("hotplug").and_then(Value::as_bool).unwrap_or(false);
        let mp = node
            .get("mountpoint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref m) = mp
            && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&m.as_str())
        {
            continue;
        }
        if !rm && mp.as_deref().is_none_or(|m| !m.starts_with("/run/media/")) {
            continue;
        }
        let Some(path) = node.get("path").and_then(Value::as_str) else {
            continue;
        };
        let label = node
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
            .to_string();
        let size_bytes = node
            .get("size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);

        out.push(RemovableDriveInfo {
            block_device: path.to_string(),
            label,
            fstype,
            size_bytes,
            mountpoint: mp,
            removable: true,
        });
    }
}

fn validate_removable_block_dev(block_dev: &str) -> Result<&str, SystemOpsError> {
    let Some(name) = block_dev.strip_prefix("/dev/") else {
        return Err(SystemOpsError::Validation(
            "block device must start with /dev/".into(),
        ));
    };
    if name.is_empty()
        || name.contains('/')
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid block device name: {block_dev}"
        )));
    }
    Ok(name)
}

/// Mount a removable drive via `org.freedesktop.UDisks2.Filesystem.Mount` (`zbus 6.6` system bus).
pub async fn udisks2_mount_removable(block_dev: &str) -> Result<String, SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    let conn = Connection::system().await?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.UDisks2",
        obj_path.as_str(),
        "org.freedesktop.UDisks2.Filesystem",
    )
    .await?;
    let opts: HashMap<&str, Variant<'_>> = HashMap::new();
    let mount_path: String = proxy.call("Mount", &(opts,)).await?;
    Ok(mount_path)
}

/// Unmount a removable drive via `org.freedesktop.UDisks2.Filesystem.Unmount` (`zbus 6.6` system bus),
/// refusing protected OS partitions (`/`, `/boot`, `/home`, `/usr`, `/var`).
pub async fn udisks2_unmount_removable(block_dev: &str) -> Result<(), SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            let dev = parts.next().unwrap_or("");
            let mp = parts.next().unwrap_or("");
            if dev == block_dev && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing to unmount protected system partition {mp}"
                )));
            }
        }
    }

    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    let conn = Connection::system().await?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.UDisks2",
        obj_path.as_str(),
        "org.freedesktop.UDisks2.Filesystem",
    )
    .await?;
    let opts: HashMap<&str, Variant<'_>> = HashMap::new();
    proxy.call::<_, _, ()>("Unmount", &(opts,)).await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeCacheTarget {
    Thumbnails,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserCacheInspection {
    pub thumbnails_path: PathBuf,
    pub thumbnails_bytes: u64,
    pub thumbnails_files: usize,
    pub trash_path: PathBuf,
    pub trash_bytes: u64,
    pub trash_files: usize,
}

fn user_thumbnails_dir() -> PathBuf {
    if let Some(cache) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(cache).join("thumbnails");
    }
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".cache/thumbnails"))
        .unwrap_or_else(|| PathBuf::from("/tmp/selandia-thumbnails"))
}

fn user_trash_dir() -> PathBuf {
    if let Some(data) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(data).join("Trash");
    }
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/share/Trash"))
        .unwrap_or_else(|| PathBuf::from("/tmp/selandia-trash"))
}

/// Measure byte size and file count of `~/.cache/thumbnails` and `~/.local/share/Trash` (never following symlinks).
pub fn inspect_user_caches() -> UserCacheInspection {
    let thumb_dir = user_thumbnails_dir();
    let trash_dir = user_trash_dir();
    let (thumbnails_bytes, thumbnails_files) = measure_dir_non_symlink(&thumb_dir);
    let (trash_bytes, trash_files) = measure_dir_non_symlink(&trash_dir);
    UserCacheInspection {
        thumbnails_path: thumb_dir,
        thumbnails_bytes,
        thumbnails_files,
        trash_path: trash_dir,
        trash_bytes,
        trash_files,
    }
}

fn measure_dir_non_symlink(dir: &Path) -> (u64, usize) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }
    let mut bytes = 0_u64;
    let mut files = 0_usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    bytes = bytes.saturating_add(m.len());
                    files += 1;
                }
            } else if ft.is_dir() {
                let (b, f) = measure_dir_non_symlink(&entry.path());
                bytes = bytes.saturating_add(b);
                files += f;
            }
        }
    }
    (bytes, files)
}

/// Safely empty `~/.cache/thumbnails` or `~/.local/share/Trash` (`files` + `info`), strictly refusing symlinks.
pub fn clean_user_cache(target: SafeCacheTarget) -> Result<u64, SystemOpsError> {
    let root = match target {
        SafeCacheTarget::Thumbnails => user_thumbnails_dir(),
        SafeCacheTarget::Trash => user_trash_dir(),
    };
    clean_specific_cache_dir(&root)
}

pub fn clean_specific_cache_dir(root: &Path) -> Result<u64, SystemOpsError> {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return Ok(0);
    };
    if meta.file_type().is_symlink() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing symlinked cache directory: {}",
            root.display()
        )));
    }
    let (freed_bytes, _) = measure_dir_non_symlink(root);
    clear_children_preserve_root(root)?;
    Ok(freed_bytes)
}

fn clear_children_preserve_root(dir: &Path) -> std::io::Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let ft = entry.file_type()?;
        if ft.is_symlink() || ft.is_file() {
            fs::remove_file(&path)?;
        } else if ft.is_dir() {
            clear_children_preserve_root(&path)?;
            fs::remove_dir(&path)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionalToolInfo {
    pub package_name: String,
    pub binary_or_asset: String,
    pub installed: bool,
    pub is_aur: bool,
    pub label_zh: String,
    pub label_en: String,
}

impl OptionalToolInfo {
    pub fn label(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.label_zh
        } else {
            &self.label_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPackageReport {
    pub installed_count: usize,
    pub orphan_packages: Vec<String>,
    pub pacman_cache_bytes: u64,
    pub pending_repo_updates: Vec<String>,
    pub aur_helper: Option<String>,
    pub optional_tools: Vec<OptionalToolInfo>,
}

/// Detect optional desktop tools (`satty`, `btop`, `scx-scheds`, `gpu-screen-recorder`, `tesseract`,
/// `tesseract-data-chi_sim`, `mpvpaper`, `easyeffects`) read-only without modifying system state.
pub fn detect_optional_tools() -> Vec<OptionalToolInfo> {
    let has_chi_sim = Path::new("/usr/share/tessdata/chi_sim.traineddata").is_file();
    let has_scx = command_in_path("scx_lavd")
        || command_in_path("scx_bpfland")
        || Path::new("/var/lib/pacman/local").is_dir()
            && fs::read_dir("/var/lib/pacman/local")
                .ok()
                .is_some_and(|mut it| {
                    it.any(|e| {
                        e.ok()
                            .is_some_and(|d| d.file_name().to_string_lossy().starts_with("scx-scheds-"))
                    })
                });

    vec![
        OptionalToolInfo {
            package_name: "satty".to_string(),
            binary_or_asset: "satty".to_string(),
            installed: command_in_path("satty"),
            is_aur: false,
            label_zh: "截图矢量标注编辑器".to_string(),
            label_en: "Screenshot Annotation Editor".to_string(),
        },
        OptionalToolInfo {
            package_name: "btop".to_string(),
            binary_or_asset: "btop".to_string(),
            installed: command_in_path("btop"),
            is_aur: false,
            label_zh: "终端硬件资源监视器".to_string(),
            label_en: "Terminal Hardware Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "scx-scheds".to_string(),
            binary_or_asset: "scx_lavd".to_string(),
            installed: has_scx,
            is_aur: false,
            label_zh: "内核 sched_ext 低延迟调度套件".to_string(),
            label_en: "Kernel sched_ext Low-Latency Schedulers".to_string(),
        },
        OptionalToolInfo {
            package_name: "gpu-screen-recorder".to_string(),
            binary_or_asset: "gpu-screen-recorder".to_string(),
            installed: command_in_path("gpu-screen-recorder"),
            is_aur: false,
            label_zh: "VA-API 硬件加速录屏引擎".to_string(),
            label_en: "VA-API Hardware Screen Recorder".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract".to_string(),
            binary_or_asset: "tesseract".to_string(),
            installed: command_in_path("tesseract"),
            is_aur: false,
            label_zh: "本地离线屏幕文字识别引擎".to_string(),
            label_en: "Offline Screen OCR Engine".to_string(),
        },
        OptionalToolInfo {
            package_name: "tesseract-data-chi_sim".to_string(),
            binary_or_asset: "/usr/share/tessdata/chi_sim.traineddata".to_string(),
            installed: has_chi_sim,
            is_aur: false,
            label_zh: "简体中文离线识字语言包".to_string(),
            label_en: "Simplified Chinese OCR Language Data".to_string(),
        },
        OptionalToolInfo {
            package_name: "mpvpaper".to_string(),
            binary_or_asset: "mpvpaper".to_string(),
            installed: command_in_path("mpvpaper"),
            is_aur: true,
            label_zh: "动态视频壁纸硬件解码器".to_string(),
            label_en: "Hardware Video Wallpaper Renderer".to_string(),
        },
        OptionalToolInfo {
            package_name: "easyeffects".to_string(),
            binary_or_asset: "easyeffects".to_string(),
            installed: command_in_path("easyeffects"),
            is_aur: false,
            label_zh: "PipeWire 音频均衡与降噪工作台".to_string(),
            label_en: "PipeWire Audio DSP Effects Suite".to_string(),
        },
    ]
}

/// Build an interactive user-terminal installation argv (`alacritty -e sudo pacman -S --needed ...`
/// or `alacritty -e paru -S --needed ...`).
/// Strictly refuses `pacman -Sy` partial upgrades and never executes `sudo` silently in the background!
pub fn build_terminal_install_command(
    packages: &[&str],
    use_aur_helper: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {p}"
            )));
        }
        if !clean_pkgs.contains(&p.to_string()) {
            clean_pkgs.push(p.to_string());
        }
    }
    if clean_pkgs.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package must be specified".into(),
        ));
    }

    let (term, flag) = if command_in_path("alacritty") {
        ("alacritty", "-e")
    } else if command_in_path("kitty") {
        ("kitty", "--")
    } else if command_in_path("foot") {
        ("foot", "--")
    } else {
        ("alacritty", "-e")
    };

    let mut argv = vec![term.to_string(), flag.to_string()];
    if use_aur_helper {
        let helper = if command_in_path("paru") {
            "paru"
        } else {
            "yay"
        };
        argv.extend([
            helper.to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    } else {
        argv.extend([
            "sudo".to_string(),
            "pacman".to_string(),
            "-S".to_string(),
            "--needed".to_string(),
            "--".to_string(),
        ]);
    }
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Read-only Arch Linux package inventory (`pacman -Q` / `/var/lib/pacman/local`, `pacman -Qtdq`, `checkupdates`).
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let installed_count = fs::read_dir("/var/lib/pacman/local")
        .map(|it| {
            it.flatten()
                .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
                .count()
        })
        .unwrap_or(0);

    let orphan_packages = if command_in_path("pacman")
        && let Ok(out) = Command::new("pacman")
            .arg("-Qtdq")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .await
        && out.status.success()
    {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    } else {
        Vec::new()
    };

    let (pacman_cache_bytes, _) = measure_dir_non_symlink(Path::new("/var/cache/pacman/pkg"));

    let pending_repo_updates = if run_checkupdates && command_in_path("checkupdates")
        && let Ok(out) = Command::new("checkupdates")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .await
        && out.status.success()
    {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    } else {
        Vec::new()
    };

    let aur_helper = if command_in_path("paru") {
        Some("paru".to_string())
    } else if command_in_path("yay") {
        Some("yay".to_string())
    } else {
        None
    };

    ArchPackageReport {
        installed_count,
        orphan_packages,
        pacman_cache_bytes,
        pending_repo_updates,
        aur_helper,
        optional_tools: detect_optional_tools(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerVirtReport {
    pub docker_installed: bool,
    pub docker_active: bool,
    pub podman_installed: bool,
    pub waydroid_installed: bool,
    pub waydroid_active: bool,
    pub libvirt_installed: bool,
    pub libvirt_active: bool,
}

pub async fn probe_containers_and_virt() -> ContainerVirtReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");
    let waydroid_installed = command_in_path("waydroid");
    let libvirt_installed = command_in_path("virsh") || command_in_path("virt-manager");

    let (docker_active, waydroid_active, libvirt_active) = tokio::join!(
        systemctl_is_active("docker.service", false),
        systemctl_is_active("waydroid-container.service", false),
        systemctl_is_active("libvirtd.service", false),
    );

    ContainerVirtReport {
        docker_installed,
        docker_active,
        podman_installed,
        waydroid_installed,
        waydroid_active,
        libvirt_installed,
        libvirt_active,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSecurityReport {
    pub tailscale_installed: bool,
    pub tailscale_active: bool,
    pub sshd_active: bool,
    pub ssh_agent_socket_present: bool,
    pub ufw_service_active: bool,
    pub ufw_conf_enabled: Option<bool>,
    pub firewalld_active: bool,
    pub keyring_active: bool,
}

pub fn parse_ufw_conf_enabled(conf_path: &Path) -> Option<bool> {
    let text = fs::read_to_string(conf_path).ok()?;
    let mut found = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("ENABLED")
        {
            let clean = v.trim().trim_matches(['"', '\'']);
            if clean.eq_ignore_ascii_case("yes") {
                found = Some(true);
            } else if clean.eq_ignore_ascii_case("no") {
                found = Some(false);
            }
        }
    }
    found
}

pub async fn probe_remote_and_security() -> RemoteSecurityReport {
    let tailscale_installed = command_in_path("tailscale");
    let tailscale_iface_up = fs::read_to_string("/sys/class/net/tailscale0/operstate")
        .is_ok_and(|s| s.trim() != "down");
    let (ts_svc, sshd_active, ufw_service_active, firewalld_active) = tokio::join!(
        systemctl_is_active("tailscaled.service", false),
        systemctl_is_active("sshd.service", false),
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );

    let ssh_agent_socket_present = env::var_os("SSH_AUTH_SOCK")
        .is_some_and(|p| !p.is_empty() && Path::new(&p).exists());
    let ufw_conf_enabled = parse_ufw_conf_enabled(Path::new("/etc/ufw/ufw.conf"));

    let keyring_active = if let Ok(conn) = Connection::session().await
        && let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await
        && let Ok(name) = zbus::names::BusName::try_from("org.freedesktop.secrets")
    {
        dbus.name_has_owner(name).await.unwrap_or(false)
    } else {
        false
    };

    RemoteSecurityReport {
        tailscale_installed,
        tailscale_active: tailscale_iface_up || ts_svc,
        sshd_active,
        ssh_agent_socket_present,
        ufw_service_active,
        ufw_conf_enabled,
        firewalld_active,
        keyring_active,
    }
}

// ============================================================================
// 5. Categorized Config Files Manager (Syntax Check, Unified Diff, Backup & Undo)
// ============================================================================

const MAX_CONFIG_BACKUPS_PER_SPEC: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCategory {
    NiriModules,
    DesktopApps,
    ReadOnlySystemEtc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSyntaxKind {
    Kdl,
    Json,
    IniOrConf,
    Toml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCatalogEntry {
    pub id: String,
    pub category: ConfigCategory,
    pub syntax: ConfigSyntaxKind,
    pub path: PathBuf,
    pub read_only: bool,
    pub exists: bool,
    pub title_zh: String,
    pub title_en: String,
    pub description_zh: String,
    pub description_en: String,
}

impl ConfigCatalogEntry {
    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.title_zh
        } else {
            &self.title_en
        }
    }

    pub fn description(&self, is_zh: bool) -> &str {
        if is_zh {
            &self.description_zh
        } else {
            &self.description_en
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigBackupMeta {
    pub backup_id: String,
    pub spec_id: String,
    pub created_at_ms: u64,
    pub backup_path: PathBuf,
    pub byte_len: u64,
}

/// Pure-Rust LCS unified diff generator producing standard `--- a/<name>` / `+++ b/<name>` / `@@ ... @@` hunks.
pub fn generate_unified_diff(old_text: &str, new_text: &str, label: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();

    // Trim shared prefix and suffix so LCS matrix stays compact even on large configs.
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let a = &old_lines[prefix..old_end];
    let b = &new_lines[prefix..new_end];

    let mut out = format!("--- a/{label}\n+++ b/{label}\n");
    let ctx_start = prefix.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_lines.len());
    let new_ctx_end = (new_end + 2).min(new_lines.len());
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_ctx_end - ctx_start,
        ctx_start + 1,
        new_ctx_end - ctx_start
    ));

    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    if a.len().saturating_mul(b.len()) <= 250_000 {
        let rows = a.len() + 1;
        let cols = b.len() + 1;
        let mut dp = vec![0_u32; rows * cols];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * cols + j] = if a[i] == b[j] {
                    dp[(i + 1) * cols + j + 1] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + j + 1])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push(' ');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                out.push('-');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
            } else {
                out.push('+');
                out.push_str(b[j]);
                out.push('\n');
                j += 1;
            }
        }
        while i < a.len() {
            out.push('-');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
        }
        while j < b.len() {
            out.push('+');
            out.push_str(b[j]);
            out.push('\n');
            j += 1;
        }
    } else {
        for line in a {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in b {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
    }

    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

pub struct ConfigFilesManager {
    niri_dir: PathBuf,
    xdg_config_dir: PathBuf,
    backups_root: PathBuf,
}

impl ConfigFilesManager {
    pub fn new(
        niri_dir: impl Into<PathBuf>,
        xdg_config_dir: impl Into<PathBuf>,
        backups_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            niri_dir: niri_dir.into(),
            xdg_config_dir: xdg_config_dir.into(),
            backups_root: backups_root.into(),
        }
    }

    pub fn from_default_paths() -> Self {
        let root_cfg = default_niri_config_path();
        let niri_dir = root_cfg
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let xdg_cfg = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
        let backups_root = state_root_dir().join("config-backups");
        Self::new(niri_dir, xdg_cfg, backups_root)
    }

    /// Return the categorized config catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`).
    pub fn catalog(&self) -> Vec<ConfigCatalogEntry> {
        let mk = |id: &str,
                  category: ConfigCategory,
                  syntax: ConfigSyntaxKind,
                  path: PathBuf,
                  read_only: bool,
                  title_zh: &str,
                  title_en: &str,
                  desc_zh: &str,
                  desc_en: &str| {
            let exists = path.is_file();
            ConfigCatalogEntry {
                id: id.to_string(),
                category,
                syntax,
                path,
                read_only,
                exists,
                title_zh: title_zh.to_string(),
                title_en: title_en.to_string(),
                description_zh: desc_zh.to_string(),
                description_en: desc_en.to_string(),
            }
        };

        vec![
            // 1. Niri Modules
            mk(
                "niri.config",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("config.kdl"),
                false,
                "Niri 主配置入口",
                "Niri Main Config",
                "顶层模块加载顺序与覆盖优先级",
                "Top-level modular include order and override precedence",
            ),
            mk(
                "niri.environment",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/00-environment.kdl"),
                false,
                "会话环境变量",
                "Session Environment",
                "Wayland、输入法与 Intel Arc B580 渲染环境变量",
                "Wayland, Fcitx5, and Intel Arc B580 runtime environment variables",
            ),
            mk(
                "niri.startup",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/01-startup.kdl"),
                false,
                "启动项与截图路径",
                "Startup and Screenshot Path",
                "会话初始化命令与原生截图保存目录",
                "Session autostart commands and native screenshot directory",
            ),
            mk(
                "niri.input",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/input.kdl"),
                false,
                "键盘与指针设备",
                "Keyboard and Pointer Input",
                "XKB 布局、按键连发速率、鼠标加速与触控板手势",
                "XKB layout, key repeat, mouse acceleration, and touchpad gestures",
            ),
            mk(
                "niri.layout",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/layout.kdl"),
                false,
                "滚动平铺布局",
                "Scrolling Tiling Layout",
                "窗口间距、预设列宽、焦点环与阴影几何参数",
                "Window gaps, preset column widths, focus ring, and shadow geometry",
            ),
            mk(
                "niri.desktop_settings",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/desktop-settings.kdl"),
                false,
                "托管桌面覆盖项",
                "Managed Desktop Overrides",
                "由设置中心实时维护的布局、动效与焦点跟随规则",
                "Studio-managed layout, motion, and focus-follows-mouse overrides",
            ),
            mk(
                "niri.displays",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/display-settings.kdl"),
                false,
                "显示器分辨率与 VRR",
                "Display Outputs and VRR",
                "输出分辨率、刷新率、缩放比例与可变刷新率配置",
                "Monitor resolution, refresh rate, scale, and variable refresh rate",
            ),
            mk(
                "niri.binds",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/binds.kdl"),
                false,
                "全局快捷键绑定",
                "Global Keybindings",
                "桌面功能面、工作区切换与窗口管理快捷键",
                "Shell surfaces, workspace navigation, and window management shortcuts",
            ),
            mk(
                "niri.games",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/window-rules-games.kdl"),
                false,
                "游戏窗口与 VRR 规则",
                "Game Window and VRR Rules",
                "全屏游戏自动可变刷新率与窗口匹配规则",
                "Per-game fullscreen and variable refresh rate matching rules",
            ),
            // 2. Desktop Apps
            mk(
                "app.alacritty",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("alacritty/alacritty.toml"),
                false,
                "Alacritty 终端配置",
                "Alacritty Terminal Config",
                "硬件加速终端字体、内边距与主题引用",
                "GPU terminal font, padding, and color theme imports",
            ),
            mk(
                "app.gtk4",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-4.0/settings.ini"),
                false,
                "GTK4 外观设置",
                "GTK4 Settings",
                "GTK4 应用字体、光标与深浅色偏好",
                "GTK4 application font, cursor theme, and dark mode preference",
            ),
            mk(
                "app.portals",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("xdg-desktop-portal/niri-portals.conf"),
                false,
                "XDG Portal 桌面路由",
                "XDG Desktop Portal Routing",
                "文件选择器、屏幕共享与密钥环后端路由",
                "File chooser, screencast, and secret keyring portal routing",
            ),
            // 3. Read-Only /etc System Files
            mk(
                "etc.xe_psr",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                PathBuf::from("/etc/modprobe.d/xe-display-stability.conf"),
                true,
                "Intel Xe 独显防闪烁参数",
                "Intel Xe Display Stability Guard",
                "内核模块 xe 面板自刷新稳定参数（只读检视）",
                "Kernel module xe PSR stability parameters (read-only view)",
            ),
            mk(
                "etc.zram",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                PathBuf::from("/etc/systemd/zram-generator.conf"),
                true,
                "ZRAM 压缩交换配置",
                "ZRAM Swap Generator",
                "内存压缩交换设备容量与算法设置（只读检视）",
                "Compressed RAM swap capacity and algorithm (read-only view)",
            ),
            mk(
                "etc.pacman",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                PathBuf::from("/etc/pacman.conf"),
                true,
                "Pacman 软件源配置",
                "Pacman Package Manager Config",
                "Arch 官方软件源与并行下载配置（只读检视）",
                "Arch repositories and parallel download settings (read-only view)",
            ),
            mk(
                "etc.fstab",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                PathBuf::from("/etc/fstab"),
                true,
                "文件系统挂载表",
                "Filesystem Mount Table",
                "磁盘分区 UUID 与 Btrfs 挂载参数（只读检视）",
                "Partition UUIDs and Btrfs mount options (read-only view)",
            ),
        ]
    }

    pub fn find_entry(&self, spec_id: &str) -> Result<ConfigCatalogEntry, SystemOpsError> {
        self.catalog()
            .into_iter()
            .find(|e| e.id == spec_id)
            .ok_or_else(|| SystemOpsError::Validation(format!("unknown config spec: {spec_id}")))
    }

    pub fn read_config_text(&self, spec_id: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if !entry.path.is_file() {
            return Ok(String::new());
        }
        Ok(fs::read_to_string(&entry.path)?)
    }

    pub fn preview_diff(&self, spec_id: &str, proposed_text: &str) -> Result<String, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        let current = if entry.path.is_file() {
            fs::read_to_string(&entry.path)?
        } else {
            String::new()
        };
        let label = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&entry.id);
        Ok(generate_unified_diff(&current, proposed_text, label))
    }

    /// Validate syntax of `proposed_text` for `spec_id` without modifying the live file!
    pub async fn validate_proposed_content(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<(), SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is a read-only system file",
                entry.path.display()
            )));
        }
        if proposed_text.contains('\0') {
            return Err(SystemOpsError::Validation(
                "configuration text must not contain NUL bytes".into(),
            ));
        }

        match entry.syntax {
            ConfigSyntaxKind::Json => {
                serde_json::from_str::<Value>(proposed_text)?;
            }
            ConfigSyntaxKind::IniOrConf | ConfigSyntaxKind::Toml => {
                for (idx, raw) in proposed_text.lines().enumerate() {
                    let trimmed = raw.trim();
                    if trimmed.starts_with('[') && !trimmed.contains(']') {
                        return Err(SystemOpsError::Validation(format!(
                            "unclosed section header on line {}",
                            idx + 1
                        )));
                    }
                }
            }
            ConfigSyntaxKind::Kdl => {
                // Stage a temporary copy of `niri_dir`, substitute the proposed file, and run `niri validate -c`!
                if command_in_path("niri") {
                    let stage_dir = env::temp_dir().join(format!(
                        "selandia-kdl-stage-{}-{}",
                        std::process::id(),
                        current_unix_ms()
                    ));
                    copy_kdl_tree(&self.niri_dir, &stage_dir)?;
                    let rel = entry
                        .path
                        .strip_prefix(&self.niri_dir)
                        .unwrap_or_else(|_| Path::new("staged.kdl"));
                    let staged_target = stage_dir.join(rel);
                    if let Some(p) = staged_target.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::write(&staged_target, proposed_text.as_bytes())?;
                    let check_root = if stage_dir.join("config.kdl").is_file() {
                        stage_dir.join("config.kdl")
                    } else {
                        staged_target
                    };
                    let res = validate_niri_config(&check_root).await;
                    let _ = fs::remove_dir_all(&stage_dir);
                    res?;
                }
            }
        }
        Ok(())
    }

    /// Validate `proposed_text`, save a timestamped backup of the prior file under
    /// `~/.local/state/selandia-niri/config-backups/<spec_id>/`, and write atomically.
    pub async fn save_config_with_backup(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.validate_proposed_content(spec_id, proposed_text).await?;

        let backup_meta = if entry.path.is_file() {
            let old_bytes = fs::read(&entry.path)?;
            let ts_ms = current_unix_ms();
            let spec_dir = self.backups_root.join(sanitize_backup_dir_name(spec_id));
            fs::create_dir_all(&spec_dir)?;
            let backup_id = format!("{ts_ms}.bak");
            let backup_path = spec_dir.join(&backup_id);
            atomic_write_file(&backup_path, &old_bytes, 0o600)?;
            prune_old_backups(&spec_dir, MAX_CONFIG_BACKUPS_PER_SPEC);
            Some(ConfigBackupMeta {
                backup_id,
                spec_id: spec_id.to_string(),
                created_at_ms: ts_ms,
                backup_path,
                byte_len: old_bytes.len() as u64,
            })
        } else {
            None
        };

        atomic_write_file(&entry.path, proposed_text.as_bytes(), 0o644)?;
        Ok(backup_meta)
    }

    /// List timestamped backups for `spec_id` newest-first.
    pub fn list_backups(&self, spec_id: &str) -> Vec<ConfigBackupMeta> {
        let spec_dir = self.backups_root.join(sanitize_backup_dir_name(spec_id));
        let Ok(entries) = fs::read_dir(&spec_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in entries.flatten() {
            let path = item.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bak") {
                continue;
            }
            let fname = item.file_name().to_string_lossy().into_owned();
            let ts_ms = fname
                .trim_end_matches(".bak")
                .parse::<u64>()
                .unwrap_or(0);
            let byte_len = item.metadata().map_or(0, |m| m.len());
            out.push(ConfigBackupMeta {
                backup_id: fname,
                spec_id: spec_id.to_string(),
                created_at_ms: ts_ms,
                backup_path: path,
                byte_len,
            });
        }
        out.sort_by_key(|b| std::cmp::Reverse(b.created_at_ms));
        out
    }

    /// One-click undo restoring the most recent backup of `spec_id` (validated before committing).
    pub async fn undo_last_change(&self, spec_id: &str) -> Result<ConfigBackupMeta, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        if entry.read_only {
            return Err(SystemOpsError::PermissionDenied(
                "cannot modify read-only system file".into(),
            ));
        }
        let mut backups = self.list_backups(spec_id);
        let Some(latest) = backups.drain(..).next() else {
            return Err(SystemOpsError::Validation(format!(
                "no saved backup found for {spec_id}"
            )));
        };
        let text = fs::read_to_string(&latest.backup_path)?;
        self.validate_proposed_content(spec_id, &text).await?;
        atomic_write_file(&entry.path, text.as_bytes(), 0o644)?;
        let _ = fs::remove_file(&latest.backup_path);
        Ok(latest)
    }
}

fn sanitize_backup_dir_name(spec_id: &str) -> String {
    spec_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn prune_old_backups(spec_dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(spec_dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("bak"))
        .collect();
    files.sort();
    if files.len() > keep {
        for old in &files[..files.len() - keep] {
            let _ = fs::remove_file(old);
        }
    }
}

fn copy_kdl_tree(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    if !src_root.is_dir() {
        fs::create_dir_all(dst_root)?;
        return Ok(());
    }
    fs::create_dir_all(dst_root)?;
    for entry in fs::read_dir(src_root)?.flatten() {
        let path = entry.path();
        let dst = dst_root.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_kdl_tree(&path, &dst)?;
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("kdl") {
            fs::copy(&path, &dst)?;
        }
    }
    Ok(())
}

// ============================================================================
// 6. 7-Layer Read-Only System Health Audit & Transactional Factory Defaults
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthAuditItem {
    /// Layer index `1..=7`.
    pub layer_index: u8,
    pub layer_zh: String,
    pub layer_en: String,
    pub title_zh: String,
    pub title_en: String,
    pub severity: AuditSeverity,
    pub detail_zh: String,
    pub detail_en: String,
    pub hint_zh: String,
    pub hint_en: String,
}

impl HealthAuditItem {
    pub fn layer_label(&self, is_zh: bool) -> &str {
        if is_zh { &self.layer_zh } else { &self.layer_en }
    }

    pub fn title(&self, is_zh: bool) -> &str {
        if is_zh { &self.title_zh } else { &self.title_en }
    }

    pub fn detail(&self, is_zh: bool) -> &str {
        if is_zh { &self.detail_zh } else { &self.detail_en }
    }

    pub fn hint(&self, is_zh: bool) -> &str {
        if is_zh { &self.hint_zh } else { &self.hint_en }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHealthAuditReport {
    pub generated_at_ms: u64,
    pub ok_count: usize,
    pub warn_count: usize,
    pub error_count: usize,
    pub items: Vec<HealthAuditItem>,
}

/// Run the complete 7-Layer read-only System Health Audit:
/// 1. Compositor & KDL
/// 2. GPU `xe` & VA-API
/// 3. Audio PipeWire
/// 4. Portal & D-Bus
/// 5. Fonts & Fcitx5
/// 6. Storage & Swap/ZRAM
/// 7. Security & Polkit
pub async fn run_seven_layer_health_audit(niri_dir: &Path) -> SystemHealthAuditReport {
    let mut items = Vec::with_capacity(14);

    // --- Layer 1: Compositor & KDL ---
    let root_kdl = niri_dir.join("config.kdl");
    let (kdl_sev, kdl_zh, kdl_en) = if !root_kdl.is_file() {
        (
            AuditSeverity::Warn,
            "未检测到 config.kdl 主配置文件".to_string(),
            "config.kdl main file not found".to_string(),
        )
    } else if !command_in_path("niri") {
        (
            AuditSeverity::Warn,
            "未检测到 niri 可执行程序".to_string(),
            "niri binary not found in PATH".to_string(),
        )
    } else {
        match validate_niri_config(&root_kdl).await {
            Ok(()) => (
                AuditSeverity::Ok,
                "config.kdl 及所有子模块通过语法校验".to_string(),
                "config.kdl and all included KDL modules passed validation".to_string(),
            ),
            Err(err) => (
                AuditSeverity::Error,
                format!("KDL 语法校验失败：{err}"),
                format!("KDL validation failed: {err}"),
            ),
        }
    };
    items.push(HealthAuditItem {
        layer_index: 1,
        layer_zh: "合成器与 KDL 配置".to_string(),
        layer_en: "Compositor and KDL".to_string(),
        title_zh: "Niri 模块化配置完整性".to_string(),
        title_en: "Niri Modular Config Integrity".to_string(),
        severity: kdl_sev,
        detail_zh: kdl_zh,
        detail_en: kdl_en,
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 2: GPU `xe` & VA-API ---
    let gpus = discover_gpus();
    let has_vaapi_ihd = Path::new("/usr/lib/dri/iHD_drv_video.so").is_file();
    let has_xe_psr_guard = has_active_xe_psr_guard();
    let (gpu_sev, gpu_zh, gpu_en) = if let Some(primary) = gpus.first() {
        let render_ok = primary.render_node.is_some();
        let sev = if render_ok && (primary.driver != "xe" || has_vaapi_ihd) {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        (
            sev,
            format!(
                "{}（驱动 {}），VA-API iHD：{}，PSR 防闪烁：{}",
                primary.model_name,
                primary.driver,
                if has_vaapi_ihd { "已就绪" } else { "未安装" },
                if has_xe_psr_guard { "已启用" } else { "默认" }
            ),
            format!(
                "{} (driver {}), VA-API iHD: {}, PSR guard: {}",
                primary.model_name,
                primary.driver,
                if has_vaapi_ihd { "ready" } else { "missing" },
                if has_xe_psr_guard { "active" } else { "default" }
            ),
        )
    } else {
        (
            AuditSeverity::Warn,
            "未发现 DRM 图形加速设备".to_string(),
            "No DRM GPU device discovered".to_string(),
        )
    };
    items.push(HealthAuditItem {
        layer_index: 2,
        layer_zh: "显卡驱动与硬件编解码".to_string(),
        layer_en: "GPU and VA-API".to_string(),
        title_zh: "DRM 渲染节点与 VA-API 状态".to_string(),
        title_en: "DRM Render Node and VA-API".to_string(),
        severity: gpu_sev,
        detail_zh: gpu_zh,
        detail_en: gpu_en,
        hint_zh: if has_vaapi_ihd {
            String::new()
        } else {
            "安装 intel-media-driver 以启用硬件视频编解码".to_string()
        },
        hint_en: if has_vaapi_ihd {
            String::new()
        } else {
            "Install intel-media-driver for hardware video acceleration".to_string()
        },
    });

    // --- Layer 3: Audio PipeWire ---
    let (pw_ok, wp_ok) = tokio::join!(
        systemctl_is_active("pipewire.service", true),
        systemctl_is_active("wireplumber.service", true),
    );
    let pulse_ver = pulse_library_version();
    let audio_ok = pw_ok && wp_ok && pulse_ver != "unknown";
    items.push(HealthAuditItem {
        layer_index: 3,
        layer_zh: "PipeWire 音频管线".to_string(),
        layer_en: "PipeWire Audio".to_string(),
        title_zh: "PipeWire 与 WirePlumber 会话状态".to_string(),
        title_en: "PipeWire and WirePlumber Session".to_string(),
        severity: if audio_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "PipeWire：{}，WirePlumber：{}，libpulse {}",
            if pw_ok { "运行中" } else { "未运行" },
            if wp_ok { "运行中" } else { "未运行" },
            pulse_ver
        ),
        detail_en: format!(
            "PipeWire: {}, WirePlumber: {}, libpulse {}",
            if pw_ok { "active" } else { "inactive" },
            if wp_ok { "active" } else { "inactive" },
            pulse_ver
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 4: Portal & D-Bus ---
    let dbus_ok = env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
    let portal_ok = systemctl_is_active("xdg-desktop-portal.service", true).await;
    items.push(HealthAuditItem {
        layer_index: 4,
        layer_zh: "桌面门户与会话总线".to_string(),
        layer_en: "Portal and D-Bus".to_string(),
        title_zh: "D-Bus 会话总线与 XDG 桌面门户".to_string(),
        title_en: "Session D-Bus and XDG Desktop Portal".to_string(),
        severity: if dbus_ok && portal_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "会话总线：{}，XDG Portal：{}",
            if dbus_ok { "已连接" } else { "缺失" },
            if portal_ok { "运行中" } else { "待按需唤醒" }
        ),
        detail_en: format!(
            "Session D-Bus: {}, XDG Portal: {}",
            if dbus_ok { "connected" } else { "missing" },
            if portal_ok { "active" } else { "on-demand" }
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 5: Fonts & Fcitx5 ---
    let fcitx_installed = command_in_path("fcitx5");
    let fonts_present =
        Path::new("/usr/share/fonts").is_dir() || Path::new("/usr/local/share/fonts").is_dir();
    items.push(HealthAuditItem {
        layer_index: 5,
        layer_zh: "字体渲染与输入法".to_string(),
        layer_en: "Fonts and Input Method".to_string(),
        title_zh: "系统字库与 Fcitx5 输入法框架".to_string(),
        title_en: "Font Directories and Fcitx5 IME".to_string(),
        severity: if fcitx_installed && fonts_present {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "字库目录：{}，Fcitx5：{}",
            if fonts_present { "正常" } else { "缺失" },
            if fcitx_installed { "已安装" } else { "未安装" }
        ),
        detail_en: format!(
            "Font directories: {}, Fcitx5: {}",
            if fonts_present { "present" } else { "missing" },
            if fcitx_installed { "installed" } else { "not installed" }
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 6: Storage & Swap/ZRAM ---
    let swaps = fs::read_to_string("/proc/swaps").unwrap_or_default();
    let zram_active = swaps.contains("/dev/zram");
    let swappiness = fs::read_to_string("/proc/sys/vm/swappiness")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(60);
    let btrfs_async_discard = fs::read_to_string("/proc/mounts")
        .map(|m| {
            m.lines()
                .any(|l| l.contains(" btrfs ") && l.contains("discard=async"))
        })
        .unwrap_or(false);
    items.push(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储与压缩交换内存".to_string(),
        layer_en: "Storage and ZRAM Swap".to_string(),
        title_zh: "ZRAM 交换盘与文件系统状态".to_string(),
        title_en: "ZRAM Swap and Filesystem Health".to_string(),
        severity: if zram_active {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "ZRAM：{}，vm.swappiness={}，Btrfs 异步 TRIM：{}",
            if zram_active { "已激活" } else { "未激活" },
            swappiness,
            if btrfs_async_discard { "已启用" } else { "未检测" }
        ),
        detail_en: format!(
            "ZRAM: {}, vm.swappiness={}, Btrfs async discard: {}",
            if zram_active { "active" } else { "inactive" },
            swappiness,
            if btrfs_async_discard { "enabled" } else { "not detected" }
        ),
        hint_zh: String::new(),
        hint_en: String::new(),
    });

    // --- Layer 7: Security & Polkit ---
    let sec = probe_remote_and_security().await;
    let polkitd_ok = systemctl_is_active("polkit.service", false).await;
    let firewall_ok = (sec.ufw_service_active && sec.ufw_conf_enabled == Some(true))
        || sec.firewalld_active;
    items.push(HealthAuditItem {
        layer_index: 7,
        layer_zh: "系统安全与权限鉴权".to_string(),
        layer_en: "Security and Polkit".to_string(),
        title_zh: "防火墙与 Polkit 权限守护状态".to_string(),
        title_en: "Firewall and Polkit Authority".to_string(),
        severity: if polkitd_ok && firewall_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "Polkit：{}，防火墙保护：{}，密钥环：{}",
            if polkitd_ok { "运行中" } else { "未运行" },
            if firewall_ok { "已开启" } else { "未开启" },
            if sec.keyring_active { "已就绪" } else { "未激活" }
        ),
        detail_en: format!(
            "Polkit: {}, Firewall: {}, Secret Keyring: {}",
            if polkitd_ok { "active" } else { "inactive" },
            if firewall_ok { "enabled" } else { "disabled" },
            if sec.keyring_active { "ready" } else { "inactive" }
        ),
        hint_zh: if firewall_ok {
            String::new()
        } else {
            "建议启用 UFW 或 Firewalld 主机防火墙保护".to_string()
        },
        hint_en: if firewall_ok {
            String::new()
        } else {
            "Consider enabling UFW or Firewalld host firewall protection".to_string()
        },
    });

    let ok_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Ok)
        .count();
    let warn_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Warn)
        .count();
    let error_count = items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Error)
        .count();

    SystemHealthAuditReport {
        generated_at_ms: current_unix_ms(),
        ok_count,
        warn_count,
        error_count,
        items,
    }
}

fn has_active_xe_psr_guard() -> bool {
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline")
        && cmdline
            .split_whitespace()
            .any(|tok| tok == "xe.enable_psr=0")
    {
        return true;
    }
    if let Ok(entries) = fs::read_dir("/etc/modprobe.d") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("conf")
                && let Ok(txt) = fs::read_to_string(&path)
            {
                for raw in txt.lines() {
                    let line = raw.split('#').next().unwrap_or("").trim();
                    if line.starts_with("options xe ") && line.contains("enable_psr=0") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryResetOutcome {
    pub snapshot_dir: PathBuf,
    pub reset_files: Vec<PathBuf>,
    pub preserved_guards: Vec<PathBuf>,
}

/// Transactional Factory Defaults restorer:
/// 1. Captures a complete rollback snapshot in `<state_dir>/recovery-snapshots/factory-<ts>/`.
/// 2. Restores managed settings (`conf/desktop-settings.kdl`, `appearance.json`, `performance.json`,
///    `power.json`, `night-light.json`) to factory defaults.
/// 3. Strictly preserves monitor & hardware render guards (`conf/display-settings.kdl`, `monitor.kdl`,
///    `conf/00-environment.kdl`, `conf/local.kdl`).
/// 4. Validates `config.kdl` via `niri validate -c`; automatically rolls back all touched files if validation fails!
pub async fn restore_factory_defaults_transactional(
    niri_dir: &Path,
    state_dir: &Path,
) -> Result<FactoryResetOutcome, SystemOpsError> {
    let ts_ms = current_unix_ms();
    let snap_dir = state_dir
        .join("recovery-snapshots")
        .join(format!("factory-{ts_ms}"));
    fs::create_dir_all(&snap_dir)?;

    let desktop_kdl_path = niri_dir.join("conf/desktop-settings.kdl");
    let appearance_path = state_dir.join("appearance.json");
    let perf_path = state_dir.join("performance.json");
    let power_path = state_dir.join("power.json");
    let night_path = state_dir.join("night-light.json");

    let managed_targets = [
        ("desktop-settings.kdl", &desktop_kdl_path),
        ("appearance.json", &appearance_path),
        ("performance.json", &perf_path),
        ("power.json", &power_path),
        ("night-light.json", &night_path),
    ];

    // 1. Capture pre-reset snapshot & in-memory rollback buffers
    let mut previous_contents: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    for (name, path) in &managed_targets {
        if path.is_file() {
            let bytes = fs::read(path)?;
            atomic_write_file(&snap_dir.join(name), &bytes, 0o600)?;
            previous_contents.push(((*path).clone(), Some(bytes)));
        } else {
            previous_contents.push(((*path).clone(), None));
        }
    }

    let manifest = json!({
        "id": format!("factory-{ts_ms}"),
        "created_at_ms": ts_ms,
        "reason": "before-factory-defaults",
        "sha256": sha256_hex(ts_ms.to_string().as_bytes()),
    });
    atomic_write_file(
        &snap_dir.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
        0o600,
    )?;

    // 2. Record preserved monitor & hardware render guard files (untouched!)
    let mut preserved_guards = Vec::new();
    for guard_rel in [
        "conf/display-settings.kdl",
        "monitor.kdl",
        "conf/00-environment.kdl",
        "conf/local.kdl",
    ] {
        let p = niri_dir.join(guard_rel);
        if p.is_file() {
            preserved_guards.push(p);
        }
    }

    // 3. Apply clean factory defaults
    let default_desktop_kdl =
        "// Managed by Selandia native desktop settings.\n\ninput {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n}\n";
    let default_appearance = AppearanceConfigFile::default();
    let default_perf = json!({
        "mode": "balanced",
        "work_mode": "balanced",
        "auto_dynamic": true,
        "gaming_vrr": true,
        "gaming_low_latency_audio": true,
        "gaming_auto_dnd": true,
        "gaming_mute_wallpaper": true,
        "gaming_pause_wallpaper": true
    });
    let default_power = json!({
        "lock_minutes": 10,
        "screen_minutes": 15,
        "suspend_minutes": 30
    });
    let default_night = json!({
        "enabled": false,
        "kelvin": 4200,
        "schedule": false,
        "start_hour": 21,
        "end_hour": 7
    });

    let apply_res: Result<(), SystemOpsError> = async {
        atomic_write_file(&desktop_kdl_path, default_desktop_kdl.as_bytes(), 0o644)?;
        default_appearance.save_to(&appearance_path)?;
        atomic_write_file(&perf_path, &serde_json::to_vec_pretty(&default_perf)?, 0o600)?;
        atomic_write_file(&power_path, &serde_json::to_vec_pretty(&default_power)?, 0o600)?;
        atomic_write_file(&night_path, &serde_json::to_vec_pretty(&default_night)?, 0o600)?;

        let root_cfg = niri_dir.join("config.kdl");
        let validate_target = if root_cfg.is_file() {
            &root_cfg
        } else {
            &desktop_kdl_path
        };
        if command_in_path("niri") {
            validate_niri_config(validate_target).await?;
        }
        Ok(())
    }
    .await;

    if let Err(err) = apply_res {
        // Atomic rollback of all touched files!
        for (path, prev) in previous_contents {
            match prev {
                Some(bytes) => {
                    let _ = atomic_write_file(&path, &bytes, 0o644);
                }
                None => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        return Err(err);
    }

    Ok(FactoryResetOutcome {
        snapshot_dir: snap_dir,
        reset_files: managed_targets.iter().map(|(_, p)| (*p).clone()).collect(),
        preserved_guards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn input_and_desktop_kdl_configurators_roundtrip_and_pass_real_niri_validate() {
        let tmp = env::temp_dir().join(format!(
            "selandia-sysops-kdl-{}-{}",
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
    fn swaync_notification_rule_engine_regex_persistence_and_notempty_work() {
        let mut store = StateStore::open_in_memory().unwrap();
        let rules = vec![
            NotificationRule {
                id: "mute-chat".to_string(),
                name: "Mute Discord & Vesktop".to_string(),
                enabled: true,
                app_name_regex: Some("^(?i)(discord|vesktop)$".to_string()),
                summary_regex: None,
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            },
            NotificationRule {
                id: "drop-spotify".to_string(),
                name: "Ignore Spotify Track Spam".to_string(),
                enabled: true,
                app_name_regex: Some("Spotify".to_string()),
                summary_regex: Some("Now Playing|正在播放".to_string()),
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::IgnoreCompletely,
            },
            NotificationRule {
                id: "promote-alert".to_string(),
                name: "Critical Build Failure".to_string(),
                enabled: true,
                app_name_regex: None,
                summary_regex: None,
                body_regex: Some("PANIC:\\s+\\d+".to_string()),
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::OverrideUrgency(2),
            },
            NotificationRule {
                id: "wildcard-category".to_string(),
                name: "Non-empty category only".to_string(),
                enabled: true,
                app_name_regex: None,
                summary_regex: None,
                body_regex: None,
                category_regex: Some(".*".to_string()),
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            },
        ];

        let engine = NotificationRuleEngine::new(rules);
        engine.save(Some(&mut store), None).unwrap();
        let reloaded = NotificationRuleEngine::load(Some(&store), None);

        // 1. Case-insensitive Discord -> MuteToDrawer
        let d1 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Vesktop",
            summary: "New DM",
            body: "hello",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!d1.show_popup && d1.archive_to_drawer);
        assert_eq!(d1.matched_rule_id.as_deref(), Some("mute-chat"));

        // 2. Spotify + Chinese alternation -> IgnoreCompletely
        let d2 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Spotify",
            summary: "正在播放 - World is Mine",
            body: "Hatsune Miku",
            category: "",
            desktop_entry: "",
            urgency: 0,
        });
        assert!(!d2.show_popup && !d2.archive_to_drawer);

        // 3. Body `\s+\d+` -> OverrideUrgency(2)
        let d3 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "CI",
            summary: "Job Result",
            body: "Thread crashed with PANIC: 404",
            category: "",
            desktop_entry: "",
            urgency: 0,
        });
        assert!(d3.show_popup && d3.effective_urgency == 2);

        // 4. SwayNC NOTEMPTY: `.*` on `category = ""` MUST NOT match!
        let d4 = reloaded.evaluate(&NotificationEvalInput {
            app_name: "Calendar",
            summary: "Reminder",
            body: "Meeting in 5m",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(d4.show_popup && d4.matched_rule_id.is_none());
    }

    #[test]
    fn proc_sampler_terminal_pacman_cmd_and_safe_cache_cleaner_enforce_guards() {
        let mut sampler = ProcessSampler::new();
        let (top_cpu, top_rss) = sampler.sample_top_processes(10);
        assert!(!top_cpu.is_empty());
        assert!(!top_rss.is_empty());

        // Refuses PID 1 and self PID
        assert!(terminate_user_process(1, false).is_err());
        assert!(terminate_user_process(std::process::id() as i32, false).is_err());

        // Pacman terminal install command uses `-S --needed` (NEVER `-Sy`)
        let cmd = build_terminal_install_command(&["satty", "tesseract"], false).unwrap();
        assert!(cmd.contains(&"pacman".to_string()));
        assert!(cmd.contains(&"-S".to_string()));
        assert!(cmd.contains(&"--needed".to_string()));
        assert!(!cmd.iter().any(|a| a.contains("-Sy")));

        // Flag injection rejected
        assert!(build_terminal_install_command(&["--noconfirm"], false).is_err());

        // Safe cache cleaner
        let tmp_cache = env::temp_dir().join(format!(
            "selandia-cache-clean-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(tmp_cache.join("large")).unwrap();
        fs::write(tmp_cache.join("large/thumb1.png"), vec![0_u8; 2048]).unwrap();
        let freed = clean_specific_cache_dir(&tmp_cache).unwrap();
        assert_eq!(freed, 2048);
        assert!(tmp_cache.is_dir(), "root cache dir itself is preserved");
        assert_eq!(fs::read_dir(&tmp_cache).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&tmp_cache);
    }

    #[tokio::test]
    async fn config_manager_diff_backup_undo_and_factory_defaults_preserve_guards() {
        let tmp = env::temp_dir().join(format!(
            "selandia-cfgmgr-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let state_dir = tmp.join("state");
        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        fs::write(
            niri_dir.join("config.kdl"),
            "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
        )
        .unwrap();
        let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
        let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
        fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
        fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
        fs::write(
            niri_dir.join("conf/desktop-settings.kdl"),
            "layout {\n    gaps 28\n}\n",
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, state_dir.join("config-backups"));
        let diff = mgr
            .preview_diff("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .unwrap();
        assert!(diff.contains("-    gaps 28"));
        assert!(diff.contains("+    gaps 12"));

        // Read-only `/etc` entries must reject saves!
        assert!(
            mgr.save_config_with_backup("etc.pacman", "[options]\n")
                .await
                .is_err()
        );

        // Save with backup + one-click undo
        let bak = mgr
            .save_config_with_backup("niri.desktop_settings", "layout {\n    gaps 12\n}\n")
            .await
            .unwrap();
        assert!(bak.is_some());
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 12")
        );

        mgr.undo_last_change("niri.desktop_settings")
            .await
            .expect("one-click undo");
        assert!(
            mgr.read_config_text("niri.desktop_settings")
                .unwrap()
                .contains("gaps 28")
        );

        // 7-Layer Health Audit runs read-only and returns all 7 layers
        let audit = run_seven_layer_health_audit(&niri_dir).await;
        assert_eq!(audit.items.len(), 7);
        for (idx, item) in audit.items.iter().enumerate() {
            assert_eq!(item.layer_index, (idx as u8) + 1);
            // Verify pure English fields contain 0 CJK characters!
            assert!(
                !item.title_en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "English audit title must contain 0 CJK chars: {}",
                item.title_en
            );
        }

        // Transactional Factory Defaults resets desktop-settings.kdl while preserving display & env guards!
        let outcome = restore_factory_defaults_transactional(&niri_dir, &state_dir)
            .await
            .expect("restore factory defaults");
        assert!(outcome.snapshot_dir.join("manifest.json").is_file());
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/display-settings.kdl")).unwrap(),
            display_guard,
            "monitor output guard must be 100% preserved"
        );
        assert_eq!(
            fs::read_to_string(niri_dir.join("conf/00-environment.kdl")).unwrap(),
            env_guard,
            "hardware render environment guard must be 100% preserved"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
