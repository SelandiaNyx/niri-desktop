//! Privileged Polkit Package Install, Safe Removal, and Snapper-Backed Full System Upgrade
//! for `app_store_and_netsec::repo_upgrade`.
//!
//! - **What this file owns**:
//!   - `PackageOpOutcome` result model.
//!   - `install_official_packages_via_polkit` (`pacman -Syu --needed --noconfirm -- <pkgs>`).
//!   - `uninstall_packages_via_polkit` (`pacman -Rn --noconfirm -- <pkgs>`, blocking core OS pkgs).
//!   - `run_safe_system_upgrade_via_polkit` (optional Snapper `root` pre-snapshot + `pacman -Syu`).
//! - **Explicitly does NOT touch**: Live search/parsing (`search`), validation rules (`guard`),
//!   or direct `/etc` configuration edits.
//! - **Safety & fault-isolation boundaries**:
//!   - All privileged calls flow through `run_pkexec_captured` / `run_pkexec_strict` (`env_clear()`,
//!     timeout, bounded output, distinct `126` vs `127` exit classification).
//!   - `snapper_has_root_config` runs bounded `env_clear()` output capture (`64 KiB` cap) and
//!     degrades gracefully to `false` when Snapper or a `root` config is absent.

use std::fs;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::app_store_and_netsec::{
    POLKIT_SHORT_TIMEOUT, SHORT_PROBE_TIMEOUT, command_in_path, run_pkexec_captured,
    run_pkexec_strict,
};
use crate::polkit::{SANITIZED_PKEXEC_PATH, run_command_output_bounded_async};
use crate::system_ops::SystemOpsError;
use crate::systemd_ctrl::parse_snapper_configs_json;

use super::guard::{
    build_polkit_install_packages_args, build_polkit_snapper_pre_upgrade_args,
    build_polkit_system_upgrade_args, build_polkit_uninstall_packages_args,
};
use super::sanitize::{MAX_SNAPSHOT_ID_CHARS, format_output_tail, sanitize_single_line};

const SNAPPER_ROOT_CONFIG_PATH: &str = "/etc/snapper/configs/root";
const POLKIT_PACKAGE_OP_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_SNAPPER_PROBE_BYTES: usize = 64 * 1024;

/// Outcome returned after a privileged package installation, removal, or system upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageOpOutcome {
    pub success: bool,
    pub snapshot_created: Option<String>,
    pub summary: String,
    pub output_tail: String,
}

/// Install official Arch packages via Polkit using
/// `pkexec pacman -Syu --needed --noconfirm -- <pkgs>` (never partial-upgrade `-Sy`), with a
/// `600s` timeout.
pub async fn install_official_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_install_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(5);
    let cap = run_pkexec_captured(
        &args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman official package install",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Installed/synced {count} official package(s)")
    } else {
        format!("pacman install exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

/// Uninstall non-core Arch packages via Polkit using `pkexec pacman -Rn --noconfirm -- <pkgs>`
/// (strictly `-Rn`, never `-Rns`, and blocks all [`super::is_protected_core_package`] packages).
pub async fn uninstall_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    let args = build_polkit_uninstall_packages_args(packages)?;
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }
    let count = args.len().saturating_sub(4);
    let cap = run_pkexec_captured(&args, POLKIT_PACKAGE_OP_TIMEOUT, "pacman package removal")
        .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = if cap.success {
        format!("Uninstalled {count} package(s) cleanly")
    } else {
        format!("pacman uninstall exited with status {}", cap.code)
    };
    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created: None,
        summary,
        output_tail,
    })
}

async fn snapper_has_root_config() -> bool {
    if !command_in_path("snapper") {
        return false;
    }
    let mut cmd = Command::new("snapper");
    cmd.args(["--jsonout", "list-configs"])
        .env_clear()
        .env("PATH", SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");

    if let Ok(out) = run_command_output_bounded_async(
        cmd,
        SHORT_PROBE_TIMEOUT,
        MAX_SNAPPER_PROBE_BYTES,
        "snapper list-configs",
    )
    .await
        && out.status.success()
    {
        let configs = parse_snapper_configs_json(&String::from_utf8_lossy(&out.stdout));
        if configs.iter().any(|c| c == "root") {
            return true;
        }
    }
    // Fallback if `/etc/snapper/configs` requires root to read config contents but the node exists.
    fs::metadata(SNAPPER_ROOT_CONFIG_PATH).is_ok()
}

/// Perform a full Arch Linux system upgrade (`pkexec pacman -Syu --noconfirm`), optionally creating
/// a Snapper `root` pre-upgrade snapshot first when `snapper` and a `root` config exist.
pub async fn run_safe_system_upgrade_via_polkit(
    create_snapper_snapshot: bool,
) -> Result<PackageOpOutcome, SystemOpsError> {
    if !command_in_path("pacman") {
        return Err(SystemOpsError::CommandFailed(
            "pacman is not available in PATH".into(),
        ));
    }

    let mut snapshot_created: Option<String> = None;
    if create_snapper_snapshot && snapper_has_root_config().await {
        let snap_args = build_polkit_snapper_pre_upgrade_args();
        let snap_num =
            run_pkexec_strict(&snap_args, POLKIT_SHORT_TIMEOUT, "snapper pre-upgrade snapshot")
                .await?;
        let cleaned = sanitize_single_line(&snap_num, MAX_SNAPSHOT_ID_CHARS);
        if !cleaned.is_empty() {
            snapshot_created = Some(cleaned);
        }
    }

    let upgrade_args = build_polkit_system_upgrade_args();
    let cap = run_pkexec_captured(
        &upgrade_args,
        POLKIT_PACKAGE_OP_TIMEOUT,
        "pacman full system upgrade",
    )
    .await?;
    let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
    let summary = match (cap.success, snapshot_created.as_deref()) {
        (true, Some(id)) => {
            format!("Created Snapper root snapshot #{id} and completed system upgrade")
        }
        (true, None) => "Completed full system upgrade".to_string(),
        (false, Some(id)) => format!(
            "Created Snapper root snapshot #{id}, but system upgrade exited with status {}",
            cap.code
        ),
        (false, None) => format!("System upgrade exited with status {}", cap.code),
    };

    Ok(PackageOpOutcome {
        success: cap.success,
        snapshot_created,
        summary,
        output_tail,
    })
}
