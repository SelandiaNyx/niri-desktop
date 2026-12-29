//! Isolated review and readback tests. Fake manager records only.
//! No probe, root command, socket, session, service or network access.

use super::*;
use FirewallField::*;
use niridesk_config::firewall::Unit;

fn state(backend: Backend, running: bool, enabled: bool) -> State {
    State {
        backend,
        status: Managers {
            backend: Some(backend),
            unit: Unit {
                loaded: true,
                running,
                enabled,
            },
            conflict: false,
            revision: "manager-1".into(),
        },
        protection: running,
        version: "revision-1".into(),
        policy_version: "policy-1".into(),
        saved_version: "saved-1".into(),
        zone: None,
        count: 1,
        issue: None,
    }
}

#[test]
fn separates_the_two_service_axes_and_never_restarts() {
    use SystemdUnitAction::*;
    assert_eq!(Protection.action(true), Start);
    assert_eq!(Protection.action(false), Stop);
    assert_eq!(Startup.action(true), Enable);
    assert_eq!(Startup.action(false), Disable);
    for backend in [Backend::Ufw, Backend::Firewalld] {
        let observed = state(backend, true, false);
        assert!(observed.value(Protection) && !observed.value(Startup));
        assert!(observed.service(Startup));
        assert_eq!(observed.service(Protection), backend == Backend::Firewalld);
    }
}

#[tokio::test]
async fn no_second_manager_unknown_state_or_remote_session_is_eligible() {
    for issue in [
        Issue::RemoteAccess,
        Issue::Unreadable,
        Issue::Denied,
        Issue::Protected,
        Issue::Conflict,
    ] {
        let mut observed = state(Backend::Ufw, true, true);
        observed.issue = Some(issue);
        for field in FirewallField::ALL {
            assert!(matches!(observed.propose(field).await,Err(e) if e==issue));
        }
    }
    let mut status = state(Backend::Firewalld, true, true);
    status.status.conflict = true;
    assert_eq!(status.allows(Startup), Err(Issue::Conflict));
    status.status.conflict = false;
    status.protection = false;
    assert_eq!(status.allows(Protection), Err(Issue::Stale));
}

#[tokio::test]
async fn configuration_drift_blocks_undo_even_when_displayed_state_is_unchanged() {
    let before = state(Backend::Ufw, false, true);
    let change = before.propose(Protection).await.unwrap();
    assert!(change.enabled());
    for i in 0..6 {
        let mut changed = change.clone();
        match i {
            0 => changed.state.version.push('x'),
            1 => changed.state.status.revision.push('y'),
            2 => changed.state.count += 1,
            3 => changed.enabled = false,
            4 => changed.state.backend = Backend::Firewalld,
            _ => changed.state.status.unit.enabled = false,
        }
        assert!(!change.same(&changed));
    }
    assert!(change.same(&change));
    let mut after = before.clone();
    after.protection = true;
    assert!(change.readback(&after));
    after.saved_version.push('x');
    assert!(!change.readback(&after));
    after.saved_version = before.saved_version.clone();
    after.status.unit.enabled = false;
    assert!(!change.readback(&after));
    after.status.unit.enabled = true;
    after.count += 1;
    assert!(!change.readback(&after));
}
