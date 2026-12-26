//! Pure parser for `MangoHud.conf` preset detection and user-override preservation.
//!
//! - **What this file owns**: [`parse_mangohud_config`] and the allowlist extractor
//!   `extract_preserved_mangohud_overrides` for non-style timing/hotkey/font directives.
//! - **Explicitly does NOT own**: config rendering (`render.rs`) or filesystem I/O (`io.rs`).
//! - **Parsing invariant**: Prefers the explicit `preset=<slug>` header marker written by
//!   NiriDesk Studio; when absent (unmanaged/legacy files), infers the closest preset from
//!   enabled (`!= 0` / `!= false`) feature flags while ignoring commented-out directives.

use std::collections::HashSet;

use super::super::has_control_or_bidi;
use super::render::sanitize_pci_dev;
use super::types::{MangoHudPosition, MangoHudPreset};

/// Hard ceiling matching the 23 unique keys accepted by `is_preserved_mangohud_override_key`.
/// Because `seen` deduplicates case-insensitively, `kept.len()` cannot exceed this allowlist size;
/// stopping at 23 lets the parser exit early once every allowed override has been collected.
pub(super) const MAX_MANGOHUD_OVERRIDES: usize = 23;
const MAX_MANGOHUD_OVERRIDE_BYTES: usize = 512;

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
                if let Some(clean) = sanitize_pci_dev(val_opt) {
                    pci_dev = Some(clean.to_string());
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

fn is_valid_override_value(key_lower: &str, val_opt: Option<&str>) -> bool {
    let Some(val) = val_opt else {
        return true;
    };
    match key_lower {
        "font_size" => val.parse::<f64>().is_ok_and(|v| v.is_finite() && (6.0..=96.0).contains(&v)),
        "font_scale" => {
            val.parse::<f64>().is_ok_and(|v| v.is_finite() && (0.25..=4.0).contains(&v))
        }
        "fps_limit" => {
            let mut count = 0_usize;
            val.split(',').all(|part| {
                count += 1;
                count <= 16 && part.trim().parse::<u32>().is_ok_and(|n| n <= 10_000)
            }) && count > 0
        }
        _ => true,
    }
}

/// Extract deduplicated non-style user override lines (timing, hotkeys, fonts, logging)
/// from an existing `MangoHud.conf` so switching presets never discards custom tuning.
pub(super) fn extract_preserved_mangohud_overrides(raw: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        if kept.len() >= MAX_MANGOHUD_OVERRIDES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.len() > MAX_MANGOHUD_OVERRIDE_BYTES
            || has_control_or_bidi(trimmed)
        {
            continue;
        }
        let (key_raw, val_opt) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (trimmed, None),
        };
        let key = key_raw.to_ascii_lowercase();
        if is_preserved_mangohud_override_key(&key)
            && is_valid_override_value(&key, val_opt)
            && seen.insert(key)
        {
            kept.push(trimmed.to_string());
        }
    }
    kept
}
