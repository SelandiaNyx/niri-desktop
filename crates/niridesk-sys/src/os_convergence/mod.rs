//! Wave E All-in-One OS convergence backends (`niridesk-sys::os_convergence`).
//!
//! - **What this module owns**:
//!   - `snapper_coredump`: Snapper/Btrfs file-level diff & restore + `systemd-coredump` inspector.
//!   - `users_biometrics_locale`: Pure-`libc` multi-user/group governance, `fprintd` PAM drop-in,
//!     and lossless `/etc/locale.conf` + `/etc/vconsole.conf` management.
//!   - `firmware_usb_trust`: Pure-`zbus` `org.freedesktop.fwupd` health + sysfs TB/USB trust scanner.
//!   - `media_privacy`: Zero-subprocess V4L2 camera & ALSA capture privacy shield + `98-niridesk-camera-block.conf`.
//!   - `cups_printers`: Pure-Rust RFC 8010/8011 IPP 2.0 client over `/run/cups/cups.sock`.
//!   - `wakeup_sources`: `/proc/acpi/wakeup` & USB `power/wakeup` control + persistent udev/tmpfiles rules.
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

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fs_safe;
use crate::polkit::{PkexecError, run_pkexec_sync};
use crate::system_ops::{SystemOpsError, create_config_backup_bytes};

pub use accessibility::*;
pub use cups_printers::*;
pub use firmware_usb_trust::*;
pub use media_privacy::*;
pub use oobe::*;
pub use power_endurance::*;
pub use rail_layout::*;
pub use snapper_coredump::*;
pub use users_biometrics_locale::*;
pub use wakeup_sources::*;

pub(super) fn map_pkexec_err(err: PkexecError) -> SystemOpsError {
    match err {
        PkexecError::NotFound => SystemOpsError::CommandFailed("pkexec is not installed".into()),
        PkexecError::Dismissed => SystemOpsError::PermissionDenied("Polkit cancelled".into()),
        PkexecError::AuthOrExecFailed(m) => SystemOpsError::PermissionDenied(m),
        PkexecError::TimedOut { timeout_secs, label } => {
            SystemOpsError::CommandFailed(format!("{label} timed out after {timeout_secs}s"))
        }
        PkexecError::Io(e) => SystemOpsError::Io(e),
        PkexecError::CommandFailed { detail, .. } => SystemOpsError::CommandFailed(detail),
    }
}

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

/// Atomically install `content` into `dest` (`0o644`) via Polkit after backing up any existing file.
pub(super) fn polkit_install_bytes(
    spec_id: &str,
    dest: &Path,
    content: &[u8],
    mode: &str,
    label: &str,
) -> Result<(), SystemOpsError> {
    backup_existing_file(spec_id, dest);
    let stage_dir = fs_safe::private_runtime_or_temp_dir("os-conv-stage")?;
    let stage_file = stage_dir.join(format!(
        "stage-{}-{}.tmp",
        std::process::id(),
        dest.file_name().and_then(|s| s.to_str()).unwrap_or("conf")
    ));
    fs_safe::atomic_write_bytes_strict(&stage_file, content, 0o600, true)?;
    let args = vec![
        "install".to_string(),
        "-D".to_string(),
        "-m".to_string(),
        mode.to_string(),
        "--".to_string(),
        stage_file.to_string_lossy().into_owned(),
        dest.to_string_lossy().into_owned(),
    ];
    let res = run_pkexec_sync(&args, Duration::from_secs(20), label);
    let _ = fs::remove_file(&stage_file);
    let out = res.map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "{label} failed: {stderr}"
        )));
    }
    Ok(())
}
