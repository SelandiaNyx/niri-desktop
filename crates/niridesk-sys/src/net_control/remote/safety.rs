//! Bounded, read-only evidence for a local change. Never collect remote
//! hostnames, connection strings, key paths or peer lists. logind does not
//! prove that a VPN is idle. An operator must still confirm interruptions.

use super::{
    RemoteIssue::{self, *},
    probe::fields,
};
use crate::cmd_env::{SessionEnvScope, sanitized_system_command};
use crate::polkit::run_command_output_bounded_async;
use crate::systemd_ctrl::read_systemctl;
use std::collections::BTreeSet;
use std::time::Duration;

const LIMIT: usize = 48 * 1024;
const WAIT: Duration = Duration::from_secs(2);

/// Retain only volatile IDs until READY, never names, addresses or output.
#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    ids: BTreeSet<String>,
    actor: String,
}

async fn query(args: &[&str]) -> Result<String, RemoteIssue> {
    let mut cmd = sanitized_system_command("loginctl", SessionEnvScope::Minimal)
        .map_err(|_| SessionsUnknown)?;
    // System PATH alone does not establish who can replace a local tool.
    // Never use an untrusted program to approve a remote service change.
    if !crate::polkit::trusted_executable(std::path::Path::new(cmd.as_std().get_program())) {
        return Err(SessionsUnknown);
    }
    cmd.current_dir("/")
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .args(["--no-pager", "--no-legend"])
        .args(args);
    let out = run_command_output_bounded_async(cmd, WAIT, LIMIT + 1, "check session state")
        .await
        .map_err(|_| SessionsUnknown)?;
    if !out.status.success() || out.stdout.len() > LIMIT || !out.stderr.is_empty() {
        return Err(SessionsUnknown);
    }
    String::from_utf8(out.stdout).map_err(|_| SessionsUnknown)
}

pub(super) fn session_ids(raw: &str) -> Result<BTreeSet<String>, RemoteIssue> {
    let mut ids = BTreeSet::new();
    for line in raw.lines().filter(|s| !s.trim().is_empty()) {
        let mut columns = line.split_ascii_whitespace();
        let id = columns.next().ok_or(SessionsUnknown)?;
        let uid = columns.next().ok_or(SessionsUnknown)?;
        if id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_alphanumeric())
            || uid.parse::<u32>().is_err()
            || !ids.insert(id.to_owned())
            || ids.len() > 128
        {
            return Err(SessionsUnknown);
        }
    }
    if ids.is_empty() {
        return Err(SessionsUnknown);
    }
    Ok(ids)
}

pub(super) fn assess(
    raw: &str,
    ids: BTreeSet<String>,
    uid: u32,
    session: Option<&str>,
) -> Result<Evidence, RemoteIssue> {
    let mut pending = ids.clone();
    let mut actor = None;
    for block in raw.trim_matches('\n').split("\n\n") {
        let props = fields(block).ok_or(SessionsUnknown)?;
        let get = |name: &str| props.get(name).copied().ok_or(SessionsUnknown);
        let id = get("Id")?;
        if !pending.remove(id) {
            return Err(SessionsUnknown);
        }
        match get("Remote")? {
            "no" => {}
            "yes" => return Err(RemoteSession),
            _ => return Err(SessionsUnknown),
        }
        let service = get("Service")?.to_ascii_lowercase();
        if [
            "ssh",
            "xrdp",
            "vnc",
            "tailscale",
            "remote-desktop",
            "dropbear",
        ]
        .iter()
        .any(|name| service.contains(name))
        {
            return Err(RemoteSession);
        }
        let active = match get("Active")? {
            "yes" => true,
            "no" => false,
            _ => return Err(SessionsUnknown),
        };
        if active
            && get("User")?.parse::<u32>() == Ok(uid)
            && matches!(get("Type")?, "wayland" | "x11")
            && matches!(get("Class")?, "user" | "user-early")
            && !get("Seat")?.is_empty()
            && session.is_none_or(|expected| id == expected)
        {
            // A missing session environment is common for service-launched
            // apps. Only an unambiguous active local seat can stand in.
            if actor.replace(id.to_owned()).is_some() {
                return Err(SessionsUnknown);
            }
        }
    }
    if !pending.is_empty() {
        return Err(SessionsUnknown);
    }
    Ok(Evidence {
        ids,
        actor: actor.ok_or(SessionsUnknown)?,
    })
}

async fn sessions() -> Result<Evidence, RemoteIssue> {
    if ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(RemoteSession);
    }
    let list = || async { session_ids(&query(&["list-sessions"]).await?) };
    let ids = list().await?;
    let mut args = vec![
        "show-session",
        "--all",
        "--property=Id",
        "--property=User",
        "--property=Remote",
        "--property=Active",
        "--property=Type",
        "--property=Class",
        "--property=Seat",
        "--property=Service",
        "--",
    ];
    args.extend(ids.iter().map(String::as_str));
    let report = query(&args).await?;
    let session = std::env::var_os("XDG_SESSION_ID")
        .map(|value| value.into_string().map_err(|_| SessionsUnknown))
        .transpose()?;
    let evidence = assess(
        &report,
        ids,
        crate::fs_safe::effective_uid(),
        session.as_deref(),
    )?;
    if list().await? != evidence.ids {
        return Err(SessionsUnknown);
    }
    Ok(evidence)
}

pub(super) async fn local() -> Result<Evidence, RemoteIssue> {
    tokio::time::timeout(WAIT, sessions())
        .await
        .map_err(|_| SessionsUnknown)?
}

// SSH forwarding and unauthenticated connections need not have a logind
// session. Refuse to stop either listener while sshd has extra tasks, a
// socket is active, or the manager cannot prove the expected topology.
pub(super) fn active_listener(raw: &str) -> Result<Option<&'static str>, RemoteIssue> {
    let list: Vec<serde_json::Value> = serde_json::from_str(raw).map_err(|_| SessionsUnknown)?;
    let mut listener = None;
    for entry in list {
        if entry["active"] == "inactive" {
            continue;
        }
        let unit = match entry["unit"].as_str() {
            Some("sshd.service") => "sshd.service",
            Some("ssh.service") => "ssh.service",
            _ => return Err(Connections),
        };
        if entry["active"] != "active"
            || entry["sub"] != "running"
            || entry["load"] != "loaded"
            || listener.replace(unit).is_some()
        {
            return Err(Connections);
        }
    }
    Ok(listener)
}

pub(super) fn alone(raw: &str, name: &str) -> Result<(), RemoteIssue> {
    let props = fields(raw).ok_or(SessionsUnknown)?;
    let get = |key: &str| props.get(key).copied().ok_or(SessionsUnknown);
    if get("Id")? != name
        || get("ActiveState")? != "active"
        || get("SubState")? != "running"
        || !get("Job")?.is_empty()
        || get("ControlPID")? != "0"
        || get("MainPID")?
            .parse::<u32>()
            .map_err(|_| SessionsUnknown)?
            <= 1
    {
        return Err(SessionsUnknown);
    }
    match get("TasksCurrent")?.parse::<u64>() {
        Ok(1) => Ok(()),
        Ok(n) if n > 1 => Err(Connections),
        _ => Err(SessionsUnknown),
    }
}

pub(super) fn listener(
    raw: &str,
    must_find_sshd: bool,
) -> Result<Option<&'static str>, RemoteIssue> {
    let active = active_listener(raw)?;
    if must_find_sshd && active != Some("sshd.service") {
        return Err(SessionsUnknown);
    }
    Ok(active)
}

async fn check_listeners(must_find_sshd: bool) -> Result<(), RemoteIssue> {
    let list = read_systemctl(
        false,
        &[
            "list-units",
            "--all",
            "--output=json",
            "--",
            "sshd.service",
            "ssh.service",
            "sshd@*.service",
            "ssh@*.service",
            "sshd.socket",
            "ssh.socket",
            "dropbear.service",
            "dropbear@*.service",
            "dropbear.socket",
        ],
        LIMIT,
    )
    .await
    .map_err(|_| SessionsUnknown)?;
    if let Some(unit) = listener(&list, must_find_sshd)? {
        let raw = read_systemctl(
            false,
            &[
                "show",
                "--all",
                "--property=Id,ActiveState,SubState,Job,MainPID,ControlPID,TasksCurrent",
                "--",
                unit,
            ],
            4096,
        )
        .await
        .map_err(|_| SessionsUnknown)?;
        alone(&raw, unit)?;
    }
    Ok(())
}

pub(super) async fn quiet(stop: bool, must_find_sshd: bool) -> Result<(), RemoteIssue> {
    if !stop {
        return Ok(());
    }
    tokio::time::timeout(WAIT, check_listeners(must_find_sshd))
        .await
        .map_err(|_| SessionsUnknown)?
}
