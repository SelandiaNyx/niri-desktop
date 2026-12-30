//! Shared boundaries for local pacman previews and explicit, reviewed Polkit operations.
//! Use the same executable and locale for probes and writes. No database refresh,
//! terminal, user shell, plugin subprocess or raw diagnostic text reaches the dialog.

use std::path::Path;
use std::time::Duration;

use super::PackageOpOutcome;
use super::sanitize::format_output_tail;
use crate::polkit::{self, PkexecError};
use crate::system_ops::SystemOpsError;

pub(super) const PREVIEW_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum PackageError {
    #[error("invalid package selection")]
    Invalid,
    #[error("protected package")]
    Protected,
    #[error("package transaction changed")]
    Changed,
    #[error("dependency required by {0}")]
    RequiredBy(String),
    #[error("pacman could not verify the requested operation")]
    Blocked,
    #[error("the system needs a full upgrade before installing new packages")]
    NeedsUpgrade,
    #[error("a selected package is already installed")]
    AlreadyInstalled,
    #[error("the configured repositories could not resolve the selected package")]
    Repository,
    #[error("paccache is not installed")]
    CacheToolMissing,
    #[error("no old packages to prune")]
    CacheEmpty,
    #[error("cannot verify package cache directories or contents")]
    CacheUnverified,
    #[error("no verified Snapper configuration for the root filesystem")]
    SnapshotUnavailable,
    #[error("the current user could not read the root snapshot list")]
    SnapshotListUnavailable,
    #[error("could not verify creation of the pre-upgrade root snapshot")]
    SnapshotUnverified,
    #[error("pacman or pkexec unavailable")]
    Unavailable,
    #[error("pacman or pkexec timed out")]
    TimedOut,
    #[error("authorization dismissed")]
    Cancelled,
    #[error("authorization or helper failed")]
    Authorization,
    #[error("package transaction failed")]
    Failed,
}

impl PackageError {
    pub(super) fn into_system_error(self) -> SystemOpsError {
        match self {
            Self::Invalid => SystemOpsError::Validation(self.to_string()),
            Self::Protected | Self::Cancelled => SystemOpsError::PermissionDenied(self.to_string()),
            _ => SystemOpsError::CommandFailed(self.to_string()),
        }
    }
}

impl From<PkexecError> for PackageError {
    fn from(error: PkexecError) -> Self {
        match error {
            PkexecError::Dismissed => Self::Cancelled,
            PkexecError::AuthOrExecFailed(_) => Self::Authorization,
            PkexecError::TimedOut { .. } => Self::TimedOut,
            PkexecError::NotFound | PkexecError::Io(_) => Self::Unavailable,
            PkexecError::CommandFailed { .. } => Self::Failed,
        }
    }
}

pub(super) fn probe_command(executable: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(executable);
    cmd.env_clear()
        .env("PATH", polkit::SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    cmd
}

/// A bounded pipe reader can return a perfectly parseable prefix. Reject the entire
/// response on saturation or a partial final record, including a missing line feed.
/// Only callers that explicitly handle an empty result may accept zero records.
pub(super) fn complete_records(bytes: Vec<u8>, limit: usize) -> Result<String, PackageError> {
    if bytes.len() >= limit || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
        return Err(PackageError::Blocked);
    }
    String::from_utf8(bytes).map_err(|_| PackageError::Blocked)
}

/// All actions reach this point only after checking the original plan a second time.
/// Strict execution preserves dismissal (126) versus failed authorization (127).
pub(super) async fn execute(
    args: &[String],
    label: &'static str,
    summary: String,
) -> Result<PackageOpOutcome, PackageError> {
    let out = polkit::run_pkexec_strict_async(args, Duration::from_secs(600), label).await?;
    Ok(PackageOpOutcome {
        success: true,
        snapshot_created: None,
        summary,
        output_tail: format_output_tail(&out.stdout, &out.stderr),
    })
}
