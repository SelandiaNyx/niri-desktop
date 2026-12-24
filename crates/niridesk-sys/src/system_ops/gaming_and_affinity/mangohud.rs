//! MangoHud 0.8+ 4-preset overlay manager (`~/.config/MangoHud/MangoHud.conf`).
//!
//! - **What this file owns**: [`MangoHudPreset`], [`MangoHudPosition`], [`MangoHudStatus`],
//!   parsing, rendering (preserving custom timing/hotkey/font directives), and atomic writes.
//! - **Explicitly does NOT own**: GPU driver discovery (`niridesk_sys::hardware`) or per-app
//!   launch recipes (`device_tree.rs`).

use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hardware::discover_gpus;
use crate::system_ops::{SystemOpsError, atomic_write_file, command_in_path};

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
        "# Managed by NiriDesk Studio (preset={}; Display Style Only — timing left to game/Steam/Lutris)",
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
    let raw = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false).ok();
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
    let existing_raw = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false).ok();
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
