//! Whole-firewall switch for the security card. Reject a changed manager,
//! remote sessions and transient firewalld rules before authorization. Enabling
//! UFW may need its systemd unit first. If the final action fails, restore only
//! the service flags we changed and only after verifying UFW is still off.

use std::path::Path;

use super::environment::{self, MutationGuard, Unit};
use super::{FirewallBackendKind, FirewallIssue, ufw};
use crate::app_store_and_netsec::POLKIT_SHORT_TIMEOUT;
use crate::app_store_and_netsec::host_controls::{
    HostFirewallBackend, build_host_firewall_toggle_command,
};
use crate::polkit::{PkexecError, run_pkexec_strict_sync};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    unit: Unit,
    active: bool,
}

fn observe(backend: HostFirewallBackend) -> Result<State, FirewallIssue> {
    let status = environment::managers()?;
    if status.conflict {
        return Err(FirewallIssue::Conflict);
    }
    let unit = status.unit;
    let active = match (backend, status.backend) {
        (HostFirewallBackend::Ufw, FirewallBackendKind::Ufw) => {
            let enabled = ufw::setting(Path::new("/etc/ufw/ufw.conf"), "ENABLED")?;
            if enabled && !unit.running {
                return Err(FirewallIssue::Conflict);
            }
            enabled
        }
        (HostFirewallBackend::Firewalld, FirewallBackendKind::Firewalld) => unit.running,
        _ => return Err(FirewallIssue::Stale),
    };
    Ok(State { unit, active })
}

fn compare_saved(live: &str, saved: &str) -> Result<(), FirewallIssue> {
    // "(active)" is a runtime annotation on a zone, not part of its name.
    // Any other difference may identify a temporary administrator rule.
    let normalize = |s: &str| {
        s.lines()
            .map(|l| {
                {
                    if l.starts_with(char::is_whitespace) {
                        l
                    } else {
                        l.trim_end_matches(" (active)")
                    }
                }
                .to_owned()
            })
            .collect::<Vec<_>>()
    };
    if normalize(live) != normalize(saved) {
        return Err(FirewallIssue::Protected);
    }
    Ok(())
}

fn protect_runtime() -> Result<(), FirewallIssue> {
    for query in [
        &["--list-all-zones"][..],
        &["--list-all-policies"],
        &["--get-ipsets"],
        &["--direct", "--get-all-rules"],
        &["--direct", "--get-all-chains"],
        &["--direct", "--get-all-passthroughs"],
    ] {
        let live = environment::read_command("firewall-cmd", query)?;
        let mut args = vec!["--permanent"];
        args.extend_from_slice(query);
        let saved = environment::read_command("firewall-cmd", &args)?;
        compare_saved(&live, &saved)?;
        // ipset entries have independent lifetimes not covered by a name list.
        if query == ["--get-ipsets"] && !live.trim().is_empty() {
            return Err(FirewallIssue::Protected);
        }
    }
    Ok(())
}

fn privileged(args: &[String]) -> Result<(), FirewallIssue> {
    run_pkexec_strict_sync(args, POLKIT_SHORT_TIMEOUT, "host firewall")
        .map(|_| ())
        .map_err(|e| match e {
            PkexecError::Dismissed => FirewallIssue::Cancelled,
            PkexecError::AuthOrExecFailed(_) | PkexecError::NotFound => FirewallIssue::Denied,
            _ => FirewallIssue::Failed,
        })
}

fn service_args(unit: Unit, undo: bool) -> Vec<String> {
    let mut args = vec!["systemctl".to_owned()];
    match (unit.enabled, unit.running, undo) {
        (false, false, false) => args.extend(["enable".into(), "--now".into()]),
        (false, false, true) => args.extend(["disable".into(), "--now".into()]),
        (false, true, false) => args.push("enable".into()),
        (false, true, true) => args.push("disable".into()),
        (true, false, false) => args.push("start".into()),
        (true, false, true) => args.push("stop".into()),
        (true, true, _) => return vec![],
    }
    args.push("ufw.service".into());
    args
}

fn switch(
    backend: HostFirewallBackend,
    enable: bool,
    mut read: impl FnMut() -> Result<State, FirewallIssue>,
    mut write: impl FnMut(&[String]) -> Result<(), FirewallIssue>,
    guard: impl Fn() -> Result<(), FirewallIssue>,
) -> Result<(), FirewallIssue> {
    let before = read()?;
    if before.active == enable {
        return Err(FirewallIssue::Stale);
    }
    let prepare = backend == HostFirewallBackend::Ufw
        && enable
        && !(before.unit.enabled && before.unit.running);
    let ready = State {
        unit: Unit {
            loaded: true,
            enabled: true,
            running: true,
        },
        active: false,
    };
    if prepare {
        guard()?;
        if read() != Ok(before) {
            return Err(FirewallIssue::Stale);
        }
        let result = write(&service_args(before.unit, false));
        let observed = read().map_err(|_| FirewallIssue::Unverified)?;
        if observed == before {
            return result.and(Err(FirewallIssue::Unverified));
        }
        if observed != ready || result.is_err() {
            // A failed "enable --now" can leave only the startup link installed.
            // Restore just the attributes that moved towards the requested state.
            if observed.active
                || !observed.unit.loaded
                || (before.unit.running && !observed.unit.running)
                || (before.unit.enabled && !observed.unit.enabled)
                || matches!(
                    result,
                    Err(FirewallIssue::Cancelled | FirewallIssue::Denied)
                )
            {
                return Err(FirewallIssue::Unverified);
            }
            let unchanged = Unit {
                loaded: true,
                enabled: before.unit.enabled == observed.unit.enabled,
                running: before.unit.running == observed.unit.running,
            };
            guard().map_err(|_| FirewallIssue::Unverified)?;
            if read() != Ok(observed) {
                return Err(FirewallIssue::Unverified);
            }
            write(&service_args(unchanged, true)).map_err(|_| FirewallIssue::Unverified)?;
            if read() != Ok(before) {
                return Err(FirewallIssue::Unverified);
            }
            return Err(FirewallIssue::Failed);
        }
    }
    let argv = build_host_firewall_toggle_command(backend, enable);
    let expected = if prepare { ready } else { before };
    if let Err(issue) = guard() {
        return Err(if prepare {
            FirewallIssue::Unverified
        } else {
            issue
        });
    }
    if read() != Ok(expected) {
        return Err(if prepare {
            FirewallIssue::Unverified
        } else {
            FirewallIssue::Stale
        });
    }
    let result = write(&argv[1..]);
    let observed = read().map_err(|_| FirewallIssue::Unverified)?;
    if result.is_err() && observed == before {
        return result;
    }
    if prepare && observed == ready {
        guard().map_err(|_| FirewallIssue::Unverified)?;
        if read() != Ok(ready) {
            return Err(FirewallIssue::Unverified);
        }
        write(&service_args(before.unit, true)).map_err(|_| FirewallIssue::Unverified)?;
        if read() != Ok(before) {
            return Err(FirewallIssue::Unverified);
        }
        return result.and(Err(FirewallIssue::Failed));
    }
    if result.is_err()
        || observed.active != enable
        || (backend == HostFirewallBackend::Firewalld && observed.unit.enabled != enable)
    {
        return Err(FirewallIssue::Unverified);
    }
    Ok(())
}

/// Blocking by design. Call on a worker thread after explicit confirmation.
pub fn toggle_confirmed_firewall(
    backend: HostFirewallBackend,
    enable: bool,
) -> Result<(), FirewallIssue> {
    let _guard = MutationGuard::acquire()?;
    switch(
        backend,
        enable,
        || observe(backend),
        privileged,
        || {
            environment::guard_remote()?;
            if backend == HostFirewallBackend::Firewalld && !enable {
                protect_runtime()?;
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests;
