//! Bounded systemctl transport shared by discovery, inspection and the mutation transaction.
//! Only the reviewed mutator may enter Polkit. No caller can inject extra switches, open a
//! pager or inherit a session PATH. Diagnostics never echo untrusted unit output in toasts.

use std::time::Duration;

use thiserror::Error;
use tokio::process::Command;

use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async, run_pkexec_strict_async};
use crate::system_ops::{SystemOpsError, SystemdUnitAction};

/// Keep the wire errors distinct for localized recovery. A nonzero exit or timeout
/// does not imply the manager failed to change state. The transaction reads back either way.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ServiceError {
    #[error("invalid or unsupported systemd unit name")]
    Invalid,
    #[error("choose a specific instance of this template")]
    Template,
    #[error("timer activation target is not a verified service")]
    TimerTarget,
    #[error("this name resolves to {0}")]
    Alias(String),
    #[error("refusing to interrupt a protected service or session")]
    Protected,
    #[error("the service manager rejected a manual operation")]
    Manual,
    #[error("this service cannot be enabled or disabled independently")]
    Fixed,
    #[error("the service is masked")]
    Masked,
    #[error("the unit file or its owner cannot be verified")]
    Identity,
    #[error("the service belongs to a different package or has a local override")]
    Package,
    #[error("a related unit or custom link would also be changed")]
    Linked,
    #[error("state or definition changed since review")]
    Changed,
    #[error("another job is in progress")]
    Busy,
    #[error("service manager still needs to reload the definition")]
    Reload,
    #[error("systemctl or pkexec is unavailable")]
    Missing,
    #[error("authorization was cancelled")]
    Cancelled,
    #[error("authorization failed or the helper could not be started")]
    Denied,
    #[error("service manager did not reply before the timeout")]
    Timeout,
    #[error("service information is incomplete or unreadable")]
    Incomplete,
    #[error("the service manager is unavailable")]
    Unavailable,
    #[error("the service operation failed")]
    Failed,
    #[error("the manager did not confirm the requested state")]
    Unverified,
    #[error("could not secure the undo snapshot")]
    Snapshot,
}

impl From<ServiceError> for SystemOpsError {
    fn from(error: ServiceError) -> Self {
        use ServiceError::*;
        match error {
            Invalid | Template | Alias(_) => Self::Validation(error.to_string()),
            Protected | Denied | Cancelled | Identity | Package | Linked => {
                Self::PermissionDenied(error.to_string())
            }
            _ => Self::CommandFailed(error.to_string()),
        }
    }
}

impl From<PkexecError> for ServiceError {
    fn from(err: PkexecError) -> Self {
        match err {
            PkexecError::Dismissed => Self::Cancelled,
            PkexecError::AuthOrExecFailed(_) => Self::Denied,
            PkexecError::NotFound => Self::Missing,
            PkexecError::TimedOut { .. } => Self::Timeout,
            PkexecError::CommandFailed { .. } => Self::Failed,
            PkexecError::Io(_) => Self::Unavailable,
        }
    }
}

pub(super) const READ_LIMIT: usize = 1024 * 1024;

pub(super) fn command(user_scope: bool) -> Result<Command, ServiceError> {
    let env = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let mut cmd = sanitized_system_command("systemctl", env).map_err(|_| ServiceError::Missing)?;
    if user_scope {
        // systemctl cat resolves paths client-side, unlike the user manager's unit state.
        // Forward only validated XDG roots so the two see the same custom config.
        for (key, fallback) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
        ] {
            if let Ok(path) = crate::fs_safe::resolve_xdg_dir_strict(key, fallback) {
                cmd.env(key, path);
            }
        }
    }
    Ok(cmd)
}

pub(super) fn flags(user: bool) -> [&'static str; 4] {
    [
        if user { "--user" } else { "--system" },
        "--no-ask-password",
        "--no-pager",
        "--full",
    ]
}

pub(crate) async fn read(user: bool, args: &[&str], limit: usize) -> Result<String, ServiceError> {
    let mut cmd = command(user)?;
    cmd.args(flags(user)).args(args);
    bounded_read(cmd, limit, args.first() == Some(&"is-enabled")).await
}

pub(super) async fn bounded_read(
    cmd: Command,
    limit: usize,
    enablement: bool,
) -> Result<String, ServiceError> {
    let result =
        run_command_output_bounded_async(cmd, Duration::from_secs(5), limit + 1, "query systemd")
            .await?;
    if result.stdout.len() > limit {
        return Err(ServiceError::Incomplete);
    }
    let raw = String::from_utf8(result.stdout).map_err(|_| ServiceError::Incomplete)?;
    // is-enabled's documented nonzero disabled/masked result is still useful. Never
    // accept arbitrary stdout after a D-Bus or authorization failure.
    if result.status.success()
        || (enablement
            && result.stderr.is_empty()
            && result.status.code() == Some(1)
            && matches!(
                raw.lines().next(),
                Some("disabled" | "masked" | "masked-runtime" | "linked" | "linked-runtime")
            ))
    {
        Ok(raw)
    } else {
        Err(ServiceError::Unavailable)
    }
}

pub(super) async fn mutate(
    unit: &str,
    user: bool,
    action: SystemdUnitAction,
) -> Result<(), ServiceError> {
    let (_, args) = super::build_systemd_control_invocation(unit, user, action)
        .map_err(|_| ServiceError::Protected)?;
    if !user {
        run_pkexec_strict_async(&args, Duration::from_secs(60), "systemd unit").await?;
    } else {
        let mut cmd = command(true)?;
        cmd.args(args);
        let out = run_command_output_bounded_async(
            cmd,
            Duration::from_secs(20),
            READ_LIMIT,
            "systemd user unit",
        )
        .await?;
        if !out.status.success() {
            return Err(ServiceError::Failed);
        }
    }
    Ok(())
}
