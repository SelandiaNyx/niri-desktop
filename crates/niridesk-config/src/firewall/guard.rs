//! Detect one manager and protect all logged-in users. Job transitions,
//! aliases that cannot be resolved, missing evidence, nonlocal sessions and
//! a second enabled manager must never be interpreted as safe inactivity.

use super::{Backend, Issue, Monitor, Result, Tool};
use crate::{proof, services::FIREWALL_MANAGERS};
use std::collections::BTreeMap;

const REMOTE: &[&str] = &[
    "sshd.service",
    "sshd.socket",
    "dropbear.service",
    "dropbear.socket",
    "tailscaled.service",
    "xrdp.service",
    "xrdp.socket",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unit {
    pub loaded: bool,
    pub running: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Managers {
    pub backend: Option<Backend>,
    pub unit: Unit,
    pub conflict: bool,
    pub revision: String,
}

fn parse_units(raw: &str, wanted: &[&str]) -> Result<Vec<Unit>> {
    let mut found = BTreeMap::new();
    for block in raw.trim_end_matches('\n').split("\n\n") {
        let mut props = BTreeMap::new();
        for line in block.lines() {
            let (key, value) = line.split_once('=').ok_or(Issue::Unreadable)?;
            if props.insert(key, value).is_some() {
                return Err(Issue::Unreadable);
            }
        }
        let prop = |k| props.get(k).copied().ok_or(Issue::Unreadable);
        let id = prop("Id")?;
        if !matches!(prop("Job")?, "" | "0") {
            return Err(Issue::Stale);
        }
        let unit = match (
            prop("LoadState")?,
            prop("ActiveState")?,
            prop("UnitFileState")?,
        ) {
            ("not-found", "inactive", "" | "not-found")
            | ("masked", "inactive", "masked" | "masked-runtime") => Unit::default(),
            ("loaded", active @ ("active" | "inactive"), file) => {
                let time = prop("StateChangeTimestampMonotonic")?
                    .parse::<u64>()
                    .map_err(|_| Issue::Unreadable)?;
                let id = prop("InvocationID")?;
                if active == "active"
                    && (time == 0 || id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err(Issue::Unreadable);
                }
                Unit {
                    loaded: true,
                    running: active == "active",
                    enabled: match file {
                        "enabled" | "enabled-runtime" | "linked" | "linked-runtime" => true,
                        "disabled" | "static" | "indirect" => false,
                        _ => return Err(Issue::Unreadable),
                    },
                }
            }
            _ => return Err(Issue::Unreadable),
        };
        if found.insert(id, unit).is_some() {
            return Err(Issue::Unreadable);
        }
    }
    if found.len() != wanted.len() {
        return Err(Issue::Unreadable);
    }
    wanted
        .iter()
        .map(|k| found.get(k).copied().ok_or(Issue::Unreadable))
        .collect()
}

fn units(reader: &mut impl Monitor, names: &[&str]) -> Result<(Vec<Unit>, String)> {
    let mut args = vec![
        "show",
        "--all",
        "--no-pager",
        "--property=Id,LoadState,ActiveState,UnitFileState,InvocationID,StateChangeTimestampMonotonic,Job",
        "--",
    ];
    args.extend_from_slice(names);
    let raw = reader.query(Tool::Systemctl, &args)?;
    let units = parse_units(&raw, names)?;
    // Absent units may be collected and recreated by systemd. Never use
    // their synthetic timestamps as the version of an installed service.
    let mut observed = Vec::new();
    for block in raw.trim_end_matches('\n').split("\n\n") {
        if block.lines().any(|line| line == "LoadState=loaded") {
            observed.push(block);
        }
    }
    observed.sort_unstable();
    Ok((
        units,
        proof::content("firewall-units", Some(&observed.join("\n\n"))),
    ))
}

fn select(ufw: bool, firewalld: bool, units: &[Unit]) -> Result<Managers> {
    let [first, second, others @ ..] = units else {
        return Err(Issue::Unreadable);
    };
    let configured = |u: &Unit| u.running || u.enabled;
    // Never silently pick the first executable when both managers are
    // installed with no established preference.
    let (backend, unit, other, installed) =
        if configured(first) || (!configured(second) && ufw && !firewalld) {
            (Some(Backend::Ufw), *first, *second, ufw)
        } else if configured(second) || (firewalld && !ufw) {
            (Some(Backend::Firewalld), *second, *first, firewalld)
        } else {
            (None, Unit::default(), Unit::default(), false)
        };
    let conflict = others.iter().any(configured)
        || configured(&other)
        || (backend.is_none() && (ufw || firewalld))
        || (backend.is_some() && (!installed || !unit.loaded));
    Ok(Managers {
        backend,
        unit,
        conflict,
        revision: String::new(),
    })
}

pub fn managers(reader: &mut impl Monitor) -> Result<Managers> {
    let ufw = reader.installed(Tool::Ufw);
    let daemon = reader.installed(Tool::Daemon) || reader.installed(Tool::Offline);
    let (records, revision) = units(reader, FIREWALL_MANAGERS)?;
    let mut status = select(ufw, daemon, &records)?;
    status.revision = revision;
    Ok(status)
}

fn session_ids(raw: &str) -> Result<Vec<&str>> {
    let mut ids = Vec::new();
    for line in raw.lines() {
        let id = line
            .split_ascii_whitespace()
            .next()
            .ok_or(Issue::Unreadable)?;
        if id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_alphanumeric())
            || ids.len() >= 128
            || ids.contains(&id)
        {
            return Err(Issue::Unreadable);
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return Err(Issue::Unreadable);
    }
    Ok(ids)
}

fn local_sessions(raw: &str, count: usize) -> Result<()> {
    let mut total = 0;
    for line in raw.lines().filter(|l| !l.is_empty()) {
        match line {
            "no" => total += 1,
            "yes" => return Err(Issue::RemoteAccess),
            _ => return Err(Issue::Unreadable),
        }
    }
    if total != count {
        return Err(Issue::Unreadable);
    }
    Ok(())
}

fn allow_changes(remote_env: bool, remote_units: &[Unit]) -> Result<()> {
    if remote_env || remote_units.iter().any(|u| u.running || u.enabled) {
        Err(Issue::RemoteAccess)
    } else {
        Ok(())
    }
}

pub fn guard_remote(reader: &mut impl Monitor, remote_env: bool) -> Result<()> {
    allow_changes(remote_env, &[])?;
    allow_changes(false, &units(reader, REMOTE)?.0)?;
    let instances = reader.query(
        Tool::Systemctl,
        &[
            "list-units",
            "--plain",
            "--no-pager",
            "--no-legend",
            "--state=active,activating,reloading,deactivating",
            "--",
            "ssh.service",
            "ssh.socket",
            "sshd@*.service",
            "ssh@*.service",
            "dropbear@*.service",
            "vncserver@*.service",
        ],
    )?;
    if !instances.trim().is_empty() {
        return Err(Issue::RemoteAccess);
    }
    let list = reader.query(
        Tool::Loginctl,
        &["list-sessions", "--no-legend", "--no-pager"],
    )?;
    let ids = session_ids(&list)?;
    let actor = reader.actor();
    if matches!(actor, 0 | u32::MAX)
        || !list.lines().any(|line| {
            line.split_ascii_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u32>().ok())
                == Some(actor)
        })
    {
        return Err(Issue::RemoteAccess);
    }
    let mut args = vec!["show-session", "--property=Remote", "--value", "--"];
    args.extend_from_slice(&ids);
    local_sessions(&reader.query(Tool::Loginctl, &args)?, ids.len())
}

#[cfg(test)]
mod tests;
