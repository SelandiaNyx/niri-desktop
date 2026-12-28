//! User-requested system upgrade. Resolve a Snapper configuration by its actual
//! subvolume, revalidate it just before authorization, then require a positive
//! snapshot number. No implicit unprotected retry. The update list is advisory
//! because pacman refreshes its own databases during the full upgrade.

use super::guard::{build_polkit_system_upgrade_args, snapshot_args};
use super::sanitize::{MAX_SNAPSHOT_ID_CHARS, format_output_tail};
use super::transaction::probe_command;
use super::{PackageError, PackageOpOutcome};
use crate::cmd_env::resolve_polkit_target;
use crate::polkit::{run_command_output_bounded_async, run_pkexec_async, run_pkexec_strict_async};
use crate::system_ops::{RepositoryUpdateStatus, check_updates};
use crate::systemd_ctrl::is_safe_snapper_config_name;
use std::time::Duration;

const MAX_CONFIG_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub struct SystemUpgradePlan {
    snapshot: Option<String>,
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

fn root_config(bytes: &[u8]) -> Option<String> {
    if bytes.len() >= MAX_CONFIG_BYTES {
        return None;
    }
    let root: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let rows = root.get("configs")?.as_array()?;
    let mut seen = std::collections::HashSet::new();
    let mut found = None;
    for row in rows {
        let name = row.get("config")?.as_str()?;
        if !seen.insert(name) {
            return None;
        }
        if row.get("subvolume")?.as_str()? == "/" {
            // Only the unambiguous configuration for / may be passed as a
            // privileged command argument. Names such as "root" alone do not
            // prove that a configuration targets the root filesystem.
            if found.is_some() || !is_safe_snapper_config_name(name) {
                return None;
            }
            found = Some(name.to_owned());
        }
    }
    found
}

async fn discover_root() -> Result<String, PackageError> {
    let missing = PackageError::SnapshotUnavailable;
    let executable = resolve_polkit_target("snapper").ok_or(missing.clone())?;
    let mut cmd = probe_command(&executable);
    cmd.args(["--jsonout", "list-configs", "--columns", "config,subvolume"]);
    let out = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(5),
        MAX_CONFIG_BYTES,
        "snapper list-configs",
    )
    .await
    .map_err(|_| missing.clone())?;
    if !out.status.success() {
        return Err(missing);
    }
    root_config(&out.stdout).ok_or(missing)
}

fn snapshot_number(bytes: &[u8]) -> Result<String, PackageError> {
    let invalid = PackageError::SnapshotUnverified;
    let raw = std::str::from_utf8(bytes)
        .map_err(|_| invalid.clone())?
        .trim_end_matches(['\n', '\r']);
    if raw.len() > MAX_SNAPSHOT_ID_CHARS || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid);
    }
    // Number 0 means the live filesystem, not a recovery point.
    raw.parse::<u32>()
        .ok()
        .filter(|id| *id != 0)
        .map(|id| id.to_string())
        .ok_or(invalid)
}

pub(super) async fn prepare_upgrade(
    protect: bool,
    list: bool,
) -> Result<SystemUpgradePlan, PackageError> {
    resolve_polkit_target("pacman").ok_or(PackageError::Unavailable)?;
    let snapshot = if protect {
        Some(discover_root().await?)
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
        self.snapshot.as_deref()
    }

    pub fn check_status(&self) -> RepositoryUpdateStatus {
        self.status
    }

    pub fn updates(&self) -> &[String] {
        &self.updates
    }

    async fn protect(&self) -> Result<Option<String>, PackageError> {
        let Some(config) = &self.snapshot else {
            return Ok(None);
        };
        if discover_root().await? != *config {
            return Err(PackageError::Changed);
        }
        let result = run_pkexec_strict_async(
            &snapshot_args(config),
            Duration::from_secs(120),
            "snapper pre-upgrade snapshot",
        )
        .await
        .map_err(|err| match PackageError::from(err) {
            PackageError::Failed => PackageError::SnapshotUnverified,
            other => other,
        })?;
        snapshot_number(&result.stdout).map(Some)
    }

    pub async fn apply_via_polkit(self) -> Result<PackageOpOutcome, UpgradeFailure> {
        let snapshot_created = self.protect().await.map_err(|reason| UpgradeFailure {
            reason,
            snapshot_created: None,
        })?;
        // An actual full upgrade can spend many minutes downloading packages
        // and rebuilding kernels. Keep a separate deadline from read-only probes.
        let cap = run_pkexec_async(
            &build_polkit_system_upgrade_args(),
            Duration::from_secs(7200),
            "pacman full system upgrade",
        )
        .await
        .map_err(|reason| UpgradeFailure {
            reason: reason.into(),
            snapshot_created: snapshot_created.clone(),
        })?;
        if let Some(code @ (126 | 127)) = cap.status.code() {
            return Err(UpgradeFailure {
                reason: crate::polkit::PkexecError::from_exit(code, "").into(),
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
mod tests {
    use super::*;

    #[test]
    fn resolves_the_subvolume_instead_of_guessing_from_config_name() {
        let sample = br#"{"configs":[{"config":"root","subvolume":"/home"},{"config":"main-disk","subvolume":"/"}]}"#;
        assert_eq!(root_config(sample).as_deref(), Some("main-disk"));
        for bytes in [
            r#"{"configs":[{"config":"root","subvolume":"/home"}]}"#,
            r#"{"configs":[{"config":"root"}]}"#,
            r#"{"configs":[{"config":"--bad","subvolume":"/"}]}"#,
            r#"{"configs":[{"config":"sys","subvolume":"/"},{"config":"sys","subvolume":"/home"}]}"#,
            r#"{"configs":[{"config":"sys","subvolume":"/"},{"config":"other","subvolume":"/"}]}"#,
        ] {
            assert!(root_config(bytes.as_bytes()).is_none());
        }
        assert!(root_config(&vec![0; MAX_CONFIG_BYTES]).is_none());
    }

    #[test]
    fn only_a_positive_snapshot_number_unblocks_the_upgrade() {
        assert_eq!(snapshot_number(b"82\n").unwrap(), "82");
        for s in [
            "0",
            "00",
            "",
            "+1",
            "-2",
            "snap 42",
            "2\n3",
            "1\0",
            "4294967296",
        ] {
            assert_eq!(
                snapshot_number(s.as_bytes()),
                Err(PackageError::SnapshotUnverified)
            );
        }
    }
}
