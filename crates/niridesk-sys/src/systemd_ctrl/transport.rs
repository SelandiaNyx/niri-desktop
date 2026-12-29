//! Bounded systemctl transport shared by discovery, inspection and the mutation transaction.
//! Only the reviewed mutator may enter Polkit. No caller can inject extra switches, open a
//! pager or inherit a session PATH. Diagnostics never echo untrusted unit output in toasts.

use std::time::Duration;

use tokio::process::Command;

use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async, submit_service};
use crate::system_ops::SystemOpsError;

pub use niridesk_config::services::ServiceError;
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

pub(super) use niridesk_config::services::READ_LIMIT;

pub(super) fn fixed(program: &'static str) -> Result<Command, ServiceError> {
    niridesk_config::services::program_identity(program)?;
    let mut command = Command::new(program);
    command
        .env_clear()
        .current_dir("/")
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .kill_on_drop(true);
    Ok(command)
}

pub(super) fn command(user_scope: bool) -> Result<Command, ServiceError> {
    if !user_scope {
        return fixed(niridesk_config::services::SYSTEMCTL);
    }
    let mut cmd = sanitized_system_command("systemctl", SessionEnvScope::UserBus)
        .map_err(|_| ServiceError::Missing)?;
    {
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

fn service_error(error: PkexecError) -> ServiceError {
    match error {
        PkexecError::CommandFailed { code: 2, .. } => ServiceError::Missing,
        PkexecError::CommandFailed { code: 4, .. } => ServiceError::Changed,
        PkexecError::CommandFailed { code: 5, .. } => ServiceError::Denied,
        PkexecError::CommandFailed { code: 6, .. } => ServiceError::Timeout,
        PkexecError::CommandFailed { code: 7, .. } => ServiceError::Protected,
        PkexecError::CommandFailed { .. } | PkexecError::Io(_) => ServiceError::Unverified,
        other => other.into(),
    }
}

pub(super) async fn mutate(
    plan: &super::ServicePlan,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> Result<(), ServiceError> {
    if !plan.user_scope() {
        use niridesk_config::services::Request;
        let request = plan.authorize()?;
        let ready = async {
            if !request.timely(Request::tick()) {
                return Err(ServiceError::Changed);
            }
            // The common administrator channel allows five seconds from
            // READY. Reserve a second for the commit prefix and EOF.
            tokio::time::timeout(Duration::from_secs(4), gate)
                .await
                .map_err(|_| ServiceError::Timeout)??;
            if !request.timely(Request::tick()) {
                return Err(ServiceError::Changed);
            }
            Ok(())
        };
        let receipt = submit_service(&request, ready)
            .await
            .map_err(service_error)??;
        if receipt != request.receipt() {
            return Err(ServiceError::Unverified);
        }
    } else {
        // Session jobs stay in the user's own manager. They never pass
        // through the system helper, even for a package-owned unit.
        let args = niridesk_config::services::control_arguments(plan.unit(), true, plan.action())?;
        let mut cmd = command(true)?;
        cmd.args(args);
        gate.await?;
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
