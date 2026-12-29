//! The only write in this domain is the existing, separately confirmed
//! remote metadata refresh. Never install firmware or pass device IDs or
//! user-supplied flags. Returned errors do not expose daemon diagnostics.

use crate::{
    cmd_env,
    polkit::{PkexecError, run_pkexec_strict_sync},
};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf, sync::Mutex, time::Duration};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FirmwareRefreshError {
    #[error("firmware tools unavailable")]
    Missing,
    #[error("metadata refresh in progress")]
    Busy,
    #[error("authentication was canceled")]
    Canceled,
    #[error("authorization or helper execution failed")]
    Denied,
    #[error("metadata refresh timed out")]
    TimedOut,
    #[error("metadata refresh failed")]
    Failed,
}

fn classify(error: PkexecError) -> FirmwareRefreshError {
    match error {
        PkexecError::NotFound => FirmwareRefreshError::Missing,
        PkexecError::Dismissed => FirmwareRefreshError::Canceled,
        PkexecError::AuthOrExecFailed(_) => FirmwareRefreshError::Denied,
        PkexecError::TimedOut { .. } => FirmwareRefreshError::TimedOut,
        PkexecError::CommandFailed { .. } | PkexecError::Io(_) => FirmwareRefreshError::Failed,
    }
}

fn manager() -> Option<PathBuf> {
    cmd_env::resolve_polkit_target("pkexec")?;
    let path = cmd_env::resolve_polkit_target("fwupdmgr")?
        .canonicalize()
        .ok()?;
    let image = fs::symlink_metadata(&path).ok()?;
    if !image.is_file()
        || image.uid() != 0
        || image.mode() & 0o6022 != 0
        || image.mode() & 0o111 == 0
        || path.file_name()? != "fwupdmgr"
    {
        return None;
    }
    for parent in path.ancestors().skip(1) {
        let dir = fs::symlink_metadata(parent).ok()?;
        if !dir.is_dir() || dir.uid() != 0 || dir.mode() & 0o022 != 0 {
            return None;
        }
    }
    Some(path)
}

/// Call only on a worker. The write repeats the same trusted lookup.
pub fn can_refresh_fwupd_metadata() -> bool {
    manager().is_some()
}

pub fn refresh_fwupd_metadata_via_polkit() -> Result<(), FirmwareRefreshError> {
    // A language rebuild can create a second card while Polkit is still open.
    // A second refresh must not start in parallel or wait for stale consent.
    static IN_FLIGHT: Mutex<()> = Mutex::new(());
    let _guard = IN_FLIGHT
        .try_lock()
        .map_err(|_| FirmwareRefreshError::Busy)?;
    let program = manager()
        .and_then(|p| p.into_os_string().into_string().ok())
        .ok_or(FirmwareRefreshError::Missing)?;
    let args = [program, "refresh".into(), "--force".into()];
    run_pkexec_strict_sync(&args, Duration::from_secs(45), "fwupdmgr refresh")
        .map(|_| ())
        .map_err(classify)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classify_privilege_errors_without_replaying_stderr() {
        for (code, expected) in [
            (126, FirmwareRefreshError::Canceled),
            (127, FirmwareRefreshError::Denied),
            (1, FirmwareRefreshError::Failed),
        ] {
            let classified = classify(PkexecError::from_exit(code, "private-value"));
            assert_eq!(classified, expected);
            assert!(!classified.to_string().contains("private-value"));
        }
    }
}
