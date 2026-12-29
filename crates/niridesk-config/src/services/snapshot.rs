//! Resolve the exact service selected for review. A list row, template or package
//! file name cannot authorize a mutation. Re-read manager identities, the effective
//! definition and (for app panels) package ownership before and after execution.
//! Never retain the unit contents: Environment= can contain credentials.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{
    InstallProof, ServiceError, SystemdUnitAction, is_valid_systemd_unit_name, protects_session,
    requires_firewall_review, requires_remote_review, template_name,
};
use serde::Serialize;

pub const SHOW: &str = concat!(
    "--property=Id,Names,LoadState,ActiveState,SubState,UnitFileState,",
    "FragmentPath,DropInPaths,Transient,NeedDaemonReload,Job,CanStart,CanStop,",
    "RefuseManualStart,RefuseManualStop,StateChangeTimestampMonotonic,InvocationID,",
    "Type,RemainAfterExit,Result,ConditionResult,TriggeredBy,Triggers,Unit,Conflicts,BoundBy,",
    "RequiredBy,ConsistsOf,PropagatesStopTo,FailureAction,SuccessAction,Requires,Wants"
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Target {
    pub unit: String,
    pub user: bool,
    pub package: Option<String>,
}

/// Actual manager state, not a predicted toggle. Empty fields mean unreported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServiceStatus {
    pub active: String,
    pub sub_state: String,
    pub enablement: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub status: ServiceStatus,
    pub fragment: PathBuf,
    pub digest: String,
    pub properties: String,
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

pub fn parse_show(target: &Target, raw: &str) -> Result<Snapshot, ServiceError> {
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
    if !names.contains(id)
        || names.len() > 256
        || names.iter().any(|n| {
            !is_valid_systemd_unit_name(n) || n.rsplit('.').next() != id.rsplit('.').next()
        })
    {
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
    // Preserve every reported path in order for system services, not
    // only those opened from a package. User home paths may contain
    // spaces and never authorize privileged actions.
    let paths = required("DropInPaths")?;
    let additions: Vec<_> = if target.user {
        Vec::new()
    } else {
        paths
            .split_ascii_whitespace()
            .take(65)
            .map(str::to_owned)
            .collect()
    };
    if additions.len() > 64 {
        return Err(ServiceError::Identity);
    }
    if target.package.is_some() {
        let vendor = if target.user {
            "/usr/lib/systemd/user"
        } else {
            "/usr/lib/systemd/system"
        };
        // A user override with the same basename must never inherit package authority.
        if fragment != Path::new(vendor).join(leaf) || (target.user && !paths.is_empty()) {
            return Err(ServiceError::Package);
        }
    }
    let guarded = |name: &str| {
        requires_remote_review(name, target.user) || requires_firewall_review(name, target.user)
    };
    let touches_session = |key: &str| {
        fields.get(key).is_some_and(|s| {
            s.split_ascii_whitespace().any(|name| {
                session_target(name)
                    || protects_session(name, target.user, Stop)
                    || requires_remote_review(name, target.user)
                    || super::container::indirect(target,name,false)
                    // The packaged firewalld unit always conflicts with
                    // iptables/ipset/ebtables, even when absent. Only its
                    // dedicated gate proves all competitors inactive.
                    || (requires_firewall_review(name,target.user)&&
                        !(key=="Conflicts"&&target.unit=="firewalld.service"
                          &&target.package.as_deref()==Some("firewalld")))
            })
        })
    };
    let power_on_start = ["Requires", "Wants"].iter().any(|key| {
        fields.get(key).is_some_and(|s| {
            s.split_ascii_whitespace().any(|name| {
                transition_target(name)
                    || protects_session(name, target.user, Start)
                    || guarded(name)
                    || super::container::indirect(target, name, false)
            })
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
    // A differently named timer or socket may activate a protected unit.
    // Refuse the association even if a malformed or stale Unit field and
    // Triggers disagree. The normal service list remains readable.
    let trigger_guard =
        |name: &str| guarded(name) || super::container::indirect(target, name, true);
    if timer_unit.is_some_and(trigger_guard)
        || fields
            .get("Triggers")
            .is_some_and(|names| names.split_ascii_whitespace().any(trigger_guard))
    {
        return Err(ServiceError::Protected);
    }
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
        properties: property_digest(&fields)?,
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

/// Unordered D-Bus string sets are not stable text, especially across a
/// daemon reload. Keep exact membership for *all* relationships even when
/// the corresponding UI summary is just a flag. Never reorder drop-ins.
fn property_digest(fields: &BTreeMap<&str, &str>) -> Result<String, ServiceError> {
    let normal = fields
        .iter()
        .map(|(key, value)| {
            let val = match *key {
                "Names" | "Triggers" | "TriggeredBy" | "Conflicts" | "BoundBy" | "RequiredBy"
                | "ConsistsOf" | "PropagatesStopTo" | "Requires" | "Wants" => {
                    let mut members: Vec<_> = value.split_ascii_whitespace().collect();
                    members.sort_unstable();
                    members.join(" ")
                }
                _ => value.to_string(),
            };
            (key, val)
        })
        .collect::<Vec<_>>();
    let normalized = serde_json::to_string(&normal).map_err(|_| ServiceError::Incomplete)?;
    Ok(crate::proof::content(
        "service-properties-v1",
        Some(&normalized),
    ))
}
