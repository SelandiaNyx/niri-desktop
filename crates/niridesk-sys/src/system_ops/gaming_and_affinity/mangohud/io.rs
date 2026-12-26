//! XDG path resolution, bounded `fs_safe` probing, dynamic GPU `pci_dev` fallback,
//! and atomic writes for `~/.config/MangoHud/MangoHud.conf`.
//!
//! - **What this file owns**: [`default_mangohud_config_path`], [`probe_mangohud_status_at`],
//!   [`probe_mangohud_status`], [`apply_mangohud_preset_at`], and [`apply_mangohud_preset`].
//! - **Explicitly does NOT own**: config parsing (`parse.rs`), rendering (`render.rs`),
//!   or DRM enumeration internals (`niridesk_sys::hardware::discover_gpus`).
//! - **Safety invariant**: Reads use `fs_safe::read_string_bounded_strict` (256 KiB cap,
//!   symlink rejection) to prevent symlink traversal and unbounded memory reads; writes
//!   are committed atomically with mode `0o644` and symlink rejection via `fs_safe::atomic_write_bytes_strict`.

use std::env;
use std::path::{Path, PathBuf};

use super::super::sanitize_single_line_text;
use crate::hardware::discover_gpus;
use crate::system_ops::{SystemOpsError, command_in_path};

use super::parse::parse_mangohud_config;
use super::render::{render_mangohud_config, sanitize_pci_dev};
use super::types::{MangoHudPosition, MangoHudPreset, MangoHudStatus};

/// Strict byte ceiling for reading user-managed `MangoHud.conf`.
const MAX_MANGOHUD_CONFIG_BYTES: usize = 256 * 1024;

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

/// Probe MangoHud installation and read active preset from a specific config path.
pub fn probe_mangohud_status_at(path: &Path) -> MangoHudStatus {
    let installed = command_in_path("mangohud");
    let raw = crate::fs_safe::read_string_bounded_strict(path, MAX_MANGOHUD_CONFIG_BYTES, true)
        .ok();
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
    let existing_raw =
        crate::fs_safe::read_string_bounded_strict(path, MAX_MANGOHUD_CONFIG_BYTES, true).ok();
    let existing_pci = existing_raw
        .as_deref()
        .and_then(|raw| parse_mangohud_config(raw).2);

    // Precedence: explicit caller choice -> existing config -> dynamically probed primary GPU.
    let resolved_pci = sanitize_pci_dev(preferred_pci_dev)
        .map(ToOwned::to_owned)
        .or(existing_pci)
        .or_else(|| {
            discover_gpus()
                .into_iter()
                .next()
                .and_then(|g| sanitize_pci_dev(Some(&g.pci_bdf)).map(ToOwned::to_owned))
        })
        .map(|s| sanitize_single_line_text(&s, 32))
        .filter(|s| !s.is_empty());

    let rendered = render_mangohud_config(
        preset,
        position,
        resolved_pci.as_deref(),
        existing_raw.as_deref(),
    );
    // Reject symlink targets at write time to match the `reject_symlink = true` read guards
    // above and prevent silently overwriting a symlinked config with freshly rendered defaults.
    crate::fs_safe::atomic_write_bytes_strict(path, rendered.as_bytes(), 0o644, true)?;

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
