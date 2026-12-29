//! Firewall-specific target checks using synthetic manager and package
//! receipts. Ordinary package controls, aliases and timers have no authority.

use super::record;
use crate::services::{
    InstallProof, Request, ServiceError, SystemdUnitAction::*, check, requires_firewall_review,
};

#[test]
fn indirect_firewall_actions_are_protected_but_default_manager_conflicts_are_expected() {
    use super::show;
    use crate::services::parse_show;
    let (target, _) = record("ordinary.timer");
    for props in [
        "Unit=firewalld.service\nTriggers=ordinary.service",
        "Unit=ordinary.service\nTriggers=nftables.service",
        "Unit=ordinary.service\nTriggers=ordinary.service dbus-org.fedoraproject.FirewallD1.service",
    ] {
        let raw = format!("{}{props}\n", show(&target.unit));
        assert_eq!(parse_show(&target, &raw), Err(ServiceError::Protected));
    }
    let (target, _) = record("demo.socket");
    let raw = format!("{}Triggers=ufw.service\n", show(&target.unit));
    assert_eq!(parse_show(&target, &raw), Err(ServiceError::Protected));
    for extra in [
        "Wants=firewalld.service",
        "BoundBy=ipset.service",
        "RequiredBy=ebtables.service",
    ] {
        let report = format!("{}{extra}\n", show(&target.unit));
        let view = parse_show(&target, &report).unwrap();
        if extra.starts_with("Wants") {
            assert!(view.unsafe_start)
        } else {
            assert!(view.unsafe_stop)
        }
    }
    let (mut daemon, _) = record("firewalld.service");
    daemon.package = Some("firewalld".into());
    let shape = |name: &str| {
        show(name).replace(
            "shutdown.target",
            "shutdown.target iptables.service ip6tables.service ebtables.service ipset.service",
        )
    };
    assert!(
        !parse_show(&daemon, &shape(&daemon.unit))
            .unwrap()
            .unsafe_start
    );
    assert!(
        parse_show(&target, &shape(&target.unit))
            .unwrap()
            .unsafe_start
    );
}

#[test]
fn ordinary_requests_and_timer_aliases_do_not_grant_firewall_authority() {
    for name in [
        "ufw.service",
        "dbus-org.fedoraproject.FirewallD1.service",
        "firewalld.timer",
        "nftables@outside.service",
        "ip6tables.socket",
        "shorewall6.service",
    ] {
        assert!(requires_firewall_review(name, false));
        assert!(!requires_firewall_review(name, true));
    }
    for name in [
        "network.service",
        "iptables-view.service",
        "nftables-editor.timer",
    ] {
        assert!(!requires_firewall_review(name, false));
    }
    let (mut target, mut view) = record("firewalld.service");
    view.triggered = false;
    view.names
        .insert("dbus-org.fedoraproject.FirewallD1.service".into());
    assert_eq!(check(&target, Start, &view), Err(ServiceError::Protected));
    target.package = Some("firewalld".into());
    assert_eq!(
        Request::new(1000, &target, Start, &view, None),
        Err(ServiceError::Protected)
    );
    let request = Request::new_firewall(1000, &target, Start, &view, &view.digest).unwrap();
    let args = request.arguments();
    assert_eq!(args[1], "firewall.start");
    assert_eq!(Request::parse(&args), Some(request.clone()));
    request.verify(&view, None).unwrap();
    assert_eq!(request.firewall_revision(), Some(view.digest.as_str()));
    let mut changed = args.clone();
    changed[3] = format!("firewalld:{}", crate::proof::content("changed", None));
    assert_eq!(
        Request::parse(&changed).unwrap().verify(&view, None),
        Err(ServiceError::Changed)
    );
    assert!(Request::new_firewall(1000, &target, Start, &view, "").is_err());
    for (i, value) in [
        (1, "package.start"),
        (1, "firewall.restart"),
        (2, "ufw.service"),
        (3, "ufw"),
    ] {
        let mut stale = args.clone();
        stale[i] = value.into();
        assert!(Request::parse(&stale).is_none());
    }
    for i in 0..6 {
        let mut altered = view.clone();
        match i {
            0 => altered.triggered = true,
            1 => altered.oneshot = true,
            2 => altered.additions.push("custom.conf".into()),
            3 => assert!(altered.names.insert("other.service".into())),
            4 => altered.status.enablement = "enabled-runtime".into(),
            _ => altered.trigger_service = Some("nftables.service".into()),
        }
        assert_eq!(
            check(&target, Start, &altered),
            Err(ServiceError::Protected)
        );
        assert!(request.verify(&altered, None).is_err());
    }
    let (other, mut view) = record("unrelated.service");
    view.names.insert("ufw.service".into());
    assert_eq!(check(&other, Start, &view), Err(ServiceError::Protected));
    let (timer, mut schedule) = record("working.timer");
    schedule.trigger_service = Some("firewalld.service".into());
    assert_eq!(
        check(&timer, Start, &schedule),
        Err(ServiceError::Protected)
    );
    let (target, view) = record("other.service");
    schedule.trigger_service = Some(target.unit.clone());
    schedule.names.insert("ufw.timer".into());
    assert_eq!(
        Request::new(1000, &target, Start, &view, Some((&timer, &schedule))),
        Err(ServiceError::Protected)
    );
}

#[test]
fn ufw_allows_only_independent_unit_installation() {
    let (mut target, mut state) = record("ufw.service");
    target.package = Some("ufw".into());
    state.oneshot = false;
    state.triggered = false;
    state.install = Some(InstallProof {
        identity: state.digest.clone(),
        enabled: false,
        links: ["multi-user.target.wants/ufw.service".into()].into(),
    });
    for action in [Start, Stop, Restart] {
        assert_eq!(
            Request::new_firewall(1000, &target, action, &state, &state.digest),
            Err(ServiceError::Protected)
        );
    }
    let approved = Request::new_firewall(1000, &target, Enable, &state, &state.digest).unwrap();
    assert_eq!(Request::parse(&approved.arguments()), Some(approved));
    state.status.active = "active".into();
    state.status.sub_state = "exited".into();
    assert!(Request::new_firewall(1000, &target, Enable, &state, &state.digest).is_ok());
    state.oneshot = true;
    assert_eq!(
        Request::new_firewall(1000, &target, Enable, &state, &state.digest),
        Err(ServiceError::Protected)
    );
    state.oneshot = false;
    target.package = Some("nftables".into());
    assert_eq!(
        Request::new_firewall(1000, &target, Enable, &state, &state.digest),
        Err(ServiceError::Protected)
    );
}
