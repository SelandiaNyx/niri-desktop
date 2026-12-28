//! Common package result type and compatibility entry points. The dedicated
//! install, removal and upgrade modules own the preview and execution policy.
//! Do not add alternate paths that bypass validation or authentication here.

use super::guard::{build_polkit_install_packages_args, build_polkit_uninstall_packages_args};
use crate::system_ops::SystemOpsError;
use serde::{Deserialize, Serialize};

/// Outcome returned after a privileged package installation, removal, or system upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageOpOutcome {
    pub success: bool,
    pub snapshot_created: Option<String>,
    pub summary: String,
    pub output_tail: String,
}

/// Install official Arch packages via Polkit using
/// `pkexec pacman -S --needed --noconfirm -- <pkgs>` (never partial-upgrade `-Sy`), with a
/// `600s` timeout.
pub async fn install_official_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    // Keep legacy callers on the same two-pass path, without an implicit system upgrade.
    build_polkit_install_packages_args(packages)?;
    let plan = super::preview_package_install(packages)
        .await
        .map_err(super::PackageError::into_system_error)?;
    plan.apply_via_polkit()
        .await
        .map_err(super::PackageError::into_system_error)
}

/// Uninstall non-core Arch packages via Polkit using `pkexec pacman -R --noconfirm -- <pkgs>`
/// (strictly `-R`, never `-Rns`, and blocks all [`super::is_protected_core_package`] packages).
pub async fn uninstall_packages_via_polkit(
    packages: &[String],
) -> Result<PackageOpOutcome, SystemOpsError> {
    // Preserve the public compatibility entry point while routing every execution through
    // the same core guard, exact-target check and second simulation as Studio.
    build_polkit_uninstall_packages_args(packages)?;
    let plan = super::preview_package_removal(packages, super::RemovalScope::Selected)
        .await
        .map_err(super::PackageError::into_system_error)?;
    plan.apply_via_polkit()
        .await
        .map_err(super::PackageError::into_system_error)
}

/// A requested root snapshot is a prerequisite. Callers must explicitly pass
/// false for upgrades without a snapshot. This path does not add a network check.
pub async fn run_safe_system_upgrade_via_polkit(
    create_snapper_snapshot: bool,
) -> Result<PackageOpOutcome, SystemOpsError> {
    let plan = super::upgrade::prepare_upgrade(create_snapper_snapshot, false)
        .await
        .map_err(super::PackageError::into_system_error)?;
    plan.apply_via_polkit()
        .await
        .map_err(|err| err.reason.into_system_error())
}
