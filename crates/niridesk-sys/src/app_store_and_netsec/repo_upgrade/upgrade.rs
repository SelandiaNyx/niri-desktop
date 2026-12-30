//! Review the unique root snapshot configuration before a full upgrade.
//! The optional first authorization must yield a verified new snapshot in
//! that same configuration. Never downgrade to unprotected mode or retry.
//! The update list remains advisory because pacman refreshes its databases.

use super::guard::build_polkit_system_upgrade_args;
use super::sanitize::{MAX_SNAPSHOT_ID_CHARS, format_output_tail};
use super::{PackageError, PackageOpOutcome};
use crate::cmd_env::resolve_polkit_target;
use crate::os_convergence::snapper_coredump::{
    SnapperConfig, SnapshotIssue, create_upgrade_snapshot, discover_upgrade_root,
};
use crate::polkit::{PkexecError, run_pkexec_async};
use crate::system_ops::{RepositoryUpdateStatus, check_updates};
use std::process::Output;
use std::time::Duration;

#[derive(Debug)]
pub struct SystemUpgradePlan {
    snapshot: Option<SnapperConfig>,
    status: RepositoryUpdateStatus,
    updates: Vec<String>,
}

/// A second authorization may fail after creating a snapshot. Retain its ID
/// so the user can find it even when the package operation never ran.
#[derive(Debug, PartialEq, Eq)]
pub struct UpgradeFailure {
    pub reason: PackageError,
    pub snapshot_created: Option<String>,
}

fn snapshot_error(issue: SnapshotIssue) -> PackageError {
    match issue {
        SnapshotIssue::Cancelled => PackageError::Cancelled,
        SnapshotIssue::AuthFailed => PackageError::Authorization,
        SnapshotIssue::Changed => PackageError::Changed,
        SnapshotIssue::ListUnavailable => PackageError::SnapshotListUnavailable,
        SnapshotIssue::Missing
        | SnapshotIssue::Unavailable
        | SnapshotIssue::InvalidReport
        | SnapshotIssue::TimedOut
        | SnapshotIssue::InvalidDescription => PackageError::SnapshotUnavailable,
        // The creation backend maps any missing evidence *after* dispatch
        // to CreateUnconfirmed. The user may already have a new snapshot.
        _ => PackageError::SnapshotUnverified,
    }
}

fn verified_number(id: u32) -> Result<String, PackageError> {
    let number = id.to_string();
    // Zero refers to the live filesystem, never to a recovery point.
    if id == 0 || number.len() > MAX_SNAPSHOT_ID_CHARS {
        return Err(PackageError::SnapshotUnverified);
    }
    Ok(number)
}

async fn run_upgrade() -> Result<Output, PkexecError> {
    // A full upgrade may spend a long time downloading packages and rebuilding
    // kernels. Keep a separate deadline from the shorter read-only probes.
    run_pkexec_async(
        &build_polkit_system_upgrade_args(),
        Duration::from_secs(7200),
        "pacman full system upgrade",
    )
    .await
}

pub(super) async fn prepare_upgrade(
    protect: bool,
    list: bool,
) -> Result<SystemUpgradePlan, PackageError> {
    resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
    let snapshot = if protect {
        Some(discover_upgrade_root().await.map_err(snapshot_error)?)
    } else {
        None
    };
    let (status, updates) = check_updates(list).await;
    Ok(SystemUpgradePlan {
        snapshot,
        status,
        updates,
    })
}

/// Only call on an explicit user request. May contact configured repository mirrors
/// through checkupdates, which never synchronizes the live package database.
pub async fn preview_system_upgrade(protect: bool) -> Result<SystemUpgradePlan, PackageError> {
    prepare_upgrade(protect, true).await
}

impl SystemUpgradePlan {
    pub fn snapshot_config(&self) -> Option<&str> {
        self.snapshot.as_ref().map(SnapperConfig::name)
    }

    pub fn check_status(&self) -> RepositoryUpdateStatus {
        self.status
    }

    pub fn updates(&self) -> &[String] {
        &self.updates
    }

    pub async fn apply_via_polkit(self) -> Result<PackageOpOutcome, UpgradeFailure> {
        self.apply_with(create_upgrade_snapshot, run_upgrade).await
    }

    // Keep the second operation lazy. A failed snapshot check must return
    // before a pacman future can even be constructed. Both operations are
    // single-use; tests provide in-memory stand-ins for these exact boundaries.
    async fn apply_with<S, U>(
        self,
        snapshot: impl FnOnce(SnapperConfig) -> S,
        upgrade: impl FnOnce() -> U,
    ) -> Result<PackageOpOutcome, UpgradeFailure>
    where
        S: Future<Output = Result<u32, SnapshotIssue>>,
        U: Future<Output = Result<Output, PkexecError>>,
    {
        let snapshot_created = match self.snapshot {
            None => None,
            Some(config) => Some(
                snapshot(config)
                    .await
                    .map_err(snapshot_error)
                    .and_then(verified_number)
                    .map_err(|reason| UpgradeFailure {
                        reason,
                        snapshot_created: None,
                    })?,
            ),
        };
        let cap = upgrade().await.map_err(|reason| UpgradeFailure {
            reason: reason.into(),
            snapshot_created: snapshot_created.clone(),
        })?;
        if let Some(code @ (126 | 127)) = cap.status.code() {
            return Err(UpgradeFailure {
                reason: PkexecError::from_exit(code, "").into(),
                snapshot_created,
            });
        }
        let success = cap.status.success();
        let output_tail = format_output_tail(&cap.stdout, &cap.stderr);
        let summary = if success {
            "Completed full system upgrade".to_owned()
        } else {
            format!("System upgrade exited with status {}", cap.status)
        };
        Ok(PackageOpOutcome {
            success,
            snapshot_created,
            summary,
            output_tail,
        })
    }
}

#[cfg(test)]
mod tests;
