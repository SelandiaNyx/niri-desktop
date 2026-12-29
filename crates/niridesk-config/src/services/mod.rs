//! Shared service policy, snapshots and the single-unit authorization
//! protocol. No command execution or writable paths are provided here.
//! System and session managers share the same name and safety checks,
//! while only system requests are eligible for the separate administrator.

pub mod container;
mod definition;
mod drop_ins;
mod firewall;
mod install;
mod policy;
mod request;
mod snapshot;
#[cfg(test)]
mod tests;

pub(crate) use definition::fixed_identity;
pub use definition::{
    bind_definition, owner_matches, program_identity, source_identity, verify_source,
};
pub use firewall::{FIREWALL_MANAGERS, firewall_target, requires_firewall_review};
pub use install::{InstallProof, prove as prove_install};
pub use policy::{
    PROTECTED_CRITICAL_SYSTEM_TIMERS, check, check_service_action,
    is_protected_critical_system_unit, is_restart_fatal_system_unit, is_valid_systemd_unit_name,
    protects_session, requires_remote_review, template_name,
};
pub use request::{Request, VERSION};
use serde::{Deserialize, Serialize};
pub use snapshot::{SHOW, ServiceStatus, Snapshot, Target, parse_show};

pub const READ_LIMIT: usize = 1024 * 1024;
pub const SYSTEMCTL: &str = "/usr/bin/systemctl";
pub const PACMAN: &str = "/usr/bin/pacman";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemdUnitAction {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl SystemdUnitAction {
    pub const fn as_cli_verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }

    pub const fn permanent(self) -> bool {
        matches!(self, Self::Enable | Self::Disable)
    }
}

/// Pure argument grammar for the two independently authorized transports.
/// No authentication command or executable path is returned. A system
/// job is only dispatched by the administrator after checking a Request.
pub fn control_arguments(
    unit: &str,
    user: bool,
    action: SystemdUnitAction,
) -> Result<Vec<String>, ServiceError> {
    check_service_action(unit, user, action)?;
    let mut args = vec![
        String::from(if user { "--user" } else { "--system" }),
        "--no-ask-password".into(),
        "--no-pager".into(),
        "--full".into(),
    ];
    if !action.permanent() {
        args.push("--job-mode=fail".into());
    }
    args.extend([action.as_cli_verb(), "--", unit].map(String::from));
    Ok(args)
}

/// Keep preflight rejections, authenticating, and unknown command
/// outcomes distinguishable. Diagnostics never include a unit definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceError {
    Invalid,
    Template,
    TimerTarget,
    Alias(String),
    Protected,
    Manual,
    Fixed,
    Masked,
    Identity,
    Package,
    Linked,
    Changed,
    Busy,
    Reload,
    Missing,
    Cancelled,
    Denied,
    Timeout,
    Incomplete,
    Unavailable,
    Failed,
    Unverified,
    Skipped,
    Snapshot,
}
impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ServiceError::*;
        f.write_str(match self {
            Invalid => "invalid or unsupported systemd unit name",
            Template => "choose a specific instance of this template",
            TimerTarget => "timer activation target is not a verified service",
            Alias(name) => return write!(f, "this name resolves to {name}"),
            Protected => "refusing to interrupt a protected service or session",
            Manual => "the service manager rejected a manual operation",
            Fixed => "this service cannot be enabled or disabled independently",
            Masked => "the service is masked",
            Identity => "the unit file or its owner cannot be verified",
            Package => "the service belongs to a different package or has a local override",
            Linked => "a related unit or custom link would also be changed",
            Changed => "state or definition changed since review",
            Busy => "another job is in progress",
            Reload => "service manager still needs to reload the definition",
            Missing => "systemctl or pkexec is unavailable",
            Cancelled => "authorization was cancelled",
            Denied => "authorization failed or the helper could not be started",
            Timeout => "service manager did not reply before the timeout",
            Incomplete => "service information is incomplete or unreadable",
            Unavailable => "the service manager is unavailable",
            Failed => "the service operation failed",
            Skipped => "a service condition was not met",
            Unverified => "the manager did not confirm the requested state",
            Snapshot => "could not secure the undo snapshot",
        })
    }
}
impl std::error::Error for ServiceError {}
