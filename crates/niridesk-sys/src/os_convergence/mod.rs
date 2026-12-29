//! OS integration backends (`niridesk-sys::os_convergence`).
//!
//! - **What this module owns**:
//!   - `snapper_coredump`: Snapper/Btrfs file-level diff & restore + `systemd-coredump` inspector.
//!   - `users_biometrics_locale`: Local account governance, passive `fprintd` PAM checks,
//!     with system language and console settings handled by `config_manager::regional`.
//!   - `firmware_usb_trust`: Pure-`zbus` `org.freedesktop.fwupd` health + sysfs TB/USB trust scanner.
//!   - `media_privacy`: Zero-subprocess V4L2 camera & ALSA capture privacy shield + `98-niridesk-camera-block.conf`.
//!   - `cups_printers`: Pure-Rust RFC 8010/8011 IPP 2.0 client over `/run/cups/cups.sock`.
//!   - `power_endurance`: opt-in telemetry and a reviewed per-controller platform profile.
//!   - `wakeup_sources`: explicit, read-only ACPI wake table and historical policy warning.
//! - **Explicitly does NOT own**: GTK widgets (`niridesk-studio`), Polkit UI (`niridesk-shell`),
//!   or legacy `65`/`66`/`99` drop-in files owned by sibling modules.
//! - **Safety invariants**: Zero new crates, zero C bindings, zero hardcoded paths/usernames;
//!   every privileged write backs up first and executes exclusively via `crate::polkit`.

pub mod accessibility;
pub mod cups_printers;
pub mod firmware_usb_trust;
pub mod media_privacy;
pub mod oobe;
pub mod power_endurance;
pub mod rail_layout;
pub mod snapper_coredump;
pub mod users_biometrics_locale;
pub mod wakeup_sources;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use crate::fs_safe;
use crate::system_ops::{SystemOpsError, create_config_backup_bytes};

pub use accessibility::*;
pub use cups_printers::*;
pub use firmware_usb_trust::*;
pub use media_privacy::*;
pub use oobe::*;
pub use rail_layout::*;
pub use snapper_coredump::*;
pub use users_biometrics_locale::*;
pub use wakeup_sources::*;

pub(super) fn backups_root() -> Result<PathBuf, SystemOpsError> {
    let state = fs_safe::resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?;
    Ok(state.join("niridesk/config-backups"))
}

pub(super) fn backup_existing_file(spec_id: &str, path: &Path) {
    if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(path, 1024 * 1024, false)
        && let Ok(root) = backups_root()
    {
        let _ = create_config_backup_bytes(&root, spec_id, &bytes);
    }
}
