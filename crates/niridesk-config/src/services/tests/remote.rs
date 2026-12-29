//! Synthetic systemd evidence. No unit files, services or credentials are
//! accessed. The same policy is used by the caller and system verifier.

use super::{record, show};
use crate::services::{
    Request, ServiceError, SystemdUnitAction::*, check, parse_show, requires_remote_review,
};

#[test]
fn only_exact_remote_packages_and_clean_definitions_can_be_reviewed() {
    for (unit, owner) in [
        ("sshd.service", "openssh"),
        ("tailscaled.service", "tailscale"),
    ] {
        let (mut target, mut view) = record(unit);
        view.triggered = false;
        assert_eq!(check(&target, Start, &view), Err(ServiceError::Protected));
        target.package = Some("unrelated".into());
        assert_eq!(check(&target, Start, &view), Err(ServiceError::Protected));
        target.package = Some(owner.into());
        assert_eq!(check(&target, Start, &view), Ok(()));
        let request = Request::new(1000, &target, Start, &view, None).unwrap();
        request.verify(&view, None).unwrap();
        assert_eq!(check(&target, Restart, &view), Err(ServiceError::Protected));
        for mutation in 0..5 {
            let mut changed = view.clone();
            match mutation {
                0 => changed.triggered = true,
                1 => changed.additions.push("custom.conf".into()),
                2 => assert!(changed.names.insert("other.service".into())),
                3 => changed.oneshot = true,
                _ => changed.status.active = "failed".into(),
            }
            assert_eq!(
                check(&target, Start, &changed),
                Err(ServiceError::Protected)
            );
            assert!(request.verify(&changed, None).is_err());
        }
    }
}

#[test]
fn aliases_socket_activated_instances_and_portals_are_protected_in_the_correct_scope() {
    for (name, user) in [
        ("sshd.socket", false),
        ("ssh.socket", false),
        ("sshd@connection.service", false),
        ("ssh.service", false),
        ("tailscaled.timer", false),
        ("xdg-desktop-portal.service", true),
        ("xdg-desktop-portal-gnome.service", true),
        ("plasma-xdg-desktop-portal-kde.service", true),
    ] {
        assert!(requires_remote_review(name, user));
        assert!(!requires_remote_review(name, !user));
        let (mut target, mut view) = record(name);
        target.user = user;
        for action in [Start, Stop, Enable, Disable, Restart] {
            assert_eq!(check(&target, action, &view), Err(ServiceError::Protected));
        }
        view.names.insert("custom.service".into());
        target.unit = "custom.service".into();
        assert_eq!(check(&target, Start, &view), Err(ServiceError::Protected));
    }
    for name in [
        "ssh-agent.service",
        "sshfs.service",
        "sshdgenkeys.service",
        "my-ssh.timer",
    ] {
        assert!(!requires_remote_review(name, false));
    }
}

#[test]
fn unrelated_timer_cannot_start_a_listener_by_trigger_or_disagreeing_unit() {
    let (target, _) = record("nightly.timer");
    for props in [
        "Unit=sshd.service\nTriggers=sshd.service",
        "Unit=sshd.service\nTriggers=demo.service",
        "Unit=demo.service\nTriggers=tailscaled.service",
        "Unit=demo.service\nTriggers=demo.service sshd@ssh.service",
    ] {
        let raw = format!("{}{props}\n", show("nightly.timer"));
        assert_eq!(parse_show(&target, &raw), Err(ServiceError::Protected));
    }
}

#[test]
fn ordinary_timer_request_cannot_hide_a_remote_alias_after_review() {
    let (target, view) = record("demo.service");
    let (timer, mut schedule) = record("nightly.timer");
    schedule.trigger_service = Some(target.unit.clone());
    let request = Request::new(1000, &target, Start, &view, Some((&timer, &schedule))).unwrap();
    assert!(request.verify(&view, Some(&schedule)).is_ok());
    schedule.names.insert("sshd.timer".into());
    assert!(request.verify(&view, Some(&schedule)).is_err());
    assert!(matches!(
        Request::new(1000, &target, Start, &view, Some((&timer, &schedule))),
        Err(ServiceError::Protected)
    ));
}
