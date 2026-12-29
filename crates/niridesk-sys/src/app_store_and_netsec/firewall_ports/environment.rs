//! Preflight for both host switches and individual firewall rule changes.
//! Query systemd and logind without elevation or socket inspection. A missing
//! unit, a failed probe and a safely inactive service are distinct states. Only
//! fixed service names reach systemctl. Session IDs are validated before use.

use std::collections::BTreeMap;

use super::FirewallBackendKind;
use super::transaction::FirewallIssue;
use crate::app_store_and_netsec::SHORT_PROBE_TIMEOUT;
use crate::cmd_env::{SessionEnvScope, resolve_polkit_target, sanitized_std_command};
use crate::polkit::run_command_output_bounded_sync;

const MANAGERS: &[&str] = &[
    "ufw.service",
    "firewalld.service",
    "nftables.service",
    "iptables.service",
    "ip6tables.service",
    "ferm.service",
    "shorewall.service",
];
const REMOTE: &[&str] = &[
    "sshd.service",
    "sshd.socket",
    "dropbear.service",
    "dropbear.socket",
];

pub(super) fn read_command(bin: &str, args: &[&str]) -> Result<String, FirewallIssue> {
    const LIMIT: usize = 256 * 1024;
    let mut cmd = sanitized_std_command(bin, SessionEnvScope::Minimal)
        .map_err(|_| FirewallIssue::Unreadable)?;
    cmd.args(args);
    let output = run_command_output_bounded_sync(cmd, SHORT_PROBE_TIMEOUT, LIMIT + 1, bin)
        .map_err(|_| FirewallIssue::Unreadable)?;
    if !output.status.success() || output.stdout.len() > LIMIT {
        return Err(FirewallIssue::Unreadable);
    }
    String::from_utf8(output.stdout).map_err(|_| FirewallIssue::Unreadable)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unit {
    pub loaded: bool,
    pub running: bool,
    pub enabled: bool,
}

fn parse_units(raw: &str, wanted: &[&str]) -> Result<Vec<Unit>, FirewallIssue> {
    let mut found = BTreeMap::new();
    for block in raw.trim_end_matches('\n').split("\n\n") {
        let mut props = BTreeMap::new();
        for line in block.lines() {
            let (key, value) = line.split_once('=').ok_or(FirewallIssue::Unreadable)?;
            if props.insert(key, value).is_some() {
                return Err(FirewallIssue::Unreadable);
            }
        }
        let prop = |k| props.get(k).copied().ok_or(FirewallIssue::Unreadable);
        let id = prop("Id")?;
        let unit = match (
            prop("LoadState")?,
            prop("ActiveState")?,
            prop("UnitFileState")?,
        ) {
            ("not-found", "inactive", "" | "not-found")
            | ("masked", "inactive", "masked" | "masked-runtime") => Unit::default(),
            ("loaded", active @ ("active" | "inactive"), file) => Unit {
                loaded: true,
                running: active == "active",
                enabled: match file {
                    "enabled" | "enabled-runtime" | "linked" | "linked-runtime" => true,
                    "disabled" | "static" | "indirect" => false,
                    _ => return Err(FirewallIssue::Unreadable),
                },
            },
            // Activation is asynchronous. Never decide against a transition.
            _ => return Err(FirewallIssue::Unreadable),
        };
        if found.insert(id, unit).is_some() {
            return Err(FirewallIssue::Unreadable);
        }
    }
    if found.len() != wanted.len() {
        return Err(FirewallIssue::Unreadable);
    }
    wanted
        .iter()
        .map(|k| found.get(k).copied().ok_or(FirewallIssue::Unreadable))
        .collect()
}

fn units(wanted: &[&str]) -> Result<Vec<Unit>, FirewallIssue> {
    let mut args = vec![
        "show",
        "--all",
        "--property=Id,LoadState,ActiveState,UnitFileState",
        "--",
    ];
    args.extend_from_slice(wanted);
    parse_units(&read_command("systemctl", &args)?, wanted)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Managers {
    pub backend: FirewallBackendKind,
    pub unit: Unit,
    pub conflict: bool,
}

fn select(ufw: bool, firewalld: bool, units: &[Unit]) -> Result<Managers, FirewallIssue> {
    let [ufw_unit, daemon_unit, others @ ..] = units else {
        return Err(FirewallIssue::Unreadable);
    };
    let (backend, unit, other) = if daemon_unit.running || (firewalld && !ufw) {
        (FirewallBackendKind::Firewalld, *daemon_unit, *ufw_unit)
    } else if ufw || ufw_unit.running {
        (FirewallBackendKind::Ufw, *ufw_unit, *daemon_unit)
    } else {
        return Ok(Managers {
            backend: FirewallBackendKind::None,
            unit: Unit::default(),
            conflict: false,
        });
    };
    let conflict = !unit.loaded
        || other.running
        || other.enabled
        || others.iter().any(|u| u.running || u.enabled);
    Ok(Managers {
        backend,
        unit,
        conflict,
    })
}

pub(crate) fn managers() -> Result<Managers, FirewallIssue> {
    let ufw = resolve_polkit_target("ufw").is_some();
    let daemon = resolve_polkit_target("firewall-cmd").is_some()
        || resolve_polkit_target("firewall-offline-cmd").is_some();
    if !ufw && !daemon {
        return Ok(Managers {
            backend: FirewallBackendKind::None,
            unit: Unit::default(),
            conflict: false,
        });
    }
    select(ufw, daemon, &units(MANAGERS)?)
}

fn session_ids(raw: &str) -> Result<Vec<&str>, FirewallIssue> {
    let mut ids = Vec::new();
    for line in raw.lines() {
        let id = line
            .split_ascii_whitespace()
            .next()
            .ok_or(FirewallIssue::Unreadable)?;
        if id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) || ids.len() >= 128 {
            return Err(FirewallIssue::Unreadable);
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return Err(FirewallIssue::Unreadable);
    }
    Ok(ids)
}

fn local_sessions(raw: &str, count: usize) -> Result<(), FirewallIssue> {
    let mut total = 0;
    for line in raw.lines().filter(|l| !l.is_empty()) {
        match line {
            "no" => total += 1,
            "yes" => return Err(FirewallIssue::RemoteAccess),
            _ => return Err(FirewallIssue::Unreadable),
        }
    }
    if total != count {
        return Err(FirewallIssue::Unreadable);
    }
    Ok(())
}

fn allow_changes(remote_env: bool, remote_units: &[Unit]) -> Result<(), FirewallIssue> {
    if remote_env || remote_units.iter().any(|u| u.running || u.enabled) {
        Err(FirewallIssue::RemoteAccess)
    } else {
        Ok(())
    }
}

/// No address or identity is retained. Also protect other users' remote
/// sessions and socket activation when the graphical process lacks SSH_*.
pub(crate) fn guard_remote() -> Result<(), FirewallIssue> {
    let env = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    allow_changes(env, &[])?;
    allow_changes(false, &units(REMOTE)?)?;
    let list = read_command("loginctl", &["list-sessions", "--no-legend", "--no-pager"])?;
    let ids = session_ids(&list)?;
    let mut args = vec!["show-session", "--property=Remote", "--value", "--"];
    args.extend_from_slice(&ids);
    local_sessions(&read_command("loginctl", &args)?, ids.len())
}

/// Studio has separate host and rule cards. Prevent their two prompts from
/// racing, including when the UI initiating one operation has been closed.
pub(crate) struct MutationGuard(());
static MUTATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl MutationGuard {
    pub(crate) fn acquire() -> Result<Self, FirewallIssue> {
        MUTATING
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .map(|_| Self(()))
            .map_err(|_| FirewallIssue::Stale)
    }
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        MUTATING.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
