//! Comprehensive system control, input/desktop KDL configurator, SwayNC-compatible notification
//! rule engine, zero-spawn `/proc` task & GPU routing inspector, systemd/journalctl/UDisks2/pacman/
//! container/security probes, categorized config editor with unified diff & undo, 7-layer health
//! audit, and transactional Factory Defaults restorer.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use selandia_ipc::DockEdge;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio::process::Command;
use tokio::task::JoinSet;
use zbus::{Connection, Proxy, Variant};

use crate::apps_and_store::GpuLaunchMode;
use crate::audio::pulse_library_version;
use crate::db::{StateStore, StoreError, sha256_hex, state_root_dir};
use crate::hardware::{
    DiskTelemetry, ThermalSensor, discover_gpus, sample_disk_statvfs, sample_nvme_thermals_only,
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
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let ts_ms = current_unix_ms();
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");

    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{base_name}.selandia-ops-tmp-{pid}-{ts_ms}-{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp, target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create unique atomic temp file",
    ))
}

struct TempStageDir(PathBuf);

impl Drop for TempStageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_unique_stage_dir(prefix: &str) -> std::io::Result<TempStageDir> {
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = env::temp_dir();
    let pid = std::process::id();
    let ts_ms = current_unix_ms();
    for _ in 0..32 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = base.join(format!("{prefix}-{pid}-{ts_ms}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(TempStageDir(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique stage dir attempts",
    ))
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
    #[serde(default = "default_tap_button_map")]
    pub touchpad_tap_button_map: Option<String>,
    #[serde(default = "default_cursor_hide_after_inactive_ms")]
    pub cursor_hide_after_inactive_ms: Option<u32>,
    #[serde(default)]
    pub warp_mouse_to_focus: Option<String>,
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
            xcursor_theme: "Bibata-Modern-Classic".to_string(),
            xcursor_size: 24,
            cursor_hide_when_typing: true,
            touchpad_tap_button_map: default_tap_button_map(),
            cursor_hide_after_inactive_ms: default_cursor_hide_after_inactive_ms(),
            warp_mouse_to_focus: None,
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

const MAX_REGEX_STEPS: usize = 65_536;
const MAX_REGEX_DEPTH: usize = 64;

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

/// Pure-Rust bounded regex engine supporting SwayNC patterns (`(?i)`, `(?m)`, `(?s)`, `^`, `$`, `.`, `*`, `+`, `?`,
/// `[a-z0-9]`, `[^...]`, `(a|b)`, `(?:...)`, `\d`, `\w`, `\s`, escapes, and `NOTEMPTY` non-empty match).
#[derive(Debug, Clone, Copy)]
struct RegexFlags {
    ci: bool,
    multiline: bool,
    dotall: bool,
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    node: RegexAst,
    flags: RegexFlags,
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
    ScopedFlags {
        ci: Option<bool>,
        multiline: Option<bool>,
        dotall: Option<bool>,
        inner: Box<RegexAst>,
    },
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
        let chars: Vec<char> = pattern.chars().collect();
        let mut pos = 0;
        let node = parse_regex_alt(&chars, &mut pos, false, 0)?;
        if pos != chars.len() {
            return Err("unexpected unmatched ')' in regex".into());
        }
        Ok(Self {
            node,
            flags: RegexFlags {
                ci: false,
                multiline,
                dotall: false,
            },
        })
    }

    /// SwayNC `NOTEMPTY` search: returns `true` iff there is a non-empty match (`end > start`) in `haystack`.
    fn is_match_notempty(&self, haystack: &str) -> bool {
        if haystack.is_empty() {
            return false;
        }
        let chars: Vec<char> = haystack.chars().collect();
        let mut total_steps = 0_usize;
        for start in 0..=chars.len() {
            if total_steps > MAX_REGEX_STEPS {
                break;
            }
            let ends = eval_regex_node(&self.node, &chars, start, self.flags, &mut total_steps);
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
    depth: usize,
) -> Result<RegexAst, String> {
    if depth > MAX_REGEX_DEPTH {
        return Err("regex nesting depth exceeded".into());
    }
    let mut branches = vec![parse_regex_seq(chars, pos, in_group, depth)?];
    while *pos < chars.len() && chars[*pos] == '|' {
        *pos += 1;
        branches.push(parse_regex_seq(chars, pos, in_group, depth)?);
    }
    if branches.len() == 1
        && let Some(single) = branches.pop()
    {
        Ok(single)
    } else {
        Ok(RegexAst::Alt(branches))
    }
}

fn parse_regex_seq(
    chars: &[char],
    pos: &mut usize,
    in_group: bool,
    depth: usize,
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
        // Handle inline flag modifiers like `(?i)`, `(?m)`, `(?s)` scoped to the remainder of THIS group/sequence.
        if ch == '(' && *pos + 2 < chars.len() && chars[*pos + 1] == '?' {
            let mut scan = *pos + 2;
            let mut set_ci = None;
            let mut set_ml = None;
            let mut set_dotall = None;
            let mut saw_flag = false;
            while scan < chars.len() && matches!(chars[scan], 'i' | 'm' | 's') {
                saw_flag = true;
                match chars[scan] {
                    'i' => set_ci = Some(true),
                    'm' => set_ml = Some(true),
                    's' => set_dotall = Some(true),
                    _ => {}
                }
                scan += 1;
            }
            if saw_flag && scan < chars.len() && chars[scan] == ')' {
                *pos = scan + 1;
                let rest = parse_regex_seq(chars, pos, in_group, depth)?;
                items.push(RegexAst::ScopedFlags {
                    ci: set_ci,
                    multiline: set_ml,
                    dotall: set_dotall,
                    inner: Box::new(rest),
                });
                break;
            }
        }
        let atom = parse_regex_atom(chars, pos, depth)?;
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
        1 => Ok(items.pop().unwrap_or(RegexAst::Empty)),
        _ => Ok(RegexAst::Seq(items)),
    }
}

fn parse_regex_atom(
    chars: &[char],
    pos: &mut usize,
    depth: usize,
) -> Result<RegexAst, String> {
    let ch = chars[*pos];
    *pos += 1;
    match ch {
        '^' => Ok(RegexAst::AnchorStart),
        '$' => Ok(RegexAst::AnchorEnd),
        '.' => Ok(RegexAst::AnyChar),
        '*' | '+' | '?' => Err("dangling quantifier".into()),
        '(' => {
            if depth >= MAX_REGEX_DEPTH {
                return Err("regex nesting depth exceeded".into());
            }
            if *pos < chars.len() && chars[*pos] == '?' {
                *pos += 1;
                let mut set_ci = None;
                let mut set_ml = None;
                let mut set_dotall = None;
                while *pos < chars.len() && matches!(chars[*pos], 'i' | 'm' | 's') {
                    match chars[*pos] {
                        'i' => set_ci = Some(true),
                        'm' => set_ml = Some(true),
                        's' => set_dotall = Some(true),
                        _ => {}
                    }
                    *pos += 1;
                }
                if *pos < chars.len() && chars[*pos] == ')' {
                    *pos += 1;
                    return Ok(RegexAst::Empty);
                }
                if *pos < chars.len() && chars[*pos] == ':' {
                    // Non-capturing or scoped-flag group `(?:...)` / `(?ims:...)`
                    *pos += 1;
                    let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
                    if *pos >= chars.len() || chars[*pos] != ')' {
                        return Err("unclosed '(?:' group".into());
                    }
                    *pos += 1;
                    return if set_ci.is_some() || set_ml.is_some() || set_dotall.is_some() {
                        Ok(RegexAst::ScopedFlags {
                            ci: set_ci,
                            multiline: set_ml,
                            dotall: set_dotall,
                            inner: Box::new(inner),
                        })
                    } else {
                        Ok(inner)
                    };
                }
                return Err("unsupported '(?' regex extension".into());
            }
            let inner = parse_regex_alt(chars, pos, true, depth + 1)?;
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
    flags: RegexFlags,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > MAX_REGEX_STEPS {
        return Vec::new();
    }

    match node {
        RegexAst::Empty => vec![idx],
        RegexAst::AnchorStart => {
            if idx == 0 || (flags.multiline && idx > 0 && chars[idx - 1] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnchorEnd => {
            if idx == chars.len() || (flags.multiline && idx < chars.len() && chars[idx] == '\n') {
                vec![idx]
            } else {
                Vec::new()
            }
        }
        RegexAst::AnyChar => {
            if idx < chars.len() && (flags.dotall || chars[idx] != '\n') {
                vec![idx + 1]
            } else {
                Vec::new()
            }
        }
        RegexAst::Literal(expected) => {
            if idx < chars.len() && chars_match(chars[idx], *expected, flags.ci) {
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
                if flags.ci {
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
        RegexAst::ScopedFlags {
            ci,
            multiline,
            dotall,
            inner,
        } => {
            let scoped = RegexFlags {
                ci: ci.unwrap_or(flags.ci),
                multiline: multiline.unwrap_or(flags.multiline),
                dotall: dotall.unwrap_or(flags.dotall),
            };
            eval_regex_node(inner, chars, idx, scoped, steps)
        }
        RegexAst::Seq(items) => {
            let mut positions = vec![idx];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for np in eval_regex_node(item, chars, p, flags, steps) {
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
                for np in eval_regex_node(br, chars, idx, flags, steps) {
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
                    for np in eval_regex_node(inner, chars, p, flags, steps) {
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

/// Zero-spawn `/proc/<pid>/{stat,status,cmdline,fd}` top CPU & RSS process sampler
/// with `(start_time_ticks, cpu_ticks)` PID-reuse protection and reusable scratch buffers.
pub struct ProcessSampler {
    prev_proc_ticks: HashMap<i32, (u64, u64)>,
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

    /// Sample ALL live processes directly from `/proc`, sorted by `cpu_percent DESC`,
    /// then `rss_kib DESC`, then `pid ASC`.
    pub fn sample_all_processes(&mut self) -> Vec<ProcessEntry> {
        let mut entries = self.collect_all_processes();
        entries.sort_unstable_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.rss_kib.cmp(&a.rss_kib))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        entries
    }

    /// Sample live processes directly from `/proc`, returning `(top_by_cpu, top_by_rss)`.
    pub fn sample_top_processes(&mut self, limit: usize) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
        let mut entries = self.collect_all_processes();

        let mut cpu_order: Vec<usize> = (0..entries.len()).collect();
        cpu_order.sort_unstable_by(|&a, &b| {
            entries[b]
                .cpu_percent
                .partial_cmp(&entries[a].cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| entries[b].rss_kib.cmp(&entries[a].rss_kib))
        });
        let by_cpu: Vec<ProcessEntry> = cpu_order
            .into_iter()
            .take(limit)
            .map(|idx| entries[idx].clone())
            .collect();

        entries.sort_unstable_by(|a, b| b.rss_kib.cmp(&a.rss_kib).then_with(|| a.pid.cmp(&b.pid)));
        entries.truncate(limit);

        (by_cpu, entries)
    }

    fn collect_all_processes(&mut self) -> Vec<ProcessEntry> {
        // SAFETY: `getuid()` is thread-safe and infallible.
        let current_uid = unsafe { libc::getuid() };
        let now = Instant::now();
        let dt_secs = self
            .prev_sampled_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        let mut next_ticks = HashMap::with_capacity(self.prev_proc_ticks.len().max(64));
        let mut entries = Vec::with_capacity(256);
        let mut stat_buf = String::with_capacity(512);
        let mut status_buf = String::with_capacity(1536);
        let mut cmd_buf = Vec::with_capacity(512);
        let mut scratch_path = PathBuf::with_capacity(64);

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

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("stat");
                let Some((comm, proc_ticks, start_ticks)) =
                    read_proc_stat_with_buf(&scratch_path, &mut stat_buf)
                else {
                    continue;
                };

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("status");
                let Some((uid, rss_kib)) =
                    read_proc_status_with_buf(&scratch_path, &mut status_buf)
                else {
                    continue;
                };

                next_ticks.insert(pid, (start_ticks, proc_ticks));
                let cpu_percent = if dt_secs >= 0.02
                    && let Some(&(prev_start, prev_t)) = self.prev_proc_ticks.get(&pid)
                    && prev_start == start_ticks
                    && proc_ticks >= prev_t
                {
                    let delta_cpu_secs = ((proc_ticks - prev_t) as f64) / self.clk_tck;
                    ((delta_cpu_secs / dt_secs) * 100.0) as f32
                } else {
                    0.0
                };

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("cmdline");
                let cmdline = read_proc_cmdline_with_buf(&scratch_path, &mut cmd_buf)
                    .unwrap_or_else(|| comm.clone());

                let uses_drm_gpu = if uid == current_uid {
                    scratch_path.clear();
                    scratch_path.push(&proc_dir);
                    scratch_path.push("fd");
                    check_proc_uses_drm(&scratch_path)
                } else {
                    false
                };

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
        entries
    }
}

fn read_proc_stat_with_buf(stat_path: &Path, buf: &mut String) -> Option<(String, u64, u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(stat_path).ok()?.read_to_string(buf).ok()?;
    parse_proc_stat_fields(buf)
}

fn parse_proc_stat_fields(raw: &str) -> Option<(String, u64, u64)> {
    let open = raw.find('(')?;
    let (comm_and_before, after_paren) = raw.rsplit_once(") ")?;
    let comm = comm_and_before[open + 1..].to_string();
    let mut fields = after_paren.split_whitespace();
    // Fields after `) `: 0=state, ..., 11=utime (14), 12=stime (15), ..., 19=starttime (22)
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    let starttime: u64 = fields.nth(6)?.parse().ok()?;
    Some((comm, utime.saturating_add(stime), starttime))
}

fn read_proc_status_with_buf(status_path: &Path, buf: &mut String) -> Option<(u32, u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(status_path).ok()?.read_to_string(buf).ok()?;
    let mut uid = None;
    let mut rss_kib = 0_u64;
    let mut saw_rss = false;
    for line in buf.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next()?.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            saw_rss = true;
        }
        if uid.is_some() && saw_rss {
            break;
        }
    }
    Some((uid?, rss_kib))
}

fn read_proc_status_uid_and_rss(proc_dir: &Path) -> Option<(u32, u64)> {
    let mut buf = String::with_capacity(1024);
    read_proc_status_with_buf(&proc_dir.join("status"), &mut buf)
}

fn read_proc_cmdline_with_buf(cmdline_path: &Path, buf: &mut Vec<u8>) -> Option<String> {
    use std::io::Read;

    buf.clear();
    fs::File::open(cmdline_path)
        .ok()?
        .take(4096)
        .read_to_end(buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    let parts: Vec<String> = buf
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

/// Classification of a Linux logical CPU thread in hybrid and/or SMT architectures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuCoreClass {
    /// Primary hardware thread on a Performance core (or primary physical core on homogeneous CPUs).
    Performance,
    /// Primary hardware thread on an Efficiency / Low-Power Efficiency core.
    Efficiency,
    /// Secondary Hyper-Threading / SMT sibling thread (`cpu_id != min(thread_siblings_list)`).
    HyperThread,
}

/// Metadata for a single logical Linux CPU thread discovered from sysfs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalCpuInfo {
    pub cpu_id: u32,
    pub physical_core_id: u32,
    pub sibling_primary_cpu: u32,
    pub class: CpuCoreClass,
    pub parent_is_efficiency: bool,
    pub max_freq_khz: Option<u32>,
    pub online: bool,
}

/// Complete host CPU topology categorized into P-Cores, E-Cores, and Hyper-Threading (SMT) threads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTopologyInfo {
    pub model_name: String,
    pub cpus: Vec<LogicalCpuInfo>,
    pub p_core_ids: Vec<u32>,
    pub e_core_ids: Vec<u32>,
    pub ht_thread_ids: Vec<u32>,
    pub all_online_ids: Vec<u32>,
    pub is_hybrid: bool,
    pub has_smt: bool,
}

impl CpuTopologyInfo {
    /// All online primary physical threads (P-Cores + E-Cores, excluding SMT/HT siblings).
    pub fn physical_core_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .p_core_ids
            .iter()
            .chain(self.e_core_ids.iter())
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// All online P-Core primary threads plus any Hyper-Threading siblings belonging to P-Cores.
    pub fn p_cores_with_ht_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .cpus
            .iter()
            .filter(|c| {
                c.online
                    && (c.class == CpuCoreClass::Performance
                        || (c.class == CpuCoreClass::HyperThread && !c.parent_is_efficiency))
            })
            .map(|c| c.cpu_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// Parse a Linux kernel cpulist string (e.g. `"0-7,12,14-15"`) into sorted unique CPU IDs.
pub fn parse_linux_cpulist(spec: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in spec.trim().split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                && start <= end
                && end.saturating_sub(start) <= 4096
            {
                for id in start..=end {
                    out.push(id);
                }
            }
        } else if let Ok(single) = p.parse::<u32>() {
            out.push(single);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Format CPU IDs into compact Linux cpulist notation (e.g. `&[0,1,2,3,8,9]` -> `"0-3,8-9"`).
pub fn format_linux_cpulist(cpus: &[u32]) -> String {
    if cpus.is_empty() {
        return String::new();
    }
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut ranges: Vec<String> = Vec::new();
    let mut start = sorted[0];
    let mut prev = sorted[0];
    for &id in &sorted[1..] {
        if id == prev.saturating_add(1) {
            prev = id;
        } else {
            if start == prev {
                ranges.push(start.to_string());
            } else {
                ranges.push(format!("{start}-{prev}"));
            }
            start = id;
            prev = id;
        }
    }
    if start == prev {
        ranges.push(start.to_string());
    } else {
        ranges.push(format!("{start}-{prev}"));
    }
    ranges.join(",")
}

/// Raw sysfs snapshot for one logical CPU passed to [`classify_cpu_topology_entries`].
#[derive(Debug, Clone)]
pub struct RawCpuTopologySample {
    pub cpu_id: u32,
    pub physical_core_id: u32,
    pub thread_siblings: Vec<u32>,
    pub max_freq_khz: Option<u32>,
    pub online: bool,
}

/// Pure deterministic classifier turning raw sysfs CPU samples + optional Intel hybrid PMU masks
/// (`cpu_core/cpus` & `cpu_atom/cpus`) into a [`CpuTopologyInfo`].
pub fn classify_cpu_topology_entries(
    model_name: String,
    mut samples: Vec<RawCpuTopologySample>,
    pmu_p_cpus: &[u32],
    pmu_e_cpus: &[u32],
) -> CpuTopologyInfo {
    samples.sort_unstable_by_key(|s| s.cpu_id);

    let pmu_p_set: HashSet<u32> = pmu_p_cpus.iter().copied().collect();
    let pmu_e_set: HashSet<u32> = pmu_e_cpus.iter().copied().collect();
    let has_pmu_hybrid = !pmu_p_set.is_empty() && !pmu_e_set.is_empty();

    // Fallback hybrid detection via max frequency spread (>= 200 MHz) when hybrid PMU sysfs is absent
    let freq_cutoff_khz: Option<u32> = if !has_pmu_hybrid {
        let freqs: Vec<u32> = samples
            .iter()
            .filter(|s| s.online)
            .filter_map(|s| s.max_freq_khz)
            .collect();
        match (freqs.iter().copied().max(), freqs.iter().copied().min()) {
            (Some(hi), Some(lo)) if hi.saturating_sub(lo) >= 200_000 => Some(hi.saturating_sub(150_000)),
            _ => None,
        }
    } else {
        None
    };

    let mut cpus = Vec::with_capacity(samples.len());
    let mut p_core_ids = Vec::new();
    let mut e_core_ids = Vec::new();
    let mut ht_thread_ids = Vec::new();
    let mut all_online_ids = Vec::new();

    for s in samples {
        let mut sibs = s.thread_siblings;
        if sibs.is_empty() {
            sibs.push(s.cpu_id);
        } else {
            sibs.sort_unstable();
            sibs.dedup();
        }
        let primary_sib = sibs[0];
        let is_smt_sibling = sibs.len() >= 2 && s.cpu_id != primary_sib;

        let is_eff = if has_pmu_hybrid {
            pmu_e_set.contains(&s.cpu_id)
                || (is_smt_sibling && pmu_e_set.contains(&primary_sib))
        } else if !pmu_e_set.is_empty() {
            pmu_e_set.contains(&s.cpu_id)
        } else if let Some(cutoff) = freq_cutoff_khz {
            s.max_freq_khz.is_some_and(|f| f < cutoff)
        } else {
            false
        };

        let class = if is_smt_sibling {
            CpuCoreClass::HyperThread
        } else if is_eff {
            CpuCoreClass::Efficiency
        } else {
            CpuCoreClass::Performance
        };

        if s.online {
            all_online_ids.push(s.cpu_id);
            match class {
                CpuCoreClass::Performance => p_core_ids.push(s.cpu_id),
                CpuCoreClass::Efficiency => e_core_ids.push(s.cpu_id),
                CpuCoreClass::HyperThread => ht_thread_ids.push(s.cpu_id),
            }
        }

        cpus.push(LogicalCpuInfo {
            cpu_id: s.cpu_id,
            physical_core_id: s.physical_core_id,
            sibling_primary_cpu: primary_sib,
            class,
            parent_is_efficiency: is_eff,
            max_freq_khz: s.max_freq_khz,
            online: s.online,
        });
    }

    let is_hybrid = !p_core_ids.is_empty() && !e_core_ids.is_empty();
    let has_smt = !ht_thread_ids.is_empty();

    CpuTopologyInfo {
        model_name,
        cpus,
        p_core_ids,
        e_core_ids,
        ht_thread_ids,
        all_online_ids,
        is_hybrid,
        has_smt,
    }
}

/// Zero-spawn Linux sysfs detector for host CPU P-Cores, E-Cores, and Hyper-Threading (SMT) threads.
pub fn detect_cpu_topology() -> CpuTopologyInfo {
    let model_name = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|raw| {
            raw.lines().find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("model name") {
                    let val = v.trim();
                    (!val.is_empty()).then(|| val.to_string())
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| "Linux CPU".to_string());

    let pmu_p = fs::read_to_string("/sys/devices/cpu_core/cpus")
        .map(|s| parse_linux_cpulist(&s))
        .unwrap_or_default();
    let mut pmu_e = fs::read_to_string("/sys/devices/cpu_atom/cpus")
        .map(|s| parse_linux_cpulist(&s))
        .unwrap_or_default();
    if let Ok(lp) = fs::read_to_string("/sys/devices/cpu_lowpower/cpus") {
        pmu_e.extend(parse_linux_cpulist(&lp));
        pmu_e.sort_unstable();
        pmu_e.dedup();
    }

    let mut samples = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(id_str) = name_str.strip_prefix("cpu") else {
                continue;
            };
            if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(cpu_id) = id_str.parse::<u32>() else {
                continue;
            };
            let dir = entry.path();
            let online = fs::read_to_string(dir.join("online"))
                .map(|s| s.trim() != "0")
                .unwrap_or(true);
            let physical_core_id = fs::read_to_string(dir.join("topology/core_id"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(cpu_id);
            let thread_siblings = fs::read_to_string(dir.join("topology/thread_siblings_list"))
                .or_else(|_| fs::read_to_string(dir.join("topology/core_cpus_list")))
                .map(|s| parse_linux_cpulist(&s))
                .unwrap_or_else(|_| vec![cpu_id]);
            let max_freq_khz = fs::read_to_string(dir.join("cpufreq/cpuinfo_max_freq"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());

            samples.push(RawCpuTopologySample {
                cpu_id,
                physical_core_id,
                thread_siblings,
                max_freq_khz,
                online,
            });
        }
    }

    classify_cpu_topology_entries(model_name, samples, &pmu_p, &pmu_e)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CpuAffinityJsonRecord {
    cpus: Vec<u32>,
    updated_at_ms: u64,
}

/// Load per-application CPU core affinity rules (`desktop_id -> sorted logical CPU IDs`)
/// from `cpu_affinity_prefs.json`.
pub fn load_cpu_affinity_prefs(state_dir: &Path) -> HashMap<String, Vec<u32>> {
    let path = state_dir.join("cpu_affinity_prefs.json");
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, CpuAffinityJsonRecord>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(raw.len());
    for (desktop_id, rec) in raw {
        let mut cpus = rec.cpus;
        cpus.sort_unstable();
        cpus.dedup();
        if !cpus.is_empty() {
            map.insert(desktop_id, cpus);
        }
    }
    map
}

/// Update or remove (`cpus = None` or empty) a per-application CPU core binding rule
/// in `cpu_affinity_prefs.json`.
pub fn set_cpu_affinity_pref(
    state_dir: &Path,
    desktop_id: &str,
    cpus: Option<&[u32]>,
) -> Result<(), SystemOpsError> {
    let mut current = load_cpu_affinity_prefs(state_dir);
    match cpus {
        Some(list) if !list.is_empty() => {
            let mut clean = list.to_vec();
            clean.sort_unstable();
            clean.dedup();
            if clean.iter().any(|&id| (id as usize) >= libc::CPU_SETSIZE as usize) {
                return Err(SystemOpsError::Validation(
                    "CPU ID exceeds libc::CPU_SETSIZE".into(),
                ));
            }
            current.insert(desktop_id.to_string(), clean);
        }
        _ => {
            current.remove(desktop_id);
        }
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, CpuAffinityJsonRecord> = HashMap::with_capacity(current.len());
    for (k, v) in current {
        serialized.insert(
            k,
            CpuAffinityJsonRecord {
                cpus: v,
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_file(&state_dir.join("cpu_affinity_prefs.json"), &bytes, 0o600)?;
    Ok(())
}

/// Build a validated `libc::cpu_set_t` bitmask from logical CPU IDs.
pub fn build_libc_cpu_set(cpus: &[u32]) -> Result<libc::cpu_set_t, SystemOpsError> {
    if cpus.is_empty() {
        return Err(SystemOpsError::Validation(
            "CPU affinity mask must include at least one CPU".into(),
        ));
    }
    // SAFETY: `cpu_set_t` is a plain bitfield struct zero-initialized by `CPU_ZERO`.
    let mut mask: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    unsafe { libc::CPU_ZERO(&mut mask) };
    let mut added = 0_usize;
    for &id in cpus {
        if (id as usize) < libc::CPU_SETSIZE as usize {
            unsafe { libc::CPU_SET(id as usize, &mut mask) };
            added += 1;
        }
    }
    if added == 0 {
        return Err(SystemOpsError::Validation(
            "no valid CPU IDs within libc::CPU_SETSIZE".into(),
        ));
    }
    Ok(mask)
}

fn read_proc_uid(pid: i32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

/// Apply CPU affinity to a running user-owned process and ALL of its threads (`/proc/<pid>/task/*`).
/// Returns the number of threads updated. Refuses processes owned by other UIDs.
pub fn apply_cpu_affinity_to_pid(pid: i32, cpus: &[u32]) -> Result<usize, SystemOpsError> {
    if pid <= 1 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to modify affinity of system PID {pid}"
        )));
    }
    // SAFETY: `geteuid` has no preconditions.
    let my_uid = unsafe { libc::geteuid() };
    let target_uid = read_proc_uid(pid).ok_or_else(|| {
        SystemOpsError::Validation(format!("process {pid} is no longer running"))
    })?;
    if target_uid != my_uid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "PID {pid} belongs to UID {target_uid}, not active user UID {my_uid}"
        )));
    }

    let mask = build_libc_cpu_set(cpus)?;
    let mut tids: Vec<i32> = Vec::new();
    if let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) {
        for e in entries.flatten() {
            if let Ok(tid) = e.file_name().to_string_lossy().parse::<i32>()
                && tid > 1
            {
                tids.push(tid);
            }
        }
    }
    if tids.is_empty() {
        tids.push(pid);
    }

    let mut updated = 0_usize;
    for tid in tids {
        // SAFETY: `mask` is initialized via `CPU_ZERO`/`CPU_SET` with matching `size_of`.
        let rc = unsafe {
            libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &mask)
        };
        if rc == 0 {
            updated += 1;
        }
    }
    Ok(updated)
}

/// Best-effort live CPU affinity update across multiple user-owned PIDs.
/// Returns `(processes_updated, threads_updated)`.
pub fn apply_cpu_affinity_to_pids(pids: &[i32], cpus: &[u32]) -> (usize, usize) {
    let mut procs_ok = 0_usize;
    let mut threads_ok = 0_usize;
    for &pid in pids {
        if let Ok(t_cnt) = apply_cpu_affinity_to_pid(pid, cpus)
            && t_cnt > 0
        {
            procs_ok += 1;
            threads_ok += t_cnt;
        }
    }
    (procs_ok, threads_ok)
}

/// Return `true` if `desktop_id` is the top-level Waydroid container entry (`Waydroid.desktop`).
pub fn is_waydroid_container_desktop_id(desktop_id: &str) -> bool {
    desktop_id.trim().eq_ignore_ascii_case("waydroid.desktop")
}

/// If `desktop_id` is a Waydroid-exported Android sub-app (`waydroid.<android.pkg>.desktop`),
/// return its lowercase Android package identifier (e.g. `"com.bilibili.azurlane"`).
pub fn waydroid_subapp_android_package(desktop_id: &str) -> Option<String> {
    let stem = desktop_id
        .trim()
        .strip_suffix(".desktop")
        .unwrap_or(desktop_id.trim())
        .to_ascii_lowercase();
    let rest = stem.strip_prefix("waydroid.")?;
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Pure helper updating `lxc.cgroup2.cpuset.cpus` inside a Waydroid LXC config string.
pub fn update_waydroid_lxc_cpuset_text(existing: &str, cpulist: &str) -> String {
    let mut lines: Vec<&str> = existing
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("lxc.cgroup2.cpuset.cpus") {
                !rest.trim_start().starts_with('=')
            } else {
                true
            }
        })
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let clean = cpulist.trim();
    if !clean.is_empty() {
        out.push_str(&format!("lxc.cgroup2.cpuset.cpus = {clean}\n"));
    }
    out
}

/// Kernel-verified outcome of updating Waydroid LXC container cgroup v2 `cpuset.cpus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaydroidAffinityOutcome {
    pub effective_cpuset: Option<String>,
    pub container_procs: usize,
    pub lxc_config_updated: bool,
}

/// Read the active kernel-enforced `cpuset.cpus.effective` of the running Waydroid container (if active).
pub fn read_waydroid_effective_cpuset() -> Option<String> {
    fs::read_to_string("/sys/fs/cgroup/lxc.payload.waydroid/cpuset.cpus.effective")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn validate_strict_cpulist(cpus: Option<&[u32]>) -> Result<String, SystemOpsError> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Ok(String::new());
    };
    if list.iter().any(|&id| (id as usize) >= libc::CPU_SETSIZE as usize) {
        return Err(SystemOpsError::Validation(
            "CPU ID exceeds libc::CPU_SETSIZE".into(),
        ));
    }
    let formatted = format_linux_cpulist(list);
    if !formatted
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ',' | '-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid cpulist string: {formatted}"
        )));
    }
    Ok(formatted)
}

const WAYDROID_CPUSET_PKEXEC_SCRIPT: &str = r#"
cpulist="$1"
for cg in /sys/fs/cgroup/lxc.payload.waydroid /sys/fs/cgroup/lxc.monitor.waydroid; do
    if [ -w "$cg/cpuset.cpus" ]; then
        printf '%s\n' "$cpulist" > "$cg/cpuset.cpus"
    fi
done
if [ -z "$cpulist" ]; then
    all_cpus="$(cat /sys/devices/system/cpu/online 2>/dev/null || true)"
    if [ -n "$all_cpus" ] && [ -r /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs ] && command -v taskset >/dev/null 2>&1; then
        while IFS= read -r p; do
            [ -n "$p" ] && taskset -apc "$all_cpus" "$p" >/dev/null 2>&1 || true
        done < /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs
    fi
fi
lxc_cfg="/var/lib/waydroid/lxc/waydroid/config"
if [ -f "$lxc_cfg" ]; then
    tmp="${lxc_cfg}.selandia-tmp.$$"
    grep -v -E '^[[:space:]]*lxc\.cgroup2\.cpuset\.cpus[[:space:]]*=' "$lxc_cfg" > "$tmp" || true
    if [ -n "$cpulist" ]; then
        printf 'lxc.cgroup2.cpuset.cpus = %s\n' "$cpulist" >> "$tmp"
    fi
    chmod 0644 "$tmp"
    mv -f "$tmp" "$lxc_cfg"
fi
if command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files waydroid-container.service >/dev/null 2>&1; then
    systemctl set-property waydroid-container.service "AllowedCPUs=$cpulist" 2>/dev/null || true
fi
"#;

/// Apply CPU core affinity to the ENTIRE Waydroid LXC container via Polkit (`pkexec`):
/// 1. Live-writes `/sys/fs/cgroup/lxc.{payload,monitor}.waydroid/cpuset.cpus` so every running
///    container daemon (`zygote64`, `system_server`, `surfaceflinger`, `composer`) and every
///    Android app inside Waydroid moves immediately onto the target cores (and all future
///    Android apps forked by `zygote` inherit the exact same cpuset!).
/// 2. Persists `lxc.cgroup2.cpuset.cpus = <cpulist>` in `/var/lib/waydroid/lxc/waydroid/config`
///    and updates `waydroid-container.service` `AllowedCPUs=` so the binding survives restarts/reboots.
pub fn apply_waydroid_container_cpu_affinity(
    cpus: Option<&[u32]>,
) -> Result<WaydroidAffinityOutcome, SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged Waydroid cgroup cpuset update".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(cpus)?;
    let output = std::process::Command::new("pkexec")
        .args([
            "/usr/bin/sh",
            "-euc",
            WAYDROID_CPUSET_PKEXEC_SCRIPT,
            "selandia-waydroid-cpuset",
            &cpulist,
        ])
        .stdin(Stdio::null())
        .output()?;

    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled".into(),
            ));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pkexec exited with status {code}")
        } else {
            stderr
        }));
    }

    let effective_cpuset = read_waydroid_effective_cpuset();
    let container_procs = fs::read_to_string("/sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs")
        .map(|raw| raw.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let lxc_config_updated = Path::new("/var/lib/waydroid/lxc/waydroid/config").is_file();

    Ok(WaydroidAffinityOutcome {
        effective_cpuset,
        container_procs,
        lxc_config_updated,
    })
}

const PRIVILEGED_PIDS_TASKSET_SCRIPT: &str = r#"
cpulist="$1"
shift
ok=0
for p in "$@"; do
    if taskset -apc "$cpulist" "$p" >/dev/null 2>&1; then
        ok=$((ok + 1))
    fi
done
printf '%d\n' "$ok"
"#;

/// Apply CPU affinity via Polkit (`pkexec` + `taskset -apc`) to running processes belonging to
/// another UID or holding elevated capabilities (e.g. an individual Android app inside Waydroid).
pub fn apply_privileged_pids_cpu_affinity(
    pids: &[i32],
    cpus: &[u32],
) -> Result<usize, SystemOpsError> {
    let clean_pids: Vec<String> = pids
        .iter()
        .copied()
        .filter(|&p| p > 1)
        .map(|p| p.to_string())
        .collect();
    if clean_pids.is_empty() {
        return Ok(0);
    }
    if !command_in_path("pkexec") || !command_in_path("taskset") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec or taskset is unavailable for privileged PID pinning".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(Some(cpus))?;
    if cpulist.is_empty() {
        return Err(SystemOpsError::Validation("empty CPU list".into()));
    }

    let mut cmd = std::process::Command::new("pkexec");
    cmd.args([
        "/usr/bin/sh",
        "-euc",
        PRIVILEGED_PIDS_TASKSET_SCRIPT,
        "selandia-pin-pids",
        &cpulist,
    ])
    .args(&clean_pids)
    .stdin(Stdio::null());

    let output = cmd.output()?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled".into(),
            ));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(stderr));
    }
    let count = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<usize>()
        .unwrap_or(0);
    Ok(count)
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

/// Resolve the standard XDG MangoHud config file (`$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`).
pub fn default_mangohud_config_path() -> PathBuf {
    if let Some(cfg_home) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(cfg_home).join("MangoHud/MangoHud.conf")
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".config/MangoHud/MangoHud.conf")
    } else {
        PathBuf::from(".config/MangoHud/MangoHud.conf")
    }
}

/// Parse active preset, HUD corner position, and `pci_dev=` from an existing `MangoHud.conf`.
pub fn parse_mangohud_config(raw: &str) -> (MangoHudPreset, MangoHudPosition, Option<String>) {
    let mut header_preset: Option<MangoHudPreset> = None;
    let mut position = MangoHudPosition::TopLeft;
    let mut pci_dev: Option<String> = None;

    let mut has_fps_only = false;
    let mut has_horizontal = false;
    let mut has_full = false;
    let mut has_core_load = false;
    let mut has_io = false;
    let mut has_detailed_markers = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            if header_preset.is_none()
                && let Some(idx) = trimmed.find("preset=")
            {
                let rest = &trimmed[idx + "preset=".len()..];
                let slug = rest
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                header_preset = MangoHudPreset::from_slug(slug);
            }
            continue;
        }

        let (key_raw, val_opt) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (trimmed, None),
        };
        let key = key_raw.to_ascii_lowercase();
        let enabled = val_opt.is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("false"));

        match key.as_str() {
            "position" => {
                if let Some(v) = val_opt
                    && let Some(pos) = MangoHudPosition::from_conf_value(v)
                {
                    position = pos;
                }
            }
            "pci_dev" => {
                if let Some(v) = val_opt
                    && !v.is_empty()
                {
                    pci_dev = Some(v.to_string());
                }
            }
            "fps_only" if enabled => has_fps_only = true,
            "horizontal" if enabled => has_horizontal = true,
            "full" if enabled => has_full = true,
            "core_load" if enabled => has_core_load = true,
            "io_read" | "io_write" if enabled => has_io = true,
            "frame_timing" | "gpu_name" | "engine_version" | "vulkan_driver" if enabled => {
                has_detailed_markers = true;
            }
            _ => {}
        }
    }

    let preset = header_preset.unwrap_or(if has_fps_only {
        MangoHudPreset::Minimal
    } else if has_horizontal {
        MangoHudPreset::Horizontal
    } else if has_full || (has_core_load && has_io) {
        MangoHudPreset::Full
    } else if has_detailed_markers {
        MangoHudPreset::Detailed
    } else {
        MangoHudPreset::Horizontal
    });

    (preset, position, pci_dev)
}

fn is_preserved_mangohud_override_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "fps_limit"
            | "fps_limit_method"
            | "vsync"
            | "gl_vsync"
            | "vulkan_present_mode"
            | "toggle_hud"
            | "toggle_hud_position"
            | "toggle_preset"
            | "toggle_fps_limit"
            | "toggle_logging"
            | "reload_cfg"
            | "upload_log"
            | "reset_fps_metrics"
            | "font_size"
            | "font_scale"
            | "font_file"
            | "font_file_text"
            | "output_folder"
            | "blacklist"
            | "control"
            | "gl_size_query"
            | "gl_bind_framebuffer"
            | "gl_dont_flip"
    )
}

fn extract_preserved_mangohud_overrides(raw: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let key = trimmed
            .split_once('=')
            .map_or(trimmed, |(k, _)| k)
            .trim()
            .to_ascii_lowercase();
        if is_preserved_mangohud_override_key(&key) && seen.insert(key) {
            kept.push(trimmed.to_string());
        }
    }
    kept
}

/// Render a clean, valid MangoHud 0.8+ configuration string for `preset` and `position`,
/// preserving any non-style timing/hotkey/font user directives found in `existing_raw`.
pub fn render_mangohud_config(
    preset: MangoHudPreset,
    position: MangoHudPosition,
    pci_dev: Option<&str>,
    existing_raw: Option<&str>,
) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(64);
    lines.push(format!(
        "# Managed by Selandia Studio (preset={}; Display Style Only — timing left to game/Steam/Lutris)",
        preset.as_slug()
    ));

    let clean_pci = pci_dev
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.')));

    match preset {
        MangoHudPreset::Minimal => {
            lines.extend(
                [
                    "legacy_layout=0",
                    "fps_only",
                    "fps",
                    "cpu_stats=0",
                    "gpu_stats=0",
                    "frametime=0",
                    "background_alpha=0",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
        }
        MangoHudPreset::Horizontal => {
            lines.extend(
                [
                    "horizontal",
                    "horizontal_stretch=0",
                    "fps",
                    "frametime=1",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_core_clock",
                    "gpu_power",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "vram",
                    "ram",
                    "background_alpha=0",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
        MangoHudPreset::Detailed => {
            lines.extend(
                [
                    "fps",
                    "fps_metrics=avg,0.01",
                    "frametime",
                    "frame_timing",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_core_clock",
                    "gpu_mem_clock",
                    "gpu_power",
                    "gpu_fan",
                    "gpu_name",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "cpu_power",
                    "cpu_mhz",
                    "vram",
                    "ram",
                    "swap",
                    "throttling_status",
                    "engine_version",
                    "vulkan_driver",
                    "wine",
                    "gamemode",
                    "resolution",
                    "background_alpha=0.45",
                    "round_corners=8",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
        MangoHudPreset::Full => {
            lines.extend(
                [
                    "full",
                    "fps",
                    "fps_metrics=avg,0.01,0.001",
                    "frametime",
                    "frame_timing",
                    "frame_timing_detailed",
                    "histogram",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_junction_temp",
                    "gpu_core_clock",
                    "gpu_mem_clock",
                    "gpu_mem_temp",
                    "gpu_power",
                    "gpu_power_limit",
                    "gpu_fan",
                    "gpu_name",
                    "gpu_efficiency",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "cpu_power",
                    "cpu_mhz",
                    "cpu_efficiency",
                    "core_load",
                    "core_bars",
                    "core_type",
                    "vram",
                    "ram",
                    "swap",
                    "procmem",
                    "proc_vram",
                    "io_read",
                    "io_write",
                    "network",
                    "throttling_status",
                    "throttling_status_graph",
                    "engine_version",
                    "vulkan_driver",
                    "wine",
                    "winesync",
                    "gamemode",
                    "vkbasalt",
                    "present_mode",
                    "resolution",
                    "display_server",
                    "arch",
                    "time",
                    "version",
                    "background_alpha=0.55",
                    "round_corners=8",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
    }

    lines.push(format!("position={}", position.as_conf_value()));

    if let Some(existing) = existing_raw {
        let overrides = extract_preserved_mangohud_overrides(existing);
        if !overrides.is_empty() {
            lines.push(String::new());
            lines.push("# Preserved custom user overrides".to_string());
            lines.extend(overrides);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Probe MangoHud installation and read active preset from a specific config path.
pub fn probe_mangohud_status_at(path: &Path) -> MangoHudStatus {
    let installed = command_in_path("mangohud");
    let raw = fs::read_to_string(path).ok();
    let config_exists = raw.is_some();
    let (active_preset, position, pci_dev) = raw
        .as_deref()
        .map(parse_mangohud_config)
        .unwrap_or((MangoHudPreset::Horizontal, MangoHudPosition::TopLeft, None));

    MangoHudStatus {
        installed,
        config_path: path.to_path_buf(),
        config_exists,
        active_preset,
        position,
        pci_dev,
    }
}

/// Probe MangoHud installation and active preset at `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
pub fn probe_mangohud_status() -> MangoHudStatus {
    probe_mangohud_status_at(&default_mangohud_config_path())
}

/// Atomically apply one of the 4 MangoHud presets and corner position to `path`.
/// Preserves existing `pci_dev=` (or auto-detects primary GPU PCI BDF) and any custom
/// timing/hotkey/font directives.
pub fn apply_mangohud_preset_at(
    path: &Path,
    preset: MangoHudPreset,
    position: MangoHudPosition,
    preferred_pci_dev: Option<&str>,
) -> Result<MangoHudStatus, SystemOpsError> {
    let existing_raw = fs::read_to_string(path).ok();
    let existing_pci = existing_raw
        .as_deref()
        .and_then(|raw| parse_mangohud_config(raw).2);

    let resolved_pci = preferred_pci_dev
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(existing_pci)
        .or_else(|| discover_gpus().into_iter().next().map(|g| g.pci_bdf));

    let rendered = render_mangohud_config(
        preset,
        position,
        resolved_pci.as_deref(),
        existing_raw.as_deref(),
    );
    atomic_write_file(path, rendered.as_bytes(), 0o644)?;

    Ok(MangoHudStatus {
        installed: command_in_path("mangohud"),
        config_path: path.to_path_buf(),
        config_exists: true,
        active_preset: preset,
        position,
        pci_dev: resolved_pci,
    })
}

/// Atomically apply a MangoHud preset to `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
pub fn apply_mangohud_preset(
    preset: MangoHudPreset,
    position: MangoHudPosition,
    preferred_pci_dev: Option<&str>,
) -> Result<MangoHudStatus, SystemOpsError> {
    apply_mangohud_preset_at(
        &default_mangohud_config_path(),
        preset,
        position,
        preferred_pci_dev,
    )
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
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(4),
        cmd.args(["is-active", unit])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output(),
    )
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

/// Decode Linux `/proc/mounts` octal escape sequences (`\040` space, `\011` tab, `\012` newline, `\134` `\`).
pub fn unescape_proc_mounts_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            let val = ((bytes[i + 1] - b'0') << 6)
                | ((bytes[i + 2] - b'0') << 3)
                | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Probe filesystem mounts (`statvfs`), NVMe thermals, and removable USB/NVMe drives (`lsblk -J -b`) concurrently.
pub async fn probe_storage_overview() -> StorageOverview {
    let sys_fut = tokio::task::spawn_blocking(|| {
        let mut mounts = Vec::new();
        let mut seen_mps = HashSet::new();
        if let Ok(proc_mounts) = fs::read_to_string("/proc/mounts") {
            for line in proc_mounts.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 3 {
                    continue;
                }
                let dev = unescape_proc_mounts_field(parts[0]);
                let mp = unescape_proc_mounts_field(parts[1]);
                let fstype = parts[2];
                if !dev.starts_with("/dev/")
                    || matches!(fstype, "squashfs" | "tmpfs" | "devtmpfs" | "overlay")
                {
                    continue;
                }
                let mp_path = PathBuf::from(&mp);
                if seen_mps.insert(mp_path.clone())
                    && let Ok(stat) = sample_disk_statvfs(&mp_path)
                {
                    mounts.push(stat);
                }
            }
        }
        let nvme_thermals = sample_nvme_thermals_only();
        (mounts, nvme_thermals)
    });

    let lsblk_fut = async {
        let mut removable_drives = Vec::new();
        if command_in_path("lsblk")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(3),
                Command::new("lsblk")
                    .args([
                        "-J",
                        "-b",
                        "-o",
                        "PATH,LABEL,FSTYPE,SIZE,MOUNTPOINT,RM,HOTPLUG,TYPE",
                    ])
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
            && let Ok(val) = serde_json::from_slice::<Value>(&out.stdout)
            && let Some(devs) = val.get("blockdevices").and_then(Value::as_array)
        {
            collect_lsblk_removable(devs, &mut removable_drives);
        }
        removable_drives
    };

    let (sys_res, removable_drives) = tokio::join!(sys_fut, lsblk_fut);
    let (mounts, nvme_thermals) = sys_res.unwrap_or_default();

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
    if let Ok(mounts) = tokio::fs::read_to_string("/proc/mounts").await {
        for line in mounts.lines() {
            let mut parts = line.split_whitespace();
            let dev = unescape_proc_mounts_field(parts.next().unwrap_or(""));
            let mp = unescape_proc_mounts_field(parts.next().unwrap_or(""));
            if dev == block_dev && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp.as_str()) {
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
pub struct InstalledPackageInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub installed_size_bytes: u64,
    pub explicit: bool,
    pub foreign: bool,
    pub orphan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchPackageReport {
    pub installed_count: usize,
    pub orphan_packages: Vec<String>,
    pub pacman_cache_bytes: u64,
    pub pending_repo_updates: Vec<String>,
    pub aur_helper: Option<String>,
    pub optional_tools: Vec<OptionalToolInfo>,
    #[serde(default)]
    pub installed_packages: Vec<InstalledPackageInfo>,
}

/// Parse a single `/var/lib/pacman/local/<pkg>/desc` file cleanly without spawning `pacman`.
pub fn parse_pacman_desc_entry(
    raw: &str,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Option<InstalledPackageInfo> {
    let mut name = String::new();
    let mut version = String::new();
    let mut description = String::new();
    let mut installed_size_bytes = 0_u64;
    let mut explicit = true;

    let mut current_section: Option<&str> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current_section = None;
            continue;
        }
        if trimmed.starts_with('%') && trimmed.ends_with('%') {
            current_section = Some(trimmed);
            continue;
        }
        match current_section {
            Some("%NAME%") if name.is_empty() => name = trimmed.to_string(),
            Some("%VERSION%") if version.is_empty() => version = trimmed.to_string(),
            Some("%DESC%") if description.is_empty() => description = trimmed.to_string(),
            Some("%SIZE%") => {
                if let Ok(sz) = trimmed.parse::<u64>() {
                    installed_size_bytes = sz;
                }
            }
            Some("%REASON%") if trimmed == "1" => {
                explicit = false;
            }
            _ => {}
        }
    }
    if name.is_empty() {
        return None;
    }
    let is_foreign = foreign.contains(&name);
    let is_orphan = orphans.contains(&name);
    Some(InstalledPackageInfo {
        name,
        version,
        description,
        installed_size_bytes,
        explicit,
        foreign: is_foreign,
        orphan: is_orphan,
    })
}

fn scan_installed_pacman_packages(
    local_db_root: &Path,
    foreign: &std::collections::HashSet<String>,
    orphans: &std::collections::HashSet<String>,
) -> Vec<InstalledPackageInfo> {
    let Ok(entries) = fs::read_dir(local_db_root) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(1400);
    for item in entries.flatten() {
        if !item.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let desc_path = item.path().join("desc");
        if let Ok(raw) = fs::read_to_string(&desc_path)
            && let Some(pkg) = parse_pacman_desc_entry(&raw, foreign, orphans)
        {
            out.push(pkg);
        }
    }
    out.sort_unstable_by(|a, b| {
        b.explicit
            .cmp(&a.explicit)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Detect optional desktop tools (`btop`, `nvtop`, `yazi`, `zed`, `lazygit`, `doggo`, `scx-scheds`,
/// `gpu-screen-recorder`, `tesseract`, `tesseract-data-chi_sim`) read-only without modifying system state.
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
            package_name: "yazi".to_string(),
            binary_or_asset: "yazi".to_string(),
            installed: command_in_path("yazi"),
            is_aur: false,
            label_zh: "极速终端文件管理器".to_string(),
            label_en: "Fast Terminal File Manager".to_string(),
        },
        OptionalToolInfo {
            package_name: "zed".to_string(),
            binary_or_asset: "zeditor".to_string(),
            installed: command_in_path("zeditor") || command_in_path("zed"),
            is_aur: false,
            label_zh: "GPU 加速原生代码编辑器".to_string(),
            label_en: "GPU-Accelerated Code Editor".to_string(),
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
            package_name: "nvtop".to_string(),
            binary_or_asset: "nvtop".to_string(),
            installed: command_in_path("nvtop"),
            is_aur: false,
            label_zh: "统一显卡进程与显存监控".to_string(),
            label_en: "Unified GPU Process Monitor".to_string(),
        },
        OptionalToolInfo {
            package_name: "lazygit".to_string(),
            binary_or_asset: "lazygit".to_string(),
            installed: command_in_path("lazygit"),
            is_aur: false,
            label_zh: "终端交互式代码仓库工作台".to_string(),
            label_en: "Interactive Terminal Git UI".to_string(),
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
            package_name: "doggo".to_string(),
            binary_or_asset: "doggo".to_string(),
            installed: command_in_path("doggo"),
            is_aur: false,
            label_zh: "现代彩色 DNS 诊断客户端".to_string(),
            label_en: "Modern DNS Lookup Client".to_string(),
        },
    ]
}

fn validate_arch_package_list(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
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
    Ok(clean_pkgs)
}

fn resolve_terminal_exec_prefix() -> (&'static str, &'static str) {
    if command_in_path("alacritty") {
        ("alacritty", "-e")
    } else if command_in_path("kitty") {
        ("kitty", "--")
    } else if command_in_path("foot") {
        ("foot", "--")
    } else {
        ("alacritty", "-e")
    }
}

/// Build an interactive user-terminal installation argv (`alacritty -e sudo pacman -S --needed ...`
/// or `alacritty -e paru -S --needed ...`).
/// Strictly refuses `pacman -Sy` partial upgrades and never executes `sudo` silently in the background!
pub fn build_terminal_install_command(
    packages: &[&str],
    use_aur_helper: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let (term, flag) = resolve_terminal_exec_prefix();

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

/// Build an interactive user-terminal uninstallation argv (`alacritty -e sudo pacman -Rn -- ...`).
/// Strictly uses `-Rn` (never blind `-Rns`) and always requires interactive user confirmation in terminal.
pub fn build_terminal_uninstall_command(packages: &[&str]) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_list(packages)?;
    let (term, flag) = resolve_terminal_exec_prefix();
    let mut argv = vec![
        term.to_string(),
        flag.to_string(),
        "sudo".to_string(),
        "pacman".to_string(),
        "-Rn".to_string(),
        "--".to_string(),
    ];
    argv.extend(clean_pkgs);
    Ok(argv)
}

/// Read-only Arch Linux package inventory (`/var/lib/pacman/local/*/desc`, `pacman -Qmq`, `pacman -Qtdq`,
/// `checkupdates`) executed concurrently with bounded timeouts.
pub async fn probe_arch_packages(run_checkupdates: bool) -> ArchPackageReport {
    let orphan_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qtdq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };

    let foreign_fut = async {
        if command_in_path("pacman")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(4),
                Command::new("pacman")
                    .arg("-Qmq")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
            .await
            && out.status.success()
        {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<std::collections::HashSet<_>>()
        } else {
            std::collections::HashSet::new()
        }
    };

    let updates_fut = async {
        if run_checkupdates
            && command_in_path("checkupdates")
            && let Ok(Ok(out)) = tokio::time::timeout(
                Duration::from_secs(10),
                Command::new("checkupdates")
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .output(),
            )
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
        }
    };

    let (orphan_packages, foreign_set, pending_repo_updates) =
        tokio::join!(orphan_fut, foreign_fut, updates_fut);

    let orphan_set: std::collections::HashSet<String> = orphan_packages.iter().cloned().collect();
    let local_res = tokio::task::spawn_blocking(move || {
        let installed_packages = scan_installed_pacman_packages(
            Path::new("/var/lib/pacman/local"),
            &foreign_set,
            &orphan_set,
        );
        let installed_count = installed_packages.len();
        let (pacman_cache_bytes, _) = measure_dir_non_symlink(Path::new("/var/cache/pacman/pkg"));
        let aur_helper = if command_in_path("paru") {
            Some("paru".to_string())
        } else if command_in_path("yay") {
            Some("yay".to_string())
        } else {
            None
        };
        let optional_tools = detect_optional_tools();
        (
            installed_count,
            pacman_cache_bytes,
            aur_helper,
            optional_tools,
            installed_packages,
        )
    })
    .await;

    let (installed_count, pacman_cache_bytes, aur_helper, optional_tools, installed_packages) =
        local_res.unwrap_or_default();

    ArchPackageReport {
        installed_count,
        orphan_packages,
        pacman_cache_bytes,
        pending_repo_updates,
        aur_helper,
        optional_tools,
        installed_packages,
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
const MAX_CONFIG_FILE_BYTES: usize = 512 * 1024;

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
    PlainText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCatalogEntry {
    pub id: String,
    pub category: ConfigCategory,
    pub syntax: ConfigSyntaxKind,
    pub path: PathBuf,
    pub read_only: bool,
    #[serde(default)]
    pub requires_polkit: bool,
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
        const MAX_DIFF_FALLBACK_LINES: usize = 2_000;
        let cap_a = a.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &a[..cap_a] {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        if a.len() > cap_a {
            out.push_str(&format!("-... ({} more removed lines truncated)\n", a.len() - cap_a));
        }
        let cap_b = b.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &b[..cap_b] {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        if b.len() > cap_b {
            out.push_str(&format!("+... ({} more added lines truncated)\n", b.len() - cap_b));
        }
    }

    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}

pub(crate) struct StagedPolkitFile {
    stage_dir: PathBuf,
    pub(crate) file_path: PathBuf,
}

impl Drop for StagedPolkitFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.stage_dir);
    }
}

pub(crate) fn write_staged_polkit_file(content: &[u8]) -> Result<StagedPolkitFile, SystemOpsError> {
    static POLKIT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(env::temp_dir);
    let pid = std::process::id();
    let ts_ms = current_unix_ms();

    for _ in 0..32 {
        let seq = POLKIT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_dir = base.join(format!("selandia-polkit-stage-{pid}-{ts_ms}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&stage_dir) {
            Ok(()) => {
                let file_path = stage_dir.join("payload.conf");
                let mut f = match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&file_path)
                {
                    Ok(file) => file,
                    Err(e) => {
                        let _ = fs::remove_dir_all(&stage_dir);
                        return Err(SystemOpsError::Io(e));
                    }
                };
                if let Err(e) = f.write_all(content).and_then(|()| f.sync_all()) {
                    let _ = fs::remove_dir_all(&stage_dir);
                    return Err(SystemOpsError::Io(e));
                }
                return Ok(StagedPolkitFile {
                    stage_dir,
                    file_path,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }
    Err(SystemOpsError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique Polkit staging dir attempts",
    )))
}

pub(crate) fn create_config_backup_bytes(
    backups_root: &Path,
    spec_id: &str,
    old_bytes: &[u8],
) -> Result<ConfigBackupMeta, SystemOpsError> {
    let spec_dir = backups_root.join(sanitize_backup_dir_name(spec_id));
    fs::create_dir_all(&spec_dir)?;
    let mut backup_ts = current_unix_ms();
    while spec_dir.join(format!("{backup_ts}.bak")).exists() {
        backup_ts = backup_ts.saturating_add(1);
    }
    let backup_id = format!("{backup_ts}.bak");
    let backup_path = spec_dir.join(&backup_id);
    atomic_write_file(&backup_path, old_bytes, 0o600)?;
    prune_old_backups(&spec_dir, MAX_CONFIG_BACKUPS_PER_SPEC);
    Ok(ConfigBackupMeta {
        backup_id,
        spec_id: spec_id.to_string(),
        created_at_ms: backup_ts,
        backup_path,
        byte_len: old_bytes.len() as u64,
    })
}

pub(crate) async fn run_pkexec_args(args: &[String]) -> Result<(), SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged system configuration update".into(),
        ));
    }
    let output = Command::new("pkexec")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err(SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled".into(),
            ));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(if stderr.is_empty() {
            format!("pkexec exited with status {code}")
        } else {
            stderr
        }));
    }
    Ok(())
}

pub(crate) fn is_sensitive_etc_path(path: &Path) -> bool {
    let sensitive_names = [
        "shadow",
        "shadow-",
        "gshadow",
        "gshadow-",
        "passwd",
        "passwd-",
        "group",
        "group-",
        "sudoers",
        "master.passwd",
        "crypttab",
        "subuid",
        "subgid",
    ];
    for comp in path.components() {
        let s = comp.as_os_str().to_string_lossy().to_ascii_lowercase();
        if s == "sudoers.d" || s == "polkit-1" || sensitive_names.contains(&s.as_str()) {
            return true;
        }
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if sensitive_names.contains(&lower.as_str())
            || lower.starts_with("ssh_host_")
            || lower.starts_with("id_rsa")
            || lower.starts_with("id_ed25519")
            || lower.ends_with(".key")
            || lower.ends_with(".pem")
            || lower.contains("wpa_supplicant")
        {
            return true;
        }
    }
    false
}

fn is_safe_etc_dropin_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

fn has_parent_dir_traversal(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

pub(crate) fn validate_staged_polkit_file(staged_path: &Path) -> Result<(), SystemOpsError> {
    let meta = fs::symlink_metadata(staged_path).map_err(SystemOpsError::Io)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must be a regular non-symlink file".into(),
        ));
    }
    if (meta.permissions().mode() & 0o777) != 0o600 {
        return Err(SystemOpsError::PermissionDenied(
            "Polkit staged payload must have strict 0600 permissions".into(),
        ));
    }
    Ok(())
}

pub(crate) fn ensure_command_available(bin: &str) -> bool {
    command_in_path(bin)
}

pub(crate) fn validate_ini_or_conf_text(text: &str) -> Result<(), SystemOpsError> {
    validate_toml_or_ini(text, false)
}

pub struct ConfigFilesManager {
    niri_dir: PathBuf,
    xdg_config_dir: PathBuf,
    home_dir: PathBuf,
    etc_dir: PathBuf,
    backups_root: PathBuf,
}

impl ConfigFilesManager {
    pub fn new(
        niri_dir: impl Into<PathBuf>,
        xdg_config_dir: impl Into<PathBuf>,
        backups_root: impl Into<PathBuf>,
    ) -> Self {
        let xdg_config_dir = xdg_config_dir.into();
        let home_dir = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if xdg_config_dir.file_name().and_then(|n| n.to_str()) == Some(".config") {
                    xdg_config_dir
                        .parent()
                        .unwrap_or_else(|| Path::new("/"))
                        .to_path_buf()
                } else {
                    xdg_config_dir.clone()
                }
            });
        Self {
            niri_dir: niri_dir.into(),
            xdg_config_dir,
            home_dir,
            etc_dir: PathBuf::from("/etc"),
            backups_root: backups_root.into(),
        }
    }

    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = home_dir.into();
        self
    }

    pub fn with_etc_root(mut self, etc_dir: impl Into<PathBuf>) -> Self {
        self.etc_dir = etc_dir.into();
        self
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

    /// Return the categorized config catalog (`NiriModules`, `DesktopApps`, `ReadOnlySystemEtc`),
    /// dynamically discovering user dotfiles and universal `/etc` drop-in configurations.
    pub fn catalog(&self) -> Vec<ConfigCatalogEntry> {
        let mk = |id: &str,
                  category: ConfigCategory,
                  syntax: ConfigSyntaxKind,
                  path: PathBuf,
                  read_only: bool,
                  requires_polkit: bool,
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
                requires_polkit,
                exists,
                title_zh: title_zh.to_string(),
                title_en: title_en.to_string(),
                description_zh: desc_zh.to_string(),
                description_en: desc_en.to_string(),
            }
        };

        let mut entries = vec![
            // 1. Niri Modules
            mk(
                "niri.config",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("config.kdl"),
                false,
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
                false,
                "会话环境变量",
                "Session Environment",
                "Wayland、输入法与图形渲染环境变量",
                "Wayland, Fcitx5, and graphics runtime environment variables",
            ),
            mk(
                "niri.startup",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/01-startup.kdl"),
                false,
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
                false,
                "游戏窗口与 VRR 规则",
                "Game Window and VRR Rules",
                "全屏游戏自动可变刷新率与窗口匹配规则",
                "Per-game fullscreen and variable refresh rate matching rules",
            ),
            mk(
                "niri.local",
                ConfigCategory::NiriModules,
                ConfigSyntaxKind::Kdl,
                self.niri_dir.join("conf/local.kdl"),
                false,
                false,
                "本机硬件与局部覆盖",
                "Machine-Local Overrides",
                "主渲染节点守护、特定驱动规避策略与本机覆盖配置",
                "Local render node guard, driver workarounds, and machine overrides",
            ),
            // 2. Desktop Apps & User Dotfiles
            mk(
                "app.alacritty",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("alacritty/alacritty.toml"),
                false,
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
                false,
                "GTK4 外观设置",
                "GTK4 Settings",
                "GTK4 应用字体、光标与深浅色偏好",
                "GTK4 application font, cursor theme, and dark mode preference",
            ),
            mk(
                "app.gtk3",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("gtk-3.0/settings.ini"),
                false,
                false,
                "GTK3 外观设置",
                "GTK3 Settings",
                "GTK3 应用字体、图标主题与控件样式偏好",
                "GTK3 application font, icon theme, and widget style preference",
            ),
            mk(
                "app.qt6ct",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("qt6ct/qt6ct.conf"),
                false,
                false,
                "Qt6ct 外观配置",
                "Qt6ct Appearance Config",
                "Qt6 应用配色方案、字体与图标主题桥接设置",
                "Qt6 application color scheme, fonts, and icon theme settings",
            ),
            mk(
                "app.fish",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("fish/config.fish"),
                false,
                false,
                "Fish 交互终端配置",
                "Fish Shell Config",
                "Fish 终端环境变量、别名与交互式启动脚本",
                "Fish shell environment variables, aliases, and interactive startup script",
            ),
            mk(
                "app.bashrc",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.home_dir.join(".bashrc"),
                false,
                false,
                "Bash 终端配置",
                "Bash Shell Config",
                "Bash 交互式会话别名、提示符与环境变量 (~/.bashrc)",
                "Bash interactive session aliases, prompt, and environment (~/.bashrc)",
            ),
            mk(
                "app.nvim",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir.join("nvim/init.lua"),
                false,
                false,
                "Neovim 编辑器配置",
                "Neovim Config (init.lua)",
                "Neovim 入口脚本 init.lua 与插件模块化配置",
                "Neovim entry script (init.lua) and modular plugin configuration",
            ),
            mk(
                "app.mangohud",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("MangoHud/MangoHud.conf"),
                false,
                false,
                "MangoHud 游戏浮层配置",
                "MangoHud Overlay Config",
                "游戏性能浮层布局、指标项、字体与显卡监控参数",
                "Gaming HUD layout, metrics, font, and GPU telemetry settings",
            ),
            mk(
                "app.yazi",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Toml,
                self.xdg_config_dir.join("yazi/yazi.toml"),
                false,
                false,
                "Yazi 文件管理器配置",
                "Yazi File Manager Config",
                "Yazi 终端文件管理器分栏比例、排序与预览管线",
                "Yazi terminal file manager pane ratios, sorting, and preview pipeline",
            ),
            mk(
                "app.zed",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::Json,
                self.xdg_config_dir.join("zed/settings.json"),
                false,
                false,
                "Zed 编辑器配置",
                "Zed Editor Settings",
                "Zed 编辑器主题、字体字号与工作区 JSON 选项",
                "Zed editor theme, typography, and workspace JSON settings",
            ),
            mk(
                "app.mpv",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("mpv/mpv.conf"),
                false,
                false,
                "mpv 播放器配置",
                "mpv Media Player Config",
                "mpv 硬件解码、色彩管线与字幕外观设置",
                "mpv hardware decoding, video pipeline, and OSD/subtitle settings",
            ),
            mk(
                "app.fcitx5",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("fcitx5/config"),
                false,
                false,
                "Fcitx5 输入法配置",
                "Fcitx5 Input Method Config",
                "Fcitx5 全局快捷键、翻页行为与输入切换设置",
                "Fcitx5 global hotkeys, paging behavior, and input switching",
            ),
            mk(
                "app.portals",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::IniOrConf,
                self.xdg_config_dir.join("xdg-desktop-portal/niri-portals.conf"),
                false,
                false,
                "XDG Portal 桌面路由",
                "XDG Desktop Portal Routing",
                "文件选择器、屏幕共享与密钥环后端路由",
                "File chooser, screencast, and secret keyring portal routing",
            ),
            mk(
                "app.wireplumber_usb_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::WIREPLUMBER_USB_GUARD_REL),
                false,
                false,
                "WirePlumber 高采样率 USB 防爆音规则",
                "WirePlumber High-Rate USB Audio Guard",
                "按 USB 硬件采样率等比扩展 ALSA 缓冲余量的受管规则",
                "Rate-proportional ALSA headroom rules for >= 96 kHz USB audio sinks",
            ),
            mk(
                "app.pipewire_pulse_wine_guard",
                ConfigCategory::DesktopApps,
                ConfigSyntaxKind::PlainText,
                self.xdg_config_dir
                    .join(crate::audio_guard::PIPEWIRE_PULSE_WINE_GUARD_REL),
                false,
                false,
                "PipeWire 游戏音频缓冲底线",
                "PipeWire-Pulse Wine/Game Audio Floor",
                "为 Wine 与游戏音频流设定 512/48000 安全缓冲下限",
                "Minimum 512/48000 (10.67 ms) PipeWire-Pulse buffer floor for Wine and games",
            ),
            // 3. System /etc Configurations (Polkit Admin-Authorized or Read-Only Guard)
            mk(
                "etc.pacman",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("pacman.conf"),
                false,
                true,
                "Pacman 软件源配置",
                "Pacman Package Manager Config",
                "Arch 官方软件源、彩色输出与并行下载配置（需管理员鉴权）",
                "Arch repositories, color output, and parallel downloads (Polkit auth)",
            ),
            mk(
                "etc.makepkg",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("makepkg.conf"),
                false,
                true,
                "AUR 源码编译打包配置",
                "Makepkg Build Config",
                "Arch 与 AUR 源码编译标志、并行线程与打包参数（需管理员鉴权）",
                "Compiler flags, parallel build threads, and packaging options (Polkit auth)",
            ),
            mk(
                "etc.mkinitcpio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("mkinitcpio.conf"),
                false,
                true,
                "内核启动镜像配置",
                "Mkinitcpio Initramfs Config",
                "Arch 内核启动模块、钩子顺序与固件打包规则（需管理员鉴权）",
                "Initial ramdisk kernel modules, hooks, and embedded firmware (Polkit auth)",
            ),
            mk(
                "etc.zram",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("systemd/zram-generator.conf"),
                false,
                true,
                "ZRAM 压缩交换配置",
                "ZRAM Swap Generator",
                "内存压缩交换设备容量与压缩算法设置（需管理员鉴权）",
                "Compressed RAM swap capacity and algorithm (Polkit auth)",
            ),
            mk(
                "etc.thp_madvise",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("tmpfiles.d/99-selandia-thp-madvise.conf"),
                false,
                true,
                "透明大页内核守护配置",
                "THP Madvise Tmpfiles Guard",
                "开机自动将透明大页设置为按需模式，避免游戏跨核页表抖动（需管理员鉴权）",
                "Boot-time tmpfiles rule setting Transparent Huge Pages to madvise (Polkit auth)",
            ),
            mk(
                "etc.sysctl_studio",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                self.etc_dir.join("sysctl.d/99-selandia-studio.conf"),
                false,
                true,
                "Studio 托管内核调优参数",
                "Studio Managed Sysctl Tunables",
                "由系统设置中心托管的虚拟内存与游戏映射内核参数（需管理员鉴权）",
                "Studio-managed virtual memory and gaming sysctl parameters (Polkit auth)",
            ),
            mk(
                "etc.greetd",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::Toml,
                self.etc_dir.join("greetd/config.toml"),
                false,
                true,
                "greetd 登录管理器配置",
                "greetd Display Manager Config",
                "系统开机图形登录会话命令与虚拟终端配置（需管理员鉴权）",
                "Display manager default session command and VT settings (Polkit auth)",
            ),
            mk(
                "etc.hosts",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("hosts"),
                false,
                true,
                "静态主机名映射 /etc/hosts",
                "Static Hosts Table (/etc/hosts)",
                "本机局域网主机名与回环地址静态解析映射（需管理员鉴权）",
                "Static hostname-to-IP address mappings (Polkit auth)",
            ),
            mk(
                "etc.environment",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("environment"),
                false,
                true,
                "全局环境变量 /etc/environment",
                "System Environment (/etc/environment)",
                "所有登录会话共享的全局系统级环境变量（需管理员鉴权）",
                "System-wide PAM environment variables across all sessions (Polkit auth)",
            ),
            mk(
                "etc.fstab",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::PlainText,
                self.etc_dir.join("fstab"),
                true,
                false,
                "文件系统挂载表",
                "Filesystem Mount Table",
                "磁盘分区 UUID 与文件系统挂载参数（只读保护）",
                "Partition UUIDs and filesystem mount options (read-only guard)",
            ),
        ];

        // Conditional Intel Xe modprobe guard: only shown if actually present on this machine.
        let xe_psr_path = self.etc_dir.join("modprobe.d/xe-display-stability.conf");
        if xe_psr_path.is_file() {
            entries.push(mk(
                "etc.xe_psr",
                ConfigCategory::ReadOnlySystemEtc,
                ConfigSyntaxKind::IniOrConf,
                xe_psr_path,
                false,
                true,
                "Intel Xe 独显防闪烁参数",
                "Intel Xe Display Stability Guard",
                "内核模块 xe 面板自刷新稳定参数（需管理员鉴权）",
                "Kernel module xe PSR stability parameters (Polkit auth)",
            ));
        }

        // Dynamic /etc drop-in discovery across universal Arch directories.
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        for e in &entries {
            if e.category == ConfigCategory::ReadOnlySystemEtc {
                seen_paths.insert(e.path.clone());
                if let Ok(canon) = fs::canonicalize(&e.path) {
                    seen_paths.insert(canon);
                }
            }
        }

        let etc_canon = fs::canonicalize(&self.etc_dir).ok();
        let scan_specs = [
            (
                "sysctl.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.sysctl.",
                "内核参数",
                "Sysctl Config",
                "动态发现的内核运行时参数配置文件（需管理员鉴权）",
                "Dynamically discovered kernel sysctl drop-in config (Polkit auth)",
            ),
            (
                "tmpfiles.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.tmpfiles.",
                "临时文件规则",
                "Tmpfiles Rule",
                "动态发现的开机临时文件与内核参数写回规则（需管理员鉴权）",
                "Dynamically discovered systemd-tmpfiles drop-in rule (Polkit auth)",
            ),
            (
                "modprobe.d",
                "conf",
                ConfigSyntaxKind::IniOrConf,
                "etc.modprobe.",
                "内核模块配置",
                "Modprobe Config",
                "动态发现的内核驱动模块加载与参数配置（需管理员鉴权）",
                "Dynamically discovered kernel module modprobe config (Polkit auth)",
            ),
            (
                "udev/rules.d",
                "rules",
                ConfigSyntaxKind::PlainText,
                "etc.udev.",
                "设备规则",
                "Udev Rule",
                "动态发现的硬件设备权限与热插拔规则（需管理员鉴权）",
                "Dynamically discovered hardware udev rules file (Polkit auth)",
            ),
        ];

        for (subdir, ext, syntax, id_prefix, zh_prefix, en_prefix, desc_zh, desc_en) in scan_specs {
            let dir_path = self.etc_dir.join(subdir);
            let Ok(read_dir) = fs::read_dir(&dir_path) else {
                continue;
            };
            let mut found_files: Vec<(String, PathBuf)> = Vec::new();
            for item in read_dir.flatten() {
                let path = item.path();
                if has_parent_dir_traversal(&path) || is_sensitive_etc_path(&path) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if path.extension().and_then(|e| e.to_str()) != Some(ext) {
                    continue;
                }
                let fname = item.file_name().to_string_lossy().into_owned();
                if !is_safe_etc_dropin_filename(&fname) {
                    continue;
                }
                if meta.file_type().is_symlink() {
                    let (Some(canon_etc), Ok(canon_target)) =
                        (etc_canon.as_ref(), fs::canonicalize(&path))
                    else {
                        continue;
                    };
                    if !canon_target.starts_with(canon_etc)
                        || !canon_target.is_file()
                        || is_sensitive_etc_path(&canon_target)
                        || seen_paths.contains(&canon_target)
                    {
                        continue;
                    }
                } else if !meta.is_file() {
                    continue;
                }

                if seen_paths.contains(&path) {
                    continue;
                }
                if let Ok(canon) = fs::canonicalize(&path)
                    && seen_paths.contains(&canon)
                {
                    continue;
                }
                found_files.push((fname, path));
            }
            found_files.sort_by(|a, b| a.0.cmp(&b.0));

            for (fname, path) in found_files {
                seen_paths.insert(path.clone());
                if let Ok(canon) = fs::canonicalize(&path) {
                    seen_paths.insert(canon);
                }
                let spec_id = format!("{id_prefix}{fname}");
                let title_zh = format!("{zh_prefix} {fname}");
                let title_en = format!("{en_prefix}: {fname}");
                entries.push(mk(
                    &spec_id,
                    ConfigCategory::ReadOnlySystemEtc,
                    syntax,
                    path,
                    false,
                    true,
                    &title_zh,
                    &title_en,
                    desc_zh,
                    desc_en,
                ));
            }
        }

        entries
    }

    /// Build and strictly validate `pkexec` argv (`install -Dm0644 <staged> <target>`, no shell).
    pub fn build_polkit_install_args(
        &self,
        staged_path: &Path,
        entry: &ConfigCatalogEntry,
    ) -> Result<Vec<String>, SystemOpsError> {
        if entry.read_only || !entry.requires_polkit {
            return Err(SystemOpsError::PermissionDenied(format!(
                "{} is not configured as a Polkit-editable target",
                entry.path.display()
            )));
        }
        if !entry.path.is_absolute()
            || has_parent_dir_traversal(&entry.path)
            || !entry.path.starts_with(&self.etc_dir)
            || is_sensitive_etc_path(&entry.path)
        {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing privileged write outside safe /etc targets: {}",
                entry.path.display()
            )));
        }

        // Verify the target matches an approved catalog entry (never arbitrary /etc paths).
        let approved = self
            .catalog()
            .into_iter()
            .any(|c| c.id == entry.id && c.path == entry.path && c.requires_polkit && !c.read_only);
        if !approved {
            return Err(SystemOpsError::PermissionDenied(format!(
                "unapproved privileged config target: {}",
                entry.path.display()
            )));
        }

        if let Ok(meta) = fs::symlink_metadata(&entry.path)
            && meta.file_type().is_symlink()
        {
            let Ok(etc_canon) = fs::canonicalize(&self.etc_dir) else {
                return Err(SystemOpsError::PermissionDenied(
                    "unable to canonicalize /etc root".into(),
                ));
            };
            let Ok(target_canon) = fs::canonicalize(&entry.path) else {
                return Err(SystemOpsError::PermissionDenied(
                    "refusing write to dangling or unreadable /etc symlink".into(),
                ));
            };
            if !target_canon.starts_with(&etc_canon) || is_sensitive_etc_path(&target_canon) {
                return Err(SystemOpsError::PermissionDenied(format!(
                    "refusing privileged write through escaping symlink: {}",
                    entry.path.display()
                )));
            }
        }

        validate_staged_polkit_file(staged_path)?;

        Ok(vec![
            "install".to_string(),
            "-Dm0644".to_string(),
            staged_path.to_string_lossy().into_owned(),
            entry.path.to_string_lossy().into_owned(),
        ])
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
        if proposed_text.len() > MAX_CONFIG_FILE_BYTES {
            return Err(SystemOpsError::Validation(format!(
                "configuration text exceeds maximum allowed size ({MAX_CONFIG_FILE_BYTES} bytes)"
            )));
        }

        match entry.syntax {
            ConfigSyntaxKind::Json => {
                serde_json::from_str::<Value>(proposed_text)?;
            }
            ConfigSyntaxKind::IniOrConf | ConfigSyntaxKind::Toml => {
                validate_toml_or_ini(
                    proposed_text,
                    matches!(entry.syntax, ConfigSyntaxKind::Toml),
                )?;
            }
            ConfigSyntaxKind::PlainText => {}
            ConfigSyntaxKind::Kdl => {
                // Stage a `0o700` temporary copy of `niri_dir`, substitute the proposed file, and run `niri validate -c`!
                if command_in_path("niri") {
                    let niri_dir = self.niri_dir.clone();
                    let entry_path = entry.path.clone();
                    let proposed_bytes = proposed_text.as_bytes().to_vec();
                    let (stage_guard, check_root) = tokio::task::spawn_blocking(move || {
                        let stage = create_unique_stage_dir("selandia-kdl-stage")?;
                        copy_kdl_tree(&niri_dir, &stage.0)?;
                        let rel = entry_path
                            .strip_prefix(&niri_dir)
                            .unwrap_or_else(|_| Path::new("staged.kdl"));
                        let staged_target = stage.0.join(rel);
                        if let Some(p) = staged_target.parent() {
                            fs::create_dir_all(p)?;
                        }
                        fs::write(&staged_target, &proposed_bytes)?;
                        let check_root = if stage.0.join("config.kdl").is_file() {
                            stage.0.join("config.kdl")
                        } else {
                            staged_target
                        };
                        Ok::<_, std::io::Error>((stage, check_root))
                    })
                    .await
                    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

                    let res = validate_niri_config(&check_root).await;
                    drop(stage_guard);
                    res?;
                }
            }
        }
        Ok(())
    }

    /// Validate `proposed_text`, save a timestamped backup of the prior file under
    /// `~/.local/state/selandia-niri/config-backups/<spec_id>/`, and write atomically
    /// (directly for user configs, or via `pkexec install -Dm0644` for `/etc` configs).
    pub async fn save_config_with_backup(
        &self,
        spec_id: &str,
        proposed_text: &str,
    ) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
        let entry = self.find_entry(spec_id)?;
        self.validate_proposed_content(spec_id, proposed_text).await?;

        let backup_meta = if entry.path.is_file() {
            match fs::read(&entry.path) {
                Ok(old_bytes) => Some(create_config_backup_bytes(
                    &self.backups_root,
                    spec_id,
                    &old_bytes,
                )?),
                Err(err) if entry.requires_polkit && err.kind() == std::io::ErrorKind::PermissionDenied => {
                    None
                }
                Err(err) => return Err(SystemOpsError::Io(err)),
            }
        } else {
            None
        };

        if entry.requires_polkit {
            let staged = write_staged_polkit_file(proposed_text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(&entry.path, proposed_text.as_bytes(), 0o644)?;
        }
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

    /// One-click undo restoring the most recent backup of `spec_id` (validated before committing;
    /// uses `pkexec install -Dm0644` for Polkit-managed `/etc` targets).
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
        if entry.requires_polkit {
            let staged = write_staged_polkit_file(text.as_bytes())?;
            let args = self.build_polkit_install_args(&staged.file_path, &entry)?;
            run_pkexec_args(&args).await?;
        } else {
            atomic_write_file(&entry.path, text.as_bytes(), 0o644)?;
        }
        Ok(latest)
    }
}

fn strip_toml_ini_comment(raw: &str, allow_semicolon_comment: bool) -> &str {
    let mut in_dq = false;
    let mut in_sq = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_dq {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_dq = false;
            }
        } else if in_sq {
            if b == b'\'' {
                in_sq = false;
            }
        } else if b == b'"' {
            in_dq = true;
        } else if b == b'\'' {
            in_sq = true;
        } else if b == b'#' || (allow_semicolon_comment && b == b';') {
            return raw[..i].trim();
        }
        i += 1;
    }
    raw.trim()
}

fn validate_toml_or_ini(text: &str, strict_toml: bool) -> Result<(), SystemOpsError> {
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;
    let mut in_multiline_dq = false;
    let mut in_multiline_sq = false;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if in_multiline_dq {
            if raw.contains("\"\"\"") {
                in_multiline_dq = false;
            }
            continue;
        }
        if in_multiline_sq {
            if raw.contains("'''") {
                in_multiline_sq = false;
            }
            continue;
        }

        let line = strip_toml_ini_comment(raw, !strict_toml);
        if line.is_empty() {
            continue;
        }

        // Check multiline string openings before single-line syntax rules
        if strict_toml && (line.contains("\"\"\"") || line.contains("'''")) {
            let dq_cnt = line.matches("\"\"\"").count();
            let sq_cnt = line.matches("'''").count();
            if dq_cnt % 2 == 1 {
                in_multiline_dq = true;
            }
            if sq_cnt % 2 == 1 {
                in_multiline_sq = true;
            }
        } else {
            // Verify single-line quote balance outside multiline strings
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                } else if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                } else if b == b'"' {
                    in_dq = true;
                } else if b == b'\'' {
                    in_sq = true;
                }
            }
            if in_dq || in_sq {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed string literal on line {line_no}"
                )));
            }
        }

        if bracket_depth == 0 && brace_depth == 0 && line.starts_with('[') {
            if strict_toml && line.starts_with("[[") {
                if !line.ends_with("]]") || line.len() <= 4 {
                    return Err(SystemOpsError::Validation(format!(
                        "invalid TOML array-of-tables header on line {line_no}"
                    )));
                }
            } else if !line.ends_with(']') || line.len() <= 2 {
                return Err(SystemOpsError::Validation(format!(
                    "unclosed or empty section header on line {line_no}"
                )));
            }
            continue;
        }

        if bracket_depth == 0 && brace_depth == 0 {
            if let Some((lhs, _rhs)) = line.split_once('=') {
                if lhs.trim().is_empty() {
                    return Err(SystemOpsError::Validation(format!(
                        "missing key before '=' on line {line_no}"
                    )));
                }
            } else if strict_toml {
                return Err(SystemOpsError::Validation(format!(
                    "expected key = value assignment on line {line_no}"
                )));
            }
        }

        if strict_toml {
            let mut in_dq = false;
            let mut in_sq = false;
            let mut escaped = false;
            for b in line.bytes() {
                if in_dq {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_dq = false;
                    }
                    continue;
                }
                if in_sq {
                    if b == b'\'' {
                        in_sq = false;
                    }
                    continue;
                }
                match b {
                    b'"' => in_dq = true,
                    b'\'' => in_sq = true,
                    b'[' => bracket_depth += 1,
                    b']' => {
                        bracket_depth -= 1;
                        if bracket_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected ']' on line {line_no}"
                            )));
                        }
                    }
                    b'{' => brace_depth += 1,
                    b'}' => {
                        brace_depth -= 1;
                        if brace_depth < 0 {
                            return Err(SystemOpsError::Validation(format!(
                                "unexpected '}}' on line {line_no}"
                            )));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if in_multiline_dq || in_multiline_sq {
        return Err(SystemOpsError::Validation(
            "unclosed multiline string literal".into(),
        ));
    }
    if bracket_depth != 0 || brace_depth != 0 {
        return Err(SystemOpsError::Validation(
            "unbalanced '[' or '{' container in configuration".into(),
        ));
    }
    Ok(())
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
    let mut files: Vec<(u64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("bak"))
        .map(|p| {
            let ts = p
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            (ts, p)
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if files.len() > keep {
        for (_, old) in &files[..files.len() - keep] {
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
        if ft.is_symlink() {
            continue;
        }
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

/// Parse `/sys/kernel/mm/transparent_hugepage/enabled` (e.g. `always [madvise] never`)
/// into a canonical active mode token.
fn parse_transparent_hugepage_mode(raw: &str) -> &'static str {
    for token in raw.split_whitespace() {
        if let Some(active) = token.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return match active {
                "always" => "always",
                "madvise" => "madvise",
                "never" => "never",
                _ => "unknown",
            };
        }
    }
    "unavailable"
}

fn read_transparent_hugepage_mode() -> &'static str {
    fs::read_to_string("/sys/kernel/mm/transparent_hugepage/enabled")
        .map(|s| parse_transparent_hugepage_mode(&s))
        .unwrap_or("unavailable")
}

/// Run the complete 7-Layer read-only System Health Audit:
/// 1. Compositor & KDL
/// 2. GPU & VA-API
/// 3. Audio PipeWire
/// 4. Portal & D-Bus
/// 5. Fonts & Fcitx5
/// 6. Storage, Swap/ZRAM & THP
/// 7. Security & Polkit
pub async fn run_seven_layer_health_audit(niri_dir: &Path) -> SystemHealthAuditReport {
    let mut items = Vec::with_capacity(14);
    let niri_dir_owned = niri_dir.to_path_buf();

    // Run independent layer probes concurrently so total audit latency tracks the slowest check, not their sum.
    let layer1_fut = async {
        let root_kdl = niri_dir_owned.join("config.kdl");
        if !root_kdl.is_file() {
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
            match tokio::time::timeout(Duration::from_secs(4), validate_niri_config(&root_kdl)).await {
                Ok(Ok(())) => (
                    AuditSeverity::Ok,
                    "config.kdl 及所有子模块通过语法校验".to_string(),
                    "config.kdl and all included KDL modules passed validation".to_string(),
                ),
                Ok(Err(err)) => (
                    AuditSeverity::Error,
                    format!("KDL 语法校验失败：{err}"),
                    format!("KDL validation failed: {err}"),
                ),
                Err(_) => (
                    AuditSeverity::Warn,
                    "KDL 语法校验超时".to_string(),
                    "KDL validation timed out".to_string(),
                ),
            }
        }
    };

    let sync_probes_fut = tokio::task::spawn_blocking(|| {
        let gpus = discover_gpus();
        let has_vaapi_ihd = Path::new("/usr/lib/dri/iHD_drv_video.so").is_file();
        let has_xe_psr_guard = has_active_xe_psr_guard();
        let pulse_ver = pulse_library_version();
        let fcitx_installed = command_in_path("fcitx5");
        let fonts_present =
            Path::new("/usr/share/fonts").is_dir() || Path::new("/usr/local/share/fonts").is_dir();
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
        let thp_mode = read_transparent_hugepage_mode();
        (
            gpus,
            has_vaapi_ihd,
            has_xe_psr_guard,
            pulse_ver,
            fcitx_installed,
            fonts_present,
            zram_active,
            swappiness,
            btrfs_async_discard,
            thp_mode,
        )
    });

    let (
        (kdl_sev, kdl_zh, kdl_en),
        sync_res,
        (pw_ok, wp_ok, portal_ok, sec, polkitd_ok, audio_guard),
    ) = tokio::join!(layer1_fut, sync_probes_fut, async {
        tokio::join!(
            systemctl_is_active("pipewire.service", true),
            systemctl_is_active("wireplumber.service", true),
            systemctl_is_active("xdg-desktop-portal.service", true),
            probe_remote_and_security(),
            systemctl_is_active("polkit.service", false),
            crate::audio_guard::probe_audio_xrun_guard_status(),
        )
    });

    let (
        gpus,
        has_vaapi_ihd,
        has_xe_psr_guard,
        pulse_ver,
        fcitx_installed,
        fonts_present,
        zram_active,
        swappiness,
        btrfs_async_discard,
        thp_mode,
    ) = sync_res.unwrap_or_else(|_| {
        (
            Vec::new(),
            false,
            false,
            "unknown".into(),
            false,
            false,
            false,
            60,
            false,
            "unavailable",
        )
    });

    // --- Layer 1: Compositor & KDL ---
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

    // --- Layer 2: GPU & VA-API (vendor-agnostic across Intel / AMD / NVIDIA) ---
    let primary_is_intel = gpus
        .first()
        .is_some_and(|primary| primary.driver == "xe" || primary.driver == "i915");
    let (gpu_sev, gpu_zh, gpu_en) = if let Some(primary) = gpus.first() {
        let render_ok = primary.render_node.is_some();
        let sev = if render_ok && (primary.driver != "xe" || has_vaapi_ihd) {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        };
        if primary_is_intel {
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
                sev,
                format!(
                    "{}（驱动 {}），渲染节点：{}",
                    primary.model_name,
                    primary.driver,
                    if render_ok { "已就绪" } else { "缺失" }
                ),
                format!(
                    "{} (driver {}), render node: {}",
                    primary.model_name,
                    primary.driver,
                    if render_ok { "ready" } else { "missing" }
                ),
            )
        }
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
        hint_zh: if !primary_is_intel || has_vaapi_ihd {
            String::new()
        } else {
            "安装 intel-media-driver 以启用硬件视频编解码".to_string()
        },
        hint_en: if !primary_is_intel || has_vaapi_ihd {
            String::new()
        } else {
            "Install intel-media-driver for hardware video acceleration".to_string()
        },
    });

    // --- Layer 3: Audio PipeWire ---
    let usb_audio_underbuffered = audio_guard.has_underbuffered_high_rate_usb();
    let audio_ok = pw_ok && wp_ok && pulse_ver != "unknown" && !usb_audio_underbuffered;
    let audio_usb_suffix_zh = if usb_audio_underbuffered {
        "，高采样率 USB 缓冲：偏低"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        "，高采样率 USB 缓冲：已保护"
    } else {
        ""
    };
    let audio_usb_suffix_en = if usb_audio_underbuffered {
        ", high-rate USB headroom: low"
    } else if !audio_guard.high_rate_usb_sinks.is_empty() {
        ", high-rate USB headroom: protected"
    } else {
        ""
    };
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
            "PipeWire：{}，WirePlumber：{}，libpulse {}{}",
            if pw_ok { "运行中" } else { "未运行" },
            if wp_ok { "运行中" } else { "未运行" },
            pulse_ver,
            audio_usb_suffix_zh
        ),
        detail_en: format!(
            "PipeWire: {}, WirePlumber: {}, libpulse {}{}",
            if pw_ok { "active" } else { "inactive" },
            if wp_ok { "active" } else { "inactive" },
            pulse_ver,
            audio_usb_suffix_en
        ),
        hint_zh: if usb_audio_underbuffered {
            "检测到高采样率 USB 音频设备缓冲余量偏低，建议在音频页面开启防爆音保护".to_string()
        } else {
            String::new()
        },
        hint_en: if usb_audio_underbuffered {
            "High-sample-rate USB audio sink has <8ms ALSA headroom; enable the Anti-Crackle Guard in Audio & Capture".to_string()
        } else {
            String::new()
        },
    });

    // --- Layer 4: Portal & D-Bus ---
    let dbus_ok = env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty());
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

    // --- Layer 6: Storage, Swap/ZRAM & THP ---
    let thp_zh = match thp_mode {
        "always" => "全局常开",
        "madvise" => "按需模式",
        "never" => "已关闭",
        _ => "未启用",
    };
    let layer6_ok = zram_active && thp_mode != "always";
    let (layer6_hint_zh, layer6_hint_en) = if thp_mode == "always" {
        (
            "检测到内核透明大页处于全局常开模式，部分游戏运行时可能出现跨核页表抖动；建议按指引部署按需透明大页配置".to_string(),
            "Kernel THP is set to always (common on linux-zen), which can cause Wine/Unity TLB shootdown stalls; deploy systemd/tmpfiles/99-selandia-thp-madvise.conf".to_string(),
        )
    } else if !zram_active {
        (
            "未检测到已激活的 ZRAM 压缩交换设备".to_string(),
            "No active ZRAM compressed swap device detected".to_string(),
        )
    } else {
        (String::new(), String::new())
    };
    items.push(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储与压缩交换内存".to_string(),
        layer_en: "Storage and ZRAM Swap".to_string(),
        title_zh: "ZRAM 交换盘、文件系统与透明大页".to_string(),
        title_en: "ZRAM Swap, Filesystem and THP Health".to_string(),
        severity: if layer6_ok {
            AuditSeverity::Ok
        } else {
            AuditSeverity::Warn
        },
        detail_zh: format!(
            "ZRAM：{}，vm.swappiness={}，Btrfs 异步 TRIM：{}，透明大页：{}",
            if zram_active { "已激活" } else { "未激活" },
            swappiness,
            if btrfs_async_discard { "已启用" } else { "未检测" },
            thp_zh
        ),
        detail_en: format!(
            "ZRAM: {}, vm.swappiness={}, Btrfs async discard: {}, THP: {}",
            if zram_active { "active" } else { "inactive" },
            swappiness,
            if btrfs_async_discard { "enabled" } else { "not detected" },
            thp_mode
        ),
        hint_zh: layer6_hint_zh,
        hint_en: layer6_hint_en,
    });

    // --- Layer 7: Security & Polkit ---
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
    static SNAP_SEQ: AtomicU64 = AtomicU64::new(1);
    let ts_ms = current_unix_ms();
    let seq = SNAP_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap_id = format!("factory-{ts_ms}-{seq}");
    let snap_dir = state_dir.join("recovery-snapshots").join(&snap_id);
    let snap_dir_clone = snap_dir.clone();
    let niri_dir_owned = niri_dir.to_path_buf();
    let state_dir_owned = state_dir.to_path_buf();

    let (previous_contents, preserved_guards, reset_files) =
        tokio::task::spawn_blocking(move || -> Result<_, SystemOpsError> {
            fs::create_dir_all(snap_dir_clone.parent().unwrap_or(Path::new(".")))?;
            fs::DirBuilder::new().mode(0o700).create(&snap_dir_clone)?;

            let desktop_kdl_path = niri_dir_owned.join("conf/desktop-settings.kdl");
            let appearance_path = state_dir_owned.join("appearance.json");
            let perf_path = state_dir_owned.join("performance.json");
            let power_path = state_dir_owned.join("power.json");
            let night_path = state_dir_owned.join("night-light.json");

            let managed_targets: [(&str, &PathBuf, u32); 5] = [
                ("desktop-settings.kdl", &desktop_kdl_path, 0o644),
                ("appearance.json", &appearance_path, 0o644),
                ("performance.json", &perf_path, 0o600),
                ("power.json", &power_path, 0o600),
                ("night-light.json", &night_path, 0o600),
            ];

            // 1. Capture pre-reset snapshot & in-memory rollback buffers with original modes
            let mut previous_contents: Vec<(PathBuf, u32, Option<Vec<u8>>)> = Vec::new();
            for (name, path, fallback_mode) in &managed_targets {
                if path.is_file() {
                    let existing_mode = fs::metadata(path)
                        .map(|m| m.permissions().mode() & 0o777)
                        .unwrap_or(*fallback_mode);
                    let bytes = fs::read(path)?;
                    atomic_write_file(&snap_dir_clone.join(name), &bytes, 0o600)?;
                    previous_contents.push(((*path).clone(), existing_mode, Some(bytes)));
                } else {
                    previous_contents.push(((*path).clone(), *fallback_mode, None));
                }
            }

            let manifest = json!({
                "id": snap_id,
                "created_at_ms": ts_ms,
                "reason": "before-factory-defaults",
                "sha256": sha256_hex(ts_ms.to_string().as_bytes()),
            });
            atomic_write_file(
                &snap_dir_clone.join("manifest.json"),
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
                let p = niri_dir_owned.join(guard_rel);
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

            atomic_write_file(&desktop_kdl_path, default_desktop_kdl.as_bytes(), 0o644)?;
            default_appearance.save_to(&appearance_path)?;
            atomic_write_file(&perf_path, &serde_json::to_vec_pretty(&default_perf)?, 0o600)?;
            atomic_write_file(&power_path, &serde_json::to_vec_pretty(&default_power)?, 0o600)?;
            atomic_write_file(&night_path, &serde_json::to_vec_pretty(&default_night)?, 0o600)?;

            let reset_files = managed_targets.iter().map(|(_, p, _)| (*p).clone()).collect();
            Ok((previous_contents, preserved_guards, reset_files))
        })
        .await
        .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let root_cfg = niri_dir.join("config.kdl");
    let desktop_kdl_path = niri_dir.join("conf/desktop-settings.kdl");
    let validate_target = if root_cfg.is_file() {
        &root_cfg
    } else {
        &desktop_kdl_path
    };
    let validation_res = if command_in_path("niri") {
        validate_niri_config(validate_target).await.map_err(SystemOpsError::from)
    } else {
        Ok(())
    };

    if let Err(err) = validation_res {
        // Atomic rollback of all touched files with their original permissions!
        let _ = tokio::task::spawn_blocking(move || {
            for (path, orig_mode, prev) in previous_contents {
                match prev {
                    Some(bytes) => {
                        let _ = atomic_write_file(&path, &bytes, orig_mode);
                    }
                    None => {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        })
        .await;
        return Err(err);
    }

    Ok(FactoryResetOutcome {
        snapshot_dir: snap_dir,
        reset_files,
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

        let all_procs = sampler.sample_all_processes();
        assert!(all_procs.len() >= top_cpu.len());

        // Pacman terminal install/uninstall commands use `-S --needed` and `-Rn` (NEVER `-Sy` / `-Rns`)
        let cmd = build_terminal_install_command(&["yazi", "tesseract"], false).unwrap();
        assert!(cmd.contains(&"pacman".to_string()));
        assert!(cmd.contains(&"-S".to_string()));
        assert!(cmd.contains(&"--needed".to_string()));
        assert!(!cmd.iter().any(|a| a.contains("-Sy")));

        let rm_cmd = build_terminal_uninstall_command(&["yazi"]).unwrap();
        assert!(rm_cmd.contains(&"-Rn".to_string()));
        assert!(!rm_cmd.iter().any(|a| a.contains("-Rns")));
        assert!(build_terminal_uninstall_command(&["--noconfirm"]).is_err());

        // Pacman local desc parser
        let sample_desc = "%NAME%\nyazi\n\n%VERSION%\n26.9.1-2\n\n%DESC%\nBlazing fast terminal file manager\n\n%SIZE%\n35798210\n";
        let foreign = std::collections::HashSet::from(["google-chrome".to_string()]);
        let orphans = std::collections::HashSet::new();
        let parsed = parse_pacman_desc_entry(sample_desc, &foreign, &orphans).unwrap();
        assert_eq!(parsed.name, "yazi");
        assert_eq!(parsed.version, "26.9.1-2");
        assert!(parsed.explicit);
        assert!(!parsed.foreign);
        assert_eq!(parsed.installed_size_bytes, 35_798_210);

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

        // Read-only `/etc` entries (such as `/etc/fstab`) must strictly reject saves!
        assert!(matches!(
            mgr.save_config_with_backup("etc.fstab", "UUID=deadbeef / btrfs defaults 0 0\n")
                .await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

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

    #[test]
    fn transparent_hugepage_mode_parser_handles_all_kernel_states() {
        assert_eq!(
            parse_transparent_hugepage_mode("[always] madvise never\n"),
            "always"
        );
        assert_eq!(
            parse_transparent_hugepage_mode("always [madvise] never\n"),
            "madvise"
        );
        assert_eq!(
            parse_transparent_hugepage_mode("always madvise [never]\n"),
            "never"
        );
        assert_eq!(parse_transparent_hugepage_mode(""), "unavailable");
        assert_eq!(parse_transparent_hugepage_mode("unexpected"), "unavailable");
    }

    #[test]
    fn kdl_roundtrip_false_booleans_urls_theme_focus_ring_and_regex_depth_limit_work() {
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

        // 3. Deeply nested regex must fail cleanly without stack overflow
        let deep_re = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(CompiledPattern::compile(&deep_re, true).is_err());

        // 4. Scoped regex flags `(?i)`, `(?m)`, `(?s)` do NOT leak across group boundaries
        let scoped_ci = CompiledPattern::compile("^((?i)foo)bar$", false).unwrap();
        assert!(scoped_ci.is_match_notempty("FOObar"));
        assert!(!scoped_ci.is_match_notempty("FOOBAR"));

        let ml_pat = CompiledPattern::compile("(?m)^second$", false).unwrap();
        assert!(ml_pat.is_match_notempty("first\nsecond\nthird"));

        let dotall_pat = CompiledPattern::compile("(?s)a.b", false).unwrap();
        assert!(dotall_pat.is_match_notempty("a\nb"));

        // 5. `/proc/mounts` octal escape decoding
        assert_eq!(
            unescape_proc_mounts_field("/run/media/nyx/My\\040USB\\011Drive"),
            "/run/media/nyx/My USB\tDrive"
        );
        assert_eq!(
            unescape_proc_mounts_field("/mnt/back\\134slash"),
            "/mnt/back\\slash"
        );

        // 6. Strict TOML/INI validation catches malformed syntax
        assert!(validate_toml_or_ini("[window]\nopacity = 0.95\n", true).is_ok());
        assert!(validate_toml_or_ini("[window]\nopacity = \"0.95\n", true).is_err());
        assert!(validate_toml_or_ini("===\n", true).is_err());
        assert!(validate_toml_or_ini("[unclosed\n", false).is_err());
    }

    #[tokio::test]
    async fn input_kdl_preserves_tap_button_map_hide_after_inactive_and_warp_mouse() {
        // 1. Live `niri/conf/input.kdl` lossless parse -> render -> re-parse round-trip
        let live_input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../niri/conf/input.kdl");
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
                "selandia-input-kdl-val-{}-{}",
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
    fn fuzz_notification_rules_and_kdl_parsers_never_panics() {
        let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
        let regex_tokens = [
            "(", ")", "[", "]", "{", "}", "?", "*", "+", "|", "^", "$", ".", "\\", "(?i)",
            "(?m)", "(?s)", "a", "Z", "\u{4E2D}", "\u{1F431}", "\0", "\\d", "0-9",
        ];
        let kdl_tokens = [
            "input {", "binds {", "touchpad {", "mouse {", "cursor {", "focus-ring {", "layout {",
            "spawn-at-startup", "tap-button-map", "hide-after-inactive-ms", "warp-mouse-to-focus",
            "mode=\"center-xy\"", "numlock", "off", "true", "false", "//", "/*", "*/", "{", "}",
            "\"", "#\"", "\"#", "\n", " ", "\\", "999999999999", "-999", "\u{65e5}", "\0",
        ];

        for i in 0..650 {
            let mut pat = String::new();
            let mut kdl = String::new();
            for _ in 0..((i % 24) + 1) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                pat.push_str(regex_tokens[(seed >> 32) as usize % regex_tokens.len()]);
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                kdl.push_str(kdl_tokens[(seed >> 32) as usize % kdl_tokens.len()]);
            }

            let engine = NotificationRuleEngine::new(vec![NotificationRule {
                id: format!("fuzz-{i}"),
                name: "fuzz".into(),
                enabled: true,
                app_name_regex: Some(pat.clone()),
                summary_regex: Some(pat.clone()),
                body_regex: Some(pat.clone()),
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: NotificationRuleAction::MuteToDrawer,
            }]);
            let _ = engine.evaluate(&NotificationEvalInput {
                app_name: &pat,
                summary: "line1\n\u{1F431}line2",
                body: &kdl,
                category: "im.received",
                desktop_entry: "discord",
                urgency: (i % 4) as u8,
            });
            let _ = InputSettingsKdl::parse_kdl(&kdl);
            let _ = DesktopSettingsKdl::parse_kdl(&kdl);
        }
    }

    #[tokio::test]
    async fn same_ms_config_backups_never_collide_and_large_diff_bounds_output() {
        let tmp = env::temp_dir().join(format!("selandia-backup-seq-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("xdg");
        let bak_dir = tmp.join("backups");
        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir);

        let pac = xdg_dir.join("alacritty/alacritty.toml");
        fs::create_dir_all(pac.parent().unwrap()).unwrap();
        fs::write(&pac, "[window]\nopacity = 0.8\n").unwrap();

        // Two consecutive saves inside the same millisecond must keep distinct backup IDs
        let b1 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 0.9\n")
            .await
            .unwrap()
            .unwrap();
        let b2 = mgr
            .save_config_with_backup("app.alacritty", "[window]\nopacity = 1.0\n")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(b1.backup_id, b2.backup_id);
        assert!(b2.created_at_ms > b1.created_at_ms);
        assert_eq!(mgr.list_backups("app.alacritty").len(), 2);

        mgr.undo_last_change("app.alacritty").await.unwrap();
        assert_eq!(fs::read_to_string(&pac).unwrap(), "[window]\nopacity = 0.9\n");

        // Large diff (> 2500 lines) triggers bounded fallback without huge allocation
        let big_a: String = (0..2500).map(|i| format!("old-{i}\n")).collect();
        let big_b: String = (0..2500).map(|i| format!("new-{i}\n")).collect();
        let diff = generate_unified_diff(&big_a, &big_b, "big.conf");
        assert!(diff.contains("500 more removed lines truncated"));
        assert!(diff.contains("500 more added lines truncated"));

        // Numerical backup pruning across digit boundaries (e.g. 999 vs 1000) keeps newest
        let prune_dir = tmp.join("prune-digits");
        fs::create_dir_all(&prune_dir).unwrap();
        for name in ["999.bak", "1000.bak", "1001.bak"] {
            fs::write(prune_dir.join(name), b"x").unwrap();
        }
        prune_old_backups(&prune_dir, 2);
        assert!(!prune_dir.join("999.bak").exists());
        assert!(prune_dir.join("1000.bak").exists());
        assert!(prune_dir.join("1001.bak").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mangohud_four_presets_roundtrip_and_preserve_custom_overrides() {
        let tmp = env::temp_dir().join(format!("selandia-mangohud-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let conf_path = tmp.join("MangoHud/MangoHud.conf");
        fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

        // Seed a legacy unmanaged Horizontal config with custom fps_limit & hotkey overrides
        let legacy = "\
# Managed by Selandia Control Center (Display Style Only)
horizontal
horizontal_stretch=0
fps
frametime=1
gpu_stats
pci_dev=0000:03:00.0
position=top-right
fps_limit=158
toggle_hud=Shift_R+F12
";
        fs::write(&conf_path, legacy).unwrap();

        let probed = probe_mangohud_status_at(&conf_path);
        assert!(probed.config_exists);
        assert_eq!(probed.active_preset, MangoHudPreset::Horizontal);
        assert_eq!(probed.position, MangoHudPosition::TopRight);
        assert_eq!(probed.pci_dev.as_deref(), Some("0000:03:00.0"));

        // Switch through all 4 presets and verify roundtrip detection + preserved overrides
        for (preset, pos, expected_tokens) in [
            (
                MangoHudPreset::Minimal,
                MangoHudPosition::TopLeft,
                &["preset=minimal", "fps_only", "cpu_stats=0", "gpu_stats=0"][..],
            ),
            (
                MangoHudPreset::Horizontal,
                MangoHudPosition::TopRight,
                &["preset=horizontal", "horizontal", "gpu_core_clock", "vram"][..],
            ),
            (
                MangoHudPreset::Detailed,
                MangoHudPosition::BottomLeft,
                &["preset=detailed", "frame_timing", "fps_metrics=avg,0.01", "vulkan_driver"][..],
            ),
            (
                MangoHudPreset::Full,
                MangoHudPosition::BottomRight,
                &["preset=full", "full", "core_load", "histogram", "procmem", "io_read"][..],
            ),
        ] {
            let applied = apply_mangohud_preset_at(&conf_path, preset, pos, None).unwrap();
            assert_eq!(applied.active_preset, preset);
            assert_eq!(applied.position, pos);
            assert_eq!(applied.pci_dev.as_deref(), Some("0000:03:00.0"));

            let raw = fs::read_to_string(&conf_path).unwrap();
            for tok in expected_tokens {
                assert!(raw.contains(tok), "missing '{tok}' in {preset:?}:\n{raw}");
            }
            assert!(raw.contains("pci_dev=0000:03:00.0"));
            assert!(raw.contains("fps_limit=158"));
            assert!(raw.contains("toggle_hud=Shift_R+F12"));

            let re_probed = probe_mangohud_status_at(&conf_path);
            assert_eq!(re_probed.active_preset, preset);
            assert_eq!(re_probed.position, pos);
            assert_eq!(re_probed.pci_dev.as_deref(), Some("0000:03:00.0"));
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cpu_topology_classifies_p_e_and_hyperthreads_across_architectures() {
        assert_eq!(parse_linux_cpulist("0-3,8,10-12"), vec![0, 1, 2, 3, 8, 10, 11, 12]);
        assert_eq!(format_linux_cpulist(&[0, 1, 2, 3, 8, 10, 11, 12]), "0-3,8,10-12");

        // 1. Arrow Lake (8 P-Cores + 16 E-Cores, no HT)
        let mut arrow_samples = Vec::new();
        for id in 0..8 {
            arrow_samples.push(RawCpuTopologySample {
                cpu_id: id,
                physical_core_id: id * 4,
                thread_siblings: vec![id],
                max_freq_khz: Some(5_600_000),
                online: true,
            });
        }
        for id in 8..24 {
            arrow_samples.push(RawCpuTopologySample {
                cpu_id: id,
                physical_core_id: id,
                thread_siblings: vec![id],
                max_freq_khz: Some(5_000_000),
                online: true,
            });
        }
        let arrow = classify_cpu_topology_entries(
            "Intel Core Ultra 7 270K Plus".into(),
            arrow_samples,
            &(0..8).collect::<Vec<_>>(),
            &(8..24).collect::<Vec<_>>(),
        );
        assert!(arrow.is_hybrid);
        assert!(!arrow.has_smt);
        assert_eq!(arrow.p_core_ids, (0..8).collect::<Vec<_>>());
        assert_eq!(arrow.e_core_ids, (8..24).collect::<Vec<_>>());
        assert!(arrow.ht_thread_ids.is_empty());

        // 2. Raptor Lake (4P/8T with P-core Hyper-Threading + 4E)
        let mut raptor_samples = Vec::new();
        for p in 0..4_u32 {
            let primary = p * 2;
            let ht = primary + 1;
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: primary,
                physical_core_id: p,
                thread_siblings: vec![primary, ht],
                max_freq_khz: Some(5_800_000),
                online: true,
            });
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: ht,
                physical_core_id: p,
                thread_siblings: vec![primary, ht],
                max_freq_khz: Some(5_800_000),
                online: true,
            });
        }
        for e in 8..12_u32 {
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: e,
                physical_core_id: e,
                thread_siblings: vec![e],
                max_freq_khz: Some(4_300_000),
                online: true,
            });
        }
        let raptor = classify_cpu_topology_entries(
            "Intel Core i7-14700K".into(),
            raptor_samples,
            &(0..8).collect::<Vec<_>>(),
            &(8..12).collect::<Vec<_>>(),
        );
        assert!(raptor.is_hybrid);
        assert!(raptor.has_smt);
        assert_eq!(raptor.p_core_ids, vec![0, 2, 4, 6]);
        assert_eq!(raptor.ht_thread_ids, vec![1, 3, 5, 7]);
        assert_eq!(raptor.e_core_ids, vec![8, 9, 10, 11]);
        assert_eq!(raptor.physical_core_ids(), vec![0, 2, 4, 6, 8, 9, 10, 11]);
        assert_eq!(raptor.p_cores_with_ht_ids(), vec![0, 1, 2, 3, 4, 5, 6, 7]);

        // 3. Homogeneous SMT CPU (e.g. Ryzen 4C/8T)
        let mut ryzen_samples = Vec::new();
        for c in 0..4_u32 {
            ryzen_samples.push(RawCpuTopologySample {
                cpu_id: c,
                physical_core_id: c,
                thread_siblings: vec![c, c + 4],
                max_freq_khz: Some(5_050_000),
                online: true,
            });
            ryzen_samples.push(RawCpuTopologySample {
                cpu_id: c + 4,
                physical_core_id: c,
                thread_siblings: vec![c, c + 4],
                max_freq_khz: Some(5_050_000),
                online: true,
            });
        }
        let ryzen = classify_cpu_topology_entries("AMD Ryzen".into(), ryzen_samples, &[], &[]);
        assert!(!ryzen.is_hybrid);
        assert!(ryzen.has_smt);
        assert_eq!(ryzen.p_core_ids, vec![0, 1, 2, 3]);
        assert!(ryzen.e_core_ids.is_empty());
        assert_eq!(ryzen.ht_thread_ids, vec![4, 5, 6, 7]);

        // 4. Live host detection + cpu_affinity_prefs.json persistence roundtrip
        let host = detect_cpu_topology();
        assert!(!host.all_online_ids.is_empty());
        assert!(!host.p_core_ids.is_empty());

        let tmp = env::temp_dir().join(format!("selandia-cpu-aff-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        set_cpu_affinity_pref(&tmp, "steam.desktop", Some(&[0, 1, 2, 3])).unwrap();
        let loaded = load_cpu_affinity_prefs(&tmp);
        assert_eq!(loaded.get("steam.desktop"), Some(&vec![0, 1, 2, 3]));
        set_cpu_affinity_pref(&tmp, "steam.desktop", None).unwrap();
        assert!(!load_cpu_affinity_prefs(&tmp).contains_key("steam.desktop"));
        let _ = fs::remove_dir_all(&tmp);

        // 5. Waydroid container & Android sub-app classifiers + LXC cpuset config editor
        assert!(is_waydroid_container_desktop_id("Waydroid.desktop"));
        assert!(is_waydroid_container_desktop_id("waydroid.desktop"));
        assert!(!is_waydroid_container_desktop_id("waydroid.com.bilibili.azurlane.desktop"));
        assert_eq!(
            waydroid_subapp_android_package("waydroid.com.bilibili.azurlane.desktop").as_deref(),
            Some("com.bilibili.azurlane")
        );
        assert_eq!(waydroid_subapp_android_package("Waydroid.desktop"), None);

        let base_lxc = "lxc.uts.name = waydroid\nlxc.init.cmd = /init\n";
        let pinned = update_waydroid_lxc_cpuset_text(base_lxc, "8-23");
        assert!(pinned.contains("lxc.cgroup2.cpuset.cpus = 8-23\n"));
        let updated = update_waydroid_lxc_cpuset_text(&pinned, "0-7");
        assert!(!updated.contains("8-23"));
        assert!(updated.contains("lxc.cgroup2.cpuset.cpus = 0-7\n"));
        let cleared = update_waydroid_lxc_cpuset_text(&updated, "");
        assert!(!cleared.contains("lxc.cgroup2.cpuset.cpus"));
        assert!(cleared.contains("lxc.init.cmd = /init"));
    }

    #[tokio::test]
    async fn full_os_config_discovery_security_guards_validation_and_polkit_args() {
        let tmp = env::temp_dir().join(format!(
            "selandia-fullos-cfg-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let niri_dir = tmp.join("niri");
        let xdg_dir = tmp.join("home/.config");
        let home_dir = tmp.join("home");
        let etc_dir = tmp.join("etc");
        let bak_dir = tmp.join("backups");
        let outside_file = tmp.join("outside-secret.conf");

        fs::create_dir_all(niri_dir.join("conf")).unwrap();
        fs::create_dir_all(xdg_dir.join("fish")).unwrap();
        fs::create_dir_all(xdg_dir.join("nvim")).unwrap();
        fs::create_dir_all(xdg_dir.join("zed")).unwrap();
        fs::create_dir_all(etc_dir.join("sysctl.d")).unwrap();
        fs::create_dir_all(etc_dir.join("tmpfiles.d")).unwrap();
        fs::create_dir_all(etc_dir.join("modprobe.d")).unwrap();
        fs::create_dir_all(etc_dir.join("udev/rules.d")).unwrap();
        fs::create_dir_all(etc_dir.join("sudoers.d")).unwrap();

        fs::write(niri_dir.join("conf/local.kdl"), "// local overrides\n").unwrap();
        fs::write(xdg_dir.join("fish/config.fish"), "set -gx EDITOR nvim; echo ok\n").unwrap();
        fs::write(xdg_dir.join("nvim/init.lua"), "vim.opt.number = true\n").unwrap();
        fs::write(xdg_dir.join("zed/settings.json"), "{\"theme\":\"Ayu\"}\n").unwrap();
        fs::write(home_dir.join(".bashrc"), "[[ $- != *i* ]] && return\n").unwrap();

        // Curated & dynamically discovered /etc files + forbidden/escaping targets
        fs::write(etc_dir.join("pacman.conf"), "[options]\nColor\nParallelDownloads = 10\n").unwrap();
        fs::write(etc_dir.join("fstab"), "UUID=1234 / btrfs rw 0 1\n").unwrap();
        fs::write(
            etc_dir.join("tmpfiles.d/99-selandia-thp-madvise.conf"),
            "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/99-selandia-studio.conf"),
            "vm.swappiness = 60\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("sysctl.d/50-custom-net.conf"),
            "net.ipv4.tcp_fastopen = 3\n",
        )
        .unwrap();
        fs::write(
            etc_dir.join("udev/rules.d/65-selandia-rgb.rules"),
            "SUBSYSTEM==\"hidraw\", MODE=\"0660\", TAG+=\"uaccess\"\n",
        )
        .unwrap();
        fs::write(etc_dir.join("shadow"), "root:*:19000:0:99999:7:::\n").unwrap();
        fs::write(&outside_file, "secret=1\n").unwrap();
        std::os::unix::fs::symlink(
            &outside_file,
            etc_dir.join("sysctl.d/99-escape.conf"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            etc_dir.join("shadow"),
            etc_dir.join("modprobe.d/shadow.conf"),
        )
        .unwrap();

        let mgr = ConfigFilesManager::new(&niri_dir, &xdg_dir, &bak_dir)
            .with_home_dir(&home_dir)
            .with_etc_root(&etc_dir);
        let cat = mgr.catalog();

        // 1. Niri includes conf/local.kdl & GPU-agnostic env description
        assert!(cat.iter().any(|e| e.id == "niri.local" && e.exists));
        let env_entry = cat.iter().find(|e| e.id == "niri.environment").unwrap();
        assert!(!env_entry.description_en.contains("Arc B580"));
        assert!(!env_entry.description_zh.contains("Arc B580"));

        // 2. DesktopApps dotfiles discovered with exists=true/false accurately
        assert!(cat.iter().any(|e| e.id == "app.fish" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.nvim" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.bashrc" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.zed" && e.exists));
        assert!(cat.iter().any(|e| e.id == "app.yazi" && !e.exists));

        // 3. No Intel-only xe-display-stability.conf when absent; curated not duplicated by scan
        assert!(!cat.iter().any(|e| e.id == "etc.xe_psr"));
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("tmpfiles.d/99-selandia-thp-madvise.conf"))
                .count(),
            1
        );
        assert_eq!(
            cat.iter()
                .filter(|e| e.path == etc_dir.join("sysctl.d/99-selandia-studio.conf"))
                .count(),
            1
        );

        // 4. Dynamic /etc discovery finds safe files, skips escaping/sensitive symlinks
        assert!(cat.iter().any(|e| e.id == "etc.sysctl.50-custom-net.conf" && e.requires_polkit && !e.read_only));
        assert!(cat.iter().any(|e| e.id == "etc.udev.65-selandia-rgb.rules" && e.requires_polkit && !e.read_only));
        assert!(!cat.iter().any(|e| e.id.contains("escape")));
        assert!(!cat.iter().any(|e| e.id.contains("shadow")));

        // 5. Conditional xe-display-stability.conf appears ONLY when file exists (and is deduplicated)
        fs::write(
            etc_dir.join("modprobe.d/xe-display-stability.conf"),
            "options xe enable_psr=0\n",
        )
        .unwrap();
        let cat_with_xe = mgr.catalog();
        assert_eq!(
            cat_with_xe
                .iter()
                .filter(|e| e.path == etc_dir.join("modprobe.d/xe-display-stability.conf"))
                .count(),
            1
        );

        // 6. PlainText / Shell / Lua / JSON / Size validation
        mgr.validate_proposed_content("app.fish", "if test -n \"$HOME\"; echo hi; end\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.nvim", "local x = { a = 1 }; return x\n")
            .await
            .unwrap();
        mgr.validate_proposed_content("app.bashrc", "if [[ -f ~/.bashrc ]]; then echo ok; fi\n")
            .await
            .unwrap();
        assert!(mgr.validate_proposed_content("app.zed", "{bad json").await.is_err());
        assert!(
            mgr.validate_proposed_content("app.bashrc", "bad\0nul")
                .await
                .is_err()
        );
        let oversized = "a".repeat(MAX_CONFIG_FILE_BYTES + 1);
        assert!(mgr.validate_proposed_content("app.bashrc", &oversized).await.is_err());

        // 7. Read-only /etc/fstab rejects validation & undo
        assert!(matches!(
            mgr.validate_proposed_content("etc.fstab", "x").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(matches!(
            mgr.undo_last_change("etc.fstab").await,
            Err(SystemOpsError::PermissionDenied(_))
        ));

        // 8. Polkit staged payload + argv builder (strictly direct `install -Dm0644`, no shell, blocks sensitive paths)
        let staged = write_staged_polkit_file(b"vm.swappiness = 60\n").unwrap();
        let sysctl_entry = mgr.find_entry("etc.sysctl.50-custom-net.conf").unwrap();
        let argv = mgr
            .build_polkit_install_args(&staged.file_path, &sysctl_entry)
            .unwrap();
        assert_eq!(
            argv,
            vec![
                "install".to_string(),
                "-Dm0644".to_string(),
                staged.file_path.to_string_lossy().into_owned(),
                sysctl_entry.path.to_string_lossy().into_owned(),
            ]
        );

        // Forged entry targeting shadow must be rejected!
        let mut forged = sysctl_entry.clone();
        forged.path = etc_dir.join("shadow");
        assert!(matches!(
            mgr.build_polkit_install_args(&staged.file_path, &forged),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        drop(staged);

        // 9. Backup creation & pruning works identically for /etc spec IDs
        let meta = create_config_backup_bytes(&bak_dir, "etc.pacman", b"[options]\nColor\n").unwrap();
        assert!(meta.backup_path.is_file());
        assert_eq!(mgr.list_backups("etc.pacman").len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }
}
