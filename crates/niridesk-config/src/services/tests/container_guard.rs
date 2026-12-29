//! Validate container manager policy and sealed service requests against
//! synthetic records. No calls to real package, user or system managers.

use super::*;
use crate::services::container::{Kind, managed};
use SystemdUnitAction::*;

#[test]
fn container_scope_requires_exact_vendor_units_and_a_policy_token() {
    for kind in Kind::ALL {
        let target = kind.target();
        let (_, mut before) = record(kind.unit());
        before.triggered = false;
        let version = proof::content("manager", Some(kind.unit()));
        assert_eq!(
            Request::new(1001, &target, Start, &before, None),
            Err(ServiceError::Protected)
        );
        assert!(Request::new_container(1001, &target, Restart, &before, &version).is_err());
        let request = Request::new_container(1001, &target, Start, &before, &version).unwrap();
        assert_eq!(request.container_revision(), Some(version.as_str()));
        assert!(request.firewall_revision().is_none());
        let args = request.arguments();
        assert_eq!(args[1], "container.start");
        assert_eq!(Request::parse(&args), Some(request.clone()));
        request.verify(&before, None).unwrap();
        for bad in [
            "single.start",
            "package.start",
            "firewall.start",
            "container.restart",
        ] {
            let mut edited = args.clone();
            edited[1] = bad.into();
            assert!(Request::parse(&edited).is_none())
        }
        let mut changed = args.clone();
        changed[3] = format!("{}:{}", kind.package(), proof::content("other", None));
        assert_eq!(
            Request::parse(&changed).unwrap().verify(&before, None),
            Err(ServiceError::Changed)
        );
        let mut user = target.clone();
        user.user = true;
        assert!(Request::new_container(1001, &user, Start, &before, &version).is_err());
        before.additions.push("custom.conf".into());
        assert!(Request::new_container(1001, &target, Start, &before, &version).is_err());
    }
}

#[test]
fn renamed_sockets_schedules_and_aliases_do_not_gain_manager_authority() {
    for name in [
        "docker.service",
        "docker.socket",
        "docker@guest.service",
        "libvirtd-ro.socket",
        "waydroid-session.service",
        "virtqemud.socket",
        "podman.service",
        "podman.timer",
    ] {
        assert!(managed(name, false));
        assert!(managed(name, true));
    }
    for name in [
        "podman-view.service",
        "docker-tools.service",
        "libvirt-viewer.service",
        "demo.timer",
    ] {
        assert!(!managed(name, false));
    }
    let (target, mut view) = record("alias.service");
    view.names.insert("docker.service".into());
    assert_eq!(check(&target, Start, &view), Err(ServiceError::Protected));
    let (target, _) = record("other.timer");
    for data in [
        "Unit=docker.service\nTriggers=other.service",
        "Unit=other.service\nTriggers=libvirtd.service",
    ] {
        assert_eq!(
            parse_show(&target, &format!("{}{data}\n", show(&target.unit))),
            Err(ServiceError::Protected)
        );
    }
    let (socket, _) = record("alternate.socket");
    assert_eq!(
        parse_show(
            &socket,
            &format!("{}Triggers=podman.service\n", show(&socket.unit))
        ),
        Err(ServiceError::Protected)
    );
    let podman = Kind::Podman.target();
    assert!(
        parse_show(
            &podman,
            &format!("{}Triggers=podman.service\n", show(&podman.unit))
        )
        .is_ok()
    );
    let docker = Kind::Docker.target();
    let raw = show(&docker.unit).replace("demo.socket", "docker.socket");
    assert!(!parse_show(&docker, &raw).unwrap().unsafe_start);
    let observer = record("other.service").0;
    let raw = show(&observer.unit).replace("demo.socket", "docker.socket");
    assert!(parse_show(&observer, &raw).unwrap().unsafe_start);
}

#[test]
fn ordinary_autostart_cannot_schedule_indirect_activation_or_conflicts() {
    let install = |name: &str, enabled| InstallProof {
        enabled,
        identity: "fixture".into(),
        links: [format!("multi-user.target.wants/{name}").into()].into(),
    };
    let target = record("ordinary.service").0;
    for edge in [
        "Wants=docker.service",
        "Wants=virtqemud.socket",
        "Wants=sshd.service",
        "Wants=ufw.service",
        "Wants=waydroid-container.service",
        "Wants=podman.socket",
    ] {
        let mut view = parse_show(&target, &format!("{}{edge}\n", show(&target.unit))).unwrap();
        view.install = Some(install(&target.unit, false));
        for op in [Start, Enable] {
            assert_eq!(check(&target, op, &view), Err(ServiceError::Protected));
        }
        view.install = Some(install(&target.unit, true));
        view.status.enablement = "enabled".into();
        assert_eq!(check(&target, Disable, &view), Ok(()));
    }
    let blocked = show(&target.unit).replace("shutdown.target", "shutdown.target sshd.service");
    let mut view = parse_show(&target, &blocked).unwrap();
    view.install = Some(install(&target.unit, false));
    assert_eq!(check(&target, Enable, &view), Err(ServiceError::Protected));

    for (unit, owner, edge) in [
        (
            "docker.service",
            "docker",
            "Wants=containerd.service docker.socket network-online.target",
        ),
        ("podman.socket", "podman", "Triggers=podman.service"),
        (
            "libvirtd.service",
            "libvirt",
            "Wants=virtlockd.socket virtlogd.socket libvirtd.socket",
        ),
        (
            "waydroid-container.service",
            "waydroid",
            "Wants=network.target",
        ),
        ("firewalld.service", "firewalld", "Wants=network-pre.target"),
        ("sshd.service", "openssh", "Wants=sshdgenkeys.service"),
        ("ordinary.service", "fixture", "Wants=network-online.target"),
    ] {
        let mut target = record(unit).0;
        target.package = Some(owner.into());
        let base = show(unit).replace("TriggeredBy=demo.socket", "TriggeredBy=");
        let mut view = parse_show(&target, &format!("{base}{edge}\n")).unwrap();
        view.install = Some(install(unit, false));
        assert_eq!(check(&target, Enable, &view), Ok(()), "{unit}");
    }
}
