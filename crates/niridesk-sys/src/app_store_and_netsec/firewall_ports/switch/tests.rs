//! In-memory host switch checks. No systemd, firewall or Polkit invocations.
use super::*;

fn state(running: bool, enabled: bool, active: bool) -> State {
    State {
        unit: Unit {
            loaded: true,
            running,
            enabled,
        },
        active,
    }
}

#[test]
fn refuses_remote_stale_or_mismatched_host() {
    let before = state(false, false, false);
    for issue in [
        FirewallIssue::RemoteAccess,
        FirewallIssue::Conflict,
        FirewallIssue::Unreadable,
    ] {
        let blocked = switch(
            HostFirewallBackend::Ufw,
            true,
            || Ok(before),
            |_| panic!("guard failure must precede Polkit"),
            || Err(issue),
        );
        assert_eq!(blocked, Err(issue));
    }
    let stale = switch(
        HostFirewallBackend::Firewalld,
        false,
        || Ok(before),
        |_| panic!("already disabled"),
        || Ok(()),
    );
    assert_eq!(stale, Err(FirewallIssue::Stale));
}

#[test]
fn cancelling_second_ufw_prompt_restores_previous_service_flags() {
    for (running, enabled, expected) in [
        (
            false,
            false,
            vec!["systemctl", "disable", "--now", "ufw.service"],
        ),
        (false, true, vec!["systemctl", "stop", "ufw.service"]),
        (true, false, vec!["systemctl", "disable", "ufw.service"]),
    ] {
        let before = state(running, enabled, false);
        let ready = state(true, true, false);
        let mut snapshots = [before, before, ready, ready, ready, ready, before].into_iter();
        let mut writes = vec![];
        let result = switch(
            HostFirewallBackend::Ufw,
            true,
            || Ok(snapshots.next().unwrap()),
            |args| {
                writes.push(args.to_vec());
                if args[0] == "ufw" {
                    Err(FirewallIssue::Cancelled)
                } else {
                    Ok(())
                }
            },
            || Ok(()),
        );
        assert_eq!(result, Err(FirewallIssue::Cancelled));
        assert_eq!(writes[1], ["ufw", "enable"]);
        assert_eq!(writes[2], expected);
    }
}

#[test]
fn partially_enabled_service_rolls_back_only_its_startup_link() {
    let before = state(false, false, false);
    let partial = state(false, true, false);
    let mut snapshots = [before, before, partial, partial, before].into_iter();
    let mut writes = vec![];
    let result = switch(
        HostFirewallBackend::Ufw,
        true,
        || Ok(snapshots.next().unwrap()),
        |argv| {
            writes.push(argv.to_vec());
            if writes.len() == 1 {
                Err(FirewallIssue::Failed)
            } else {
                Ok(())
            }
        },
        || Ok(()),
    );
    assert_eq!(result, Err(FirewallIssue::Failed));
    assert_eq!(writes[1], ["systemctl", "disable", "ufw.service"]);
}

#[test]
fn changed_service_state_between_guard_and_command_blocks_authorization() {
    let mut snapshots = [state(true, true, true), state(false, true, false)].into_iter();
    let result = switch(
        HostFirewallBackend::Firewalld,
        false,
        || Ok(snapshots.next().unwrap()),
        |_| panic!("stale service state"),
        || Ok(()),
    );
    assert_eq!(result, Err(FirewallIssue::Stale));
}

#[test]
fn unverified_host_operation_cannot_report_success_or_overwrite_external_state() {
    let before = state(true, true, true);
    let result = switch(
        HostFirewallBackend::Firewalld,
        false,
        || Ok(before),
        |_| Ok(()),
        || Ok(()),
    );
    assert_eq!(result, Err(FirewallIssue::Unverified));
    assert_eq!(
        compare_saved(
            "public (active)\n  ports: 80/tcp",
            "public\n  ports: 80/tcp"
        ),
        Ok(())
    );
    assert_eq!(
        compare_saved("public\n  ports: 80/tcp", "public\n  ports:"),
        Err(FirewallIssue::Protected)
    );
}
