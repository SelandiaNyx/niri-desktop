//! Resolve the exact service selected for review. A list row, template or package
//! file name cannot authorize a mutation. Re-read manager identities, the effective
//! definition and (for app panels) package ownership before and after execution.
//! Never retain the unit contents: Environment= can contain credentials.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::db::sha256_hex;
use crate::system_ops::SystemdUnitAction;

use super::catalog::template_name;
use super::install::{self, InstallProof};
use super::transport::{self, READ_LIMIT};
use super::units::protects_session;
use super::{ServiceError, is_valid_systemd_unit_name};

const SHOW: &str = concat!(
    "--property=Id,Names,LoadState,ActiveState,SubState,UnitFileState,",
    "FragmentPath,DropInPaths,Transient,NeedDaemonReload,Job,CanStart,CanStop,",
    "RefuseManualStart,RefuseManualStop,StateChangeTimestampMonotonic,InvocationID,",
    "Type,RemainAfterExit,Result,ConditionResult,TriggeredBy,Triggers,Unit,Conflicts,BoundBy,",
    "RequiredBy,ConsistsOf,PropagatesStopTo,FailureAction,SuccessAction,Requires,Wants"
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub unit: String,
    pub user: bool,
    pub package: Option<String>,
}

/// Actual manager state, not a predicted toggle. Empty fields mean unreported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceStatus {
    pub active: String,
    pub sub_state: String,
    pub enablement: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub status: ServiceStatus,
    pub fragment: PathBuf,
    pub digest: String,
    pub additions: Vec<String>,
    pub names: BTreeSet<String>,
    pub triggered: bool,
    pub trigger_service: Option<String>,
    pub can_start: bool,
    pub can_stop: bool,
    pub unsafe_start: bool,
    pub unsafe_stop: bool,
    pub pending: bool,
    pub oneshot: bool,
    pub completed: bool,
    pub changed_at: u64,
    pub invocation: String,
    pub install: Option<InstallProof>,
}

fn flag(fields: &BTreeMap<&str, &str>, key: &str) -> Result<bool, ServiceError> {
    match fields.get(key).copied() {
        Some("yes") => Ok(true),
        Some("no") => Ok(false),
        _ => Err(ServiceError::Incomplete),
    }
}

fn session_target(name: &str) -> bool {
    matches!(
        name,
        "graphical.target"
            | "default.target"
            | "multi-user.target"
            | "graphical-session.target"
            | "basic.target"
            | "sockets.target"
            | "sysinit.target"
    )
}

fn transition_target(name: &str) -> bool {
    matches!(
        name,
        "poweroff.target"
            | "reboot.target"
            | "halt.target"
            | "suspend.target"
            | "hibernate.target"
            | "shutdown.target"
            | "exit.target"
            | "soft-reboot.target"
            | "kexec.target"
            | "emergency.target"
            | "rescue.target"
    )
}

fn parse_show(target: &Target, raw: &str) -> Result<Snapshot, ServiceError> {
    use SystemdUnitAction::{Start, Stop};
    let mut fields = BTreeMap::new();
    for line in raw.lines().filter(|s| !s.is_empty()) {
        let (k, v) = line.split_once('=').ok_or(ServiceError::Incomplete)?;
        if fields.insert(k, v).is_some() || v.chars().any(char::is_control) {
            return Err(ServiceError::Incomplete);
        }
    }
    let required = |key: &str| fields.get(key).copied().ok_or(ServiceError::Incomplete);
    let id = required("Id")?;
    if !is_valid_systemd_unit_name(id) {
        return Err(ServiceError::Invalid);
    }
    if id != target.unit {
        return Err(ServiceError::Alias(id.to_owned()));
    }
    match required("LoadState")? {
        "loaded" => {}
        "masked" => return Err(ServiceError::Masked),
        _ => return Err(ServiceError::Identity),
    }
    if flag(&fields, "NeedDaemonReload")? {
        return Err(ServiceError::Reload);
    }
    if flag(&fields, "Transient")? {
        return Err(ServiceError::Identity);
    }
    let names: BTreeSet<_> = required("Names")?
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    if !names.contains(id) {
        return Err(ServiceError::Identity);
    }

    let fragment = PathBuf::from(required("FragmentPath")?);
    let leaf = fragment
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(ServiceError::Identity)?;
    if !fragment.is_absolute() || (leaf != id && template_name(id).as_deref() != Some(leaf)) {
        return Err(ServiceError::Identity);
    }
    let mut additions = Vec::new();
    if target.package.is_some() {
        let vendor = if target.user {
            "/usr/lib/systemd/user"
        } else {
            "/usr/lib/systemd/system"
        };
        // A user override with the same basename must never inherit package authority.
        let paths = required("DropInPaths")?;
        if fragment != Path::new(vendor).join(leaf) || (target.user && !paths.is_empty()) {
            return Err(ServiceError::Package);
        }
        additions = paths
            .split_ascii_whitespace()
            .take(65)
            .map(str::to_owned)
            .collect();
    }
    let touches_session = |key: &str| {
        fields.get(key).is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|name| session_target(name) || protects_session(name, target.user, Stop))
        })
    };
    let power_on_start = ["Requires", "Wants"].iter().any(|key| {
        fields.get(key).is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|name| transition_target(name) || protects_session(name, target.user, Start))
        })
    });
    let power_on_exit = ["SuccessAction", "FailureAction"].iter().any(|key| {
        fields
            .get(key)
            .is_some_and(|value| !matches!(*value, "" | "none"))
    });
    // The timer's Unit property and the manager's concrete trigger relation
    // must agree. No replacement of a .timer suffix is authority to start a job.
    let timer_unit = fields
        .get("Unit")
        .copied()
        .filter(|_| id.ends_with(".timer"));
    let trigger_service = timer_unit
        .filter(|name| {
            name.ends_with(".service")
                && is_valid_systemd_unit_name(name)
                && fields.get("Triggers").copied() == Some(*name)
        })
        .map(str::to_owned);
    let unsafe_start = power_on_start
        || power_on_exit
        || touches_session("Conflicts")
        || timer_unit.is_some_and(|name| {
            transition_target(name) || protects_session(name, target.user, Start)
        });
    let unsafe_stop = power_on_exit
        || ["RequiredBy", "BoundBy", "ConsistsOf", "PropagatesStopTo"]
            .into_iter()
            .any(touches_session);
    let active = required("ActiveState")?;
    let pending =
        !required("Job")?.is_empty() || !matches!(active, "inactive" | "failed" | "active");
    let oneshot = fields.get("Type") == Some(&"oneshot") && !flag(&fields, "RemainAfterExit")?;
    let changed_at = required("StateChangeTimestampMonotonic")?
        .parse()
        .map_err(|_| ServiceError::Incomplete)?;
    let invocation = required("InvocationID")?.to_owned();
    let completed = fields.get("Result") == Some(&"success") && flag(&fields, "ConditionResult")?;
    Ok(Snapshot {
        status: ServiceStatus {
            active: active.to_owned(),
            sub_state: required("SubState")?.to_owned(),
            enablement: if template_name(id).is_none() {
                required("UnitFileState")?.to_owned()
            } else {
                String::new()
            },
        },
        fragment,
        digest: String::new(),
        additions,
        names,
        triggered: !required("TriggeredBy")?.is_empty(),
        trigger_service,
        can_start: flag(&fields, "CanStart")? && !flag(&fields, "RefuseManualStart")?,
        can_stop: flag(&fields, "CanStop")? && !flag(&fields, "RefuseManualStop")?,
        unsafe_start,
        unsafe_stop,
        pending,
        oneshot,
        completed,
        changed_at,
        invocation,
        install: None,
    })
}

fn verify_source(target: &Target, fragment: &Path, text: &str) -> Result<(), ServiceError> {
    // cat is client-side; a manager with a different search path may resolve a
    // different definition. Require the header path to match its FragmentPath.
    let header = text
        .lines()
        .next()
        .and_then(|s| s.strip_prefix("# "))
        .map(Path::new);
    if header != Some(fragment) {
        return Err(ServiceError::Identity);
    }
    let meta = std::fs::symlink_metadata(fragment).map_err(|_| ServiceError::Identity)?;
    let user_owner =
        target.user && target.package.is_none() && meta.uid() == crate::fs_safe::effective_uid();
    if !meta.is_file()
        || (meta.uid() != 0 && !user_owner)
        || (!user_owner && meta.mode() & 0o022 != 0)
    {
        return Err(ServiceError::Identity);
    }
    Ok(())
}

fn owner_matches(package: &str, raw: &str) -> bool {
    let mut lines = raw.lines();
    lines.next() == Some(package) && lines.next().is_none()
}

async fn verify_package(package: &str, fragment: &Path) -> Result<(), ServiceError> {
    crate::validate_arch_package_name(package).map_err(|_| ServiceError::Package)?;
    let mut cmd = sanitized_system_command("pacman", SessionEnvScope::Minimal)
        .map_err(|_| ServiceError::Package)?;
    cmd.args(["-Qqo", "--"]).arg(fragment);
    let raw = transport::bounded_read(cmd, 4096, false)
        .await
        .map_err(|_| ServiceError::Package)?;
    if !owner_matches(package, &raw) {
        return Err(ServiceError::Package);
    }
    Ok(())
}

/// The GUI dispatches this entire operation off the main thread. Only permanent
/// changes depend on the install layout; custom links never block safe start/stop.
pub(super) async fn observe(target: &Target, permanent: bool) -> Result<Snapshot, ServiceError> {
    let unit = target.unit.as_str();
    let show = ["show", "--all", SHOW, "--", unit];
    let cat = ["cat", "--", unit];
    let (info, definition) = tokio::join!(
        transport::read(target.user, &show, READ_LIMIT),
        transport::read(target.user, &cat, READ_LIMIT)
    );
    let mut view = parse_show(target, &info?)?;
    let text = definition?;
    verify_source(target, &view.fragment, &text)?;
    view.digest = sha256_hex(text.as_bytes());
    if let Some(package) = &target.package {
        verify_package(package, &view.fragment).await?;
        super::drop_ins::verify(unit, &view.additions, &text)?;
    }
    if permanent {
        let report = transport::read(target.user, &["is-enabled", "--", unit], READ_LIMIT).await?;
        let proof = install::prove(unit, target.user, &view.fragment, &text, &report)?;
        view.status.enablement = if proof.enabled { "enabled" } else { "disabled" }.to_owned();
        view.install = Some(proof);
    }
    Ok(view)
}

#[cfg(test)]
#[path = "tests/snapshot.rs"]
mod tests;
