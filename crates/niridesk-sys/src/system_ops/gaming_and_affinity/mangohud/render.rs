//! Pure MangoHud 0.8+ configuration renderer for the 4 curated display presets.
//!
//! - **What this file owns**: [`render_mangohud_config`], emitting clean preset directives,
//!   corner placement, sanitized dynamic `pci_dev=`, and preserved custom user overrides.
//! - **Explicitly does NOT own**: config parsing (`parse.rs`), GPU discovery
//!   (`niridesk_sys::hardware`), or filesystem writes (`io.rs`).
//! - **Safety invariant**: `pci_dev` must match a real PCI DBDF (`DDDD:BB:DD.F` with 4..=8 hex
//!   domain digits, or short `BB:DD.F`) and 3-bit function `0..=7`, preventing directive/newline
//!   injection and rejecting malformed punctuation-only strings in `MangoHud.conf`.

use super::parse::extract_preserved_mangohud_overrides;
use super::types::{MangoHudPosition, MangoHudPreset};

/// Return `true` when `s` matches a real PCI BDF in full (`DDDD:BB:DD.F`, domain 4..=8 hex digits)
/// or short (`BB:DD.F`) form with ASCII hex digits and PCI function `0..=7`.
fn is_valid_pci_bdf(s: &str) -> bool {
    if crate::hardware::parse_pci_bdf(s).is_some() {
        return true;
    }
    // Short form without PCI domain: `BB:DD.F` (e.g. `03:00.0`).
    let Some((bus, dev_fn)) = s.split_once(':') else {
        return false;
    };
    let Some((dev, func)) = dev_fn.split_once('.') else {
        return false;
    };
    bus.len() == 2
        && bus.bytes().all(|b| b.is_ascii_hexdigit())
        && dev.len() == 2
        && dev.bytes().all(|b| b.is_ascii_hexdigit())
        && func.len() == 1
        && matches!(func.as_bytes()[0], b'0'..=b'7')
}

/// Validate a PCI BDF string strictly (`DDDD:BB:DD.F` or `BB:DD.F`, len `7..=16`) to prevent
/// injection and reject malformed or punctuation-only values.
pub(super) fn sanitize_pci_dev(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim)
        .filter(|s| (7..=16).contains(&s.len()) && is_valid_pci_bdf(s))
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

    // Only emit syntactically valid PCI BDF characters to prevent directive/newline injection.
    let clean_pci = sanitize_pci_dev(pci_dev);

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
