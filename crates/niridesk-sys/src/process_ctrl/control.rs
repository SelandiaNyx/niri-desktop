//! Worker-side process API. Use ProcessTarget in delayed GUI actions. Legacy PID
//! entry points immediately observe and verify a fresh target for synchronous callers.
//! Elevated priority changes cross one audited pkexec boundary and re-check ownership
//! inside the installed helper. Never pass a stale numeric PID directly to renice.

use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Duration};

use niridesk_process::{AUTH_TIMEOUT_MS, PriorityRequest, ProcessTarget, TargetError, UserSignal};
use thiserror::Error;

use crate::{polkit::PkexecError, system_ops::SystemOpsError};

#[derive(Debug, Error)]
pub enum PriorityError {
    #[error(transparent)]
    Target(#[from] TargetError),
    #[error("priority helper not installed or not trusted")]
    HelperUnavailable,
    #[error("authorization cancelled")]
    Cancelled,
    #[error("authorization failed")]
    Authorization,
    #[error("priority adjustment timed out")]
    TimedOut,
    #[error("priority adjustment incomplete")]
    Incomplete,
    #[error("priority adjustment failed")]
    Failed,
}

impl From<TargetError> for SystemOpsError {
    fn from(err: TargetError) -> Self {
        match err {
            TargetError::Protected | TargetError::Denied => Self::PermissionDenied(err.to_string()),
            TargetError::Invalid | TargetError::Gone | TargetError::Changed => {
                Self::Validation(err.to_string())
            }
            TargetError::Io(e) => Self::Io(e),
            _ => Self::CommandFailed(err.to_string()),
        }
    }
}

pub fn verify_user_controllable_pid(pid: i32) -> Result<(), SystemOpsError> {
    ProcessTarget::observe(pid).map(drop).map_err(Into::into)
}

fn validate_request(pid: i32, nice: i32) -> Result<(), SystemOpsError> {
    if pid <= 1 || pid as u32 == std::process::id() {
        return Err(TargetError::Protected.into());
    }
    if !(-20..=19).contains(&nice) {
        return Err(TargetError::Invalid.into());
    }
    Ok(())
}

// Never run a user-built checkout or PATH-resolved executable as root. Requiring
// unwritable ancestors prevents a symlink or parent swap by the requesting user.
// No setuid, setgid or writable helper is needed. pkexec supplies the privilege.
fn trusted_mode(uid: u32, mode: u32, file: bool) -> bool {
    uid == 0 && mode & 0o022 == 0 && (!file || (mode & 0o6000 == 0 && mode & 0o111 != 0))
}

fn trusted_executable(path: &Path) -> bool {
    path.is_absolute()
        && path.ancestors().enumerate().all(|(i, component)| {
            fs::symlink_metadata(component).is_ok_and(|m| {
                (if i == 0 { m.is_file() } else { m.is_dir() })
                    && trusted_mode(m.uid(), m.mode(), i == 0)
            })
        })
}

pub(crate) fn helper_path() -> Result<&'static str, PriorityError> {
    [
        "/usr/local/bin/niridesk-scheduler",
        "/usr/bin/niridesk-scheduler",
    ]
    .into_iter()
    .find(|s| trusted_executable(Path::new(s)))
    .ok_or(PriorityError::HelperUnavailable)
}

fn classify(err: PkexecError) -> PriorityError {
    use PriorityError as E;
    match err {
        PkexecError::NotFound => E::HelperUnavailable,
        PkexecError::Dismissed => E::Cancelled,
        PkexecError::AuthOrExecFailed(_) => E::Authorization,
        PkexecError::TimedOut { .. } => E::TimedOut,
        PkexecError::CommandFailed { code: 3, .. } => E::Target(TargetError::Gone),
        PkexecError::CommandFailed { code: 4, .. } => E::Target(TargetError::Changed),
        PkexecError::CommandFailed { code: 5, .. } => E::Target(TargetError::Protected),
        PkexecError::CommandFailed { code: 6, .. } => E::Incomplete,
        _ => E::Failed,
    }
}

/// Try a non-elevating change first. Only a preflight request for elevation can
/// show a prompt. Never retry a partial change, stale snapshot or ordinary I/O error.
pub async fn set_target_priority(target: ProcessTarget, nice: i32) -> Result<(), PriorityError> {
    let req = PriorityRequest::new(target, nice)?;
    match req.try_unprivileged() {
        Ok(_) => return Ok(()),
        Err(TargetError::ElevationRequired) => {}
        Err(err) => return Err(err.into()),
    }
    let mut args = vec![helper_path()?.to_owned()];
    args.extend(req.helper_args()?);
    crate::polkit::run_pkexec_strict_async(
        &args,
        Duration::from_millis(AUTH_TIMEOUT_MS),
        "niridesk-scheduler",
    )
    .await
    .map_err(classify)?;
    // Do not present a stale success after an application restarts during the prompt.
    target.verify()?;
    Ok(())
}

pub async fn set_process_nice(pid: i32, nice: i32) -> Result<(), SystemOpsError> {
    validate_request(pid, nice)?;
    set_target_priority(ProcessTarget::observe(pid)?, nice)
        .await
        .map_err(|err| match err {
            PriorityError::Target(e) => e.into(),
            PriorityError::Cancelled | PriorityError::Authorization => {
                SystemOpsError::PermissionDenied(err.to_string())
            }
            _ => SystemOpsError::CommandFailed(err.to_string()),
        })
}

pub fn suspend_or_resume_process(pid: i32, suspend: bool) -> Result<(), SystemOpsError> {
    let signal = if suspend {
        UserSignal::Suspend
    } else {
        UserSignal::Resume
    };
    Ok(ProcessTarget::observe(pid)?.signal(signal)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_system_owned_non_writable_executable_and_ancestors() {
        assert!(trusted_mode(0, 0o755, true));
        assert!(trusted_mode(0, 0o755, false));
        for mode in [0o666, 0o644, 0o775, 0o757, 0o4755, 0o2755] {
            assert!(!trusted_mode(0, mode, true));
        }
        assert!(!trusted_mode(1000, 0o755, true));
        assert!(!trusted_mode(0, 0o777, false));
        assert!(!trusted_executable(Path::new("niridesk-scheduler")));
    }

    #[test]
    fn errors_distinguish_cancel_failure_protection_and_expiry() {
        let err = |code| classify(PkexecError::from_exit(code, "untrusted output"));
        assert!(matches!(err(126), PriorityError::Cancelled));
        assert!(matches!(err(127), PriorityError::Authorization));
        assert!(matches!(err(3), PriorityError::Target(TargetError::Gone)));
        assert!(matches!(
            err(4),
            PriorityError::Target(TargetError::Changed)
        ));
        assert!(matches!(
            err(5),
            PriorityError::Target(TargetError::Protected)
        ));
        assert!(matches!(err(6), PriorityError::Incomplete));
        assert!(matches!(err(-1), PriorityError::Failed));
    }

    #[test]
    fn strict_range_including_extremes() {
        for nice in [-20, 0, 19] {
            assert!(validate_request(i32::MAX, nice).is_ok());
        }
        for nice in [i32::MIN, -21, 20, i32::MAX] {
            assert!(matches!(
                validate_request(i32::MAX, nice),
                Err(SystemOpsError::Validation(_))
            ));
        }
        for pid in [i32::MIN, -1, 0, 1, std::process::id() as i32] {
            assert!(matches!(
                validate_request(pid, 0),
                Err(SystemOpsError::PermissionDenied(_))
            ));
        }
    }
}
