//! XDG MIME default application routing (`xdg-mime`), JSON appearance/language user preferences,
//! and `systemd-timedated` IANA timezone inspection/switching.
//!
//! - **What this file owns**: [`DefaultAppRole`], `query_default_apps`, `set_default_app`,
//!   [`AppearanceConfigFile`], [`LanguageConfigFile`], and timezone helpers.
//! - **Explicitly does NOT own**: Niri KDL configurators (`input_kdl.rs`, `desktop_kdl.rs`).
//! - **Safety invariants**: Validates `.desktop` IDs and IANA timezones against `/usr/share/zoneinfo`,
//!   clamps numeric preferences before atomic writes, and uses interactive Polkit via `zbus`.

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
use crate::system_ops::{SystemOpsError, atomic_write_file, command_in_path, default_true_val};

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
                    .kill_on_drop(true)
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
        crate::fs_safe::read_bytes_bounded_strict(path, 256 * 1024, true)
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
        crate::fs_safe::read_bytes_bounded_strict(path, 256 * 1024, true)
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
