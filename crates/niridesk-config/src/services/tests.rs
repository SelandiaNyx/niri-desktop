//! Pure synthetic manager records. No external commands, package queries,
//! user/session paths, credentials or privileged programs are consulted.

use super::*;
use crate::proof;

mod container_guard;
mod firewall;
mod remote;

fn record(unit: &str) -> (Target, Snapshot) {
    let target = Target {
        unit: unit.into(),
        user: false,
        package: None,
    };
    let mut view = parse_show(&target, &show(unit)).unwrap();
    view.digest = proof::content("fixture", Some(unit));
    (target, view)
}

fn show(unit: &str) -> String {
    format!(
        "Id={unit}\nNames={unit}\nLoadState=loaded\nActiveState=inactive\nSubState=dead\n\
        UnitFileState=disabled\nFragmentPath=/usr/lib/systemd/system/{unit}\nDropInPaths=\nTransient=no\n\
        NeedDaemonReload=no\nJob=\nCanStart=yes\nCanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\n\
        StateChangeTimestampMonotonic=4123\nInvocationID=\nType=simple\nRemainAfterExit=no\nResult=success\n\
        ConditionResult=yes\nTriggeredBy=demo.socket\nConflicts=shutdown.target\nRequires=basic.target demo.socket\n"
    )
}

#[test]
fn aliases_and_relationship_sets_are_order_independent_but_membership_bound() {
    let (target, mut view) = record("demo.service");
    view.digest.clear();
    let changed = |raw: &str| parse_show(&target, raw).unwrap();
    let first =
        show("demo.service").replace("Names=demo.service", "Names=demo.service other.service");
    assert_eq!(
        changed(&first),
        changed(
            &first
                .replace(
                    "Names=demo.service other.service",
                    "Names=other.service demo.service"
                )
                .replace("basic.target demo.socket", "demo.socket basic.target")
        )
    );
    assert_ne!(view.properties, changed(&first).properties);
    for other in [
        show("demo.service").replace("demo.socket", "new.socket"),
        show("demo.service").replace("4123", "4173"),
        show("demo.service").replace(
            "DropInPaths=",
            "DropInPaths=/etc/systemd/system/demo.service.d/extra.conf",
        ),
    ] {
        assert_ne!(view.properties, changed(&other).properties);
    }
    for wrong in [
        "other.timer",
        "foo@.timer",
        "../bad.service",
        "--extra.service",
    ] {
        assert!(parse_show(&target, &first.replace("other.service", wrong)).is_err());
    }
}

#[test]
fn only_a_concrete_review_can_cross_the_authorization_boundary() {
    let (mut target, view) = record("demo.service");
    let req = Request::new(1001, &target, SystemdUnitAction::Start, &view, None).unwrap();
    assert_eq!(Request::parse(&req.arguments()), Some(req.clone()));
    assert!(req.verify(&view, None).is_ok());
    let now = Request::tick();
    assert!(req.timely(now));
    assert!(!req.timely(now + 55));
    assert!(!req.timely(-1));
    assert!(Request::new(0, &target, SystemdUnitAction::Start, &view, None).is_err());
    for (i, value) in [
        (0, "other"),
        (1, "single.restart;"),
        (1, "single.mask"),
        (1, "timer.stop"),
        (2, "-h.service"),
        (2, "foo@.service"),
        (2, "../../foo.service"),
        (2, "foo.service\n"),
        (2, "demo.target"),
        (3, "/other"),
        (4, "hash"),
        (5, "-1.110.hash"),
    ] {
        let mut args = req.arguments();
        args[i] = value.into();
        assert!(Request::parse(&args).is_none(), "{value}");
    }
    let mut args = req.arguments().to_vec();
    args.push("--now".into());
    assert!(Request::parse(&args).is_none());
    for (i, value) in [(1, "single.restart"), (2, "different.service")] {
        let mut args = req.arguments();
        args[i] = value.into();
        let tampered = Request::parse(&args).unwrap();
        assert!(tampered.verify(&view, None).is_err());
    }
    target.user = true;
    assert!(Request::new(1001, &target, SystemdUnitAction::Start, &view, None).is_err());
}

#[test]
fn package_or_timer_context_cannot_be_shed_or_widened() {
    let (mut target, view) = record("demo.service");
    let (timer, mut schedule) = record("nightly.timer");
    schedule.trigger_service = Some("demo.service".into());
    let action = SystemdUnitAction::Start;
    let req = Request::new(1001, &target, action, &view, Some((&timer, &schedule))).unwrap();
    assert_eq!(Request::parse(&req.arguments()), Some(req.clone()));
    assert!(req.verify(&view, None).is_err());
    assert!(req.verify(&view, Some(&schedule)).is_ok());
    let mut changed = schedule.clone();
    changed.trigger_service = Some("other.service".into());
    assert!(req.verify(&view, Some(&changed)).is_err());
    for (scope, extra) in [
        ("package.start", "other"),
        ("single.start", "none"),
        ("timer.start", "monthly.timer"),
    ] {
        let mut args = req.arguments();
        args[1] = scope.into();
        args[3] = extra.into();
        assert!(
            Request::parse(&args)
                .unwrap()
                .verify(
                    &view,
                    if scope.starts_with("timer") {
                        Some(&schedule)
                    } else {
                        None
                    }
                )
                .is_err()
        );
    }
    target.package = Some("demo-tools".into());
    assert!(Request::new(1001, &target, action, &view, Some((&timer, &schedule))).is_err());
    let pkg = Request::new(1001, &target, action, &view, None).unwrap();
    let mut edited = pkg.arguments();
    edited[3] = "other-package".into();
    assert!(
        Request::parse(&edited)
            .unwrap()
            .verify(&view, None)
            .is_err()
    );
    for extra in ["--option", "../other", "x|y", "A", ""] {
        edited[3] = extra.into();
        assert!(Request::parse(&edited).is_none());
    }
}

#[test]
fn executable_identity_and_installed_link_revision_are_part_of_the_proof() {
    let (target, mut view) = record("demo.service");
    view.install = Some(InstallProof {
        enabled: false,
        identity: "first".into(),
        links: ["default.target.wants/demo.service".into()].into(),
    });
    let request = Request::new(1001, &target, SystemdUnitAction::Enable, &view, None).unwrap();
    for edit in 0..8 {
        let mut current = view.clone();
        match edit {
            0 => current.install.as_mut().unwrap().identity = "different inode".into(),
            1 => current.install.as_mut().unwrap().enabled = true,
            2 => {
                current.names.insert("systemd-logind.service".into());
            }
            3 => current.digest = proof::content("fixture", Some("another definition")),
            4 => current.properties = proof::content("fixture", Some("another alias")),
            5 => current.pending = true,
            6 => {
                current
                    .install
                    .as_mut()
                    .unwrap()
                    .links
                    .insert("other.service".into());
            }
            _ => current.invocation = "new process".into(),
        }
        assert!(request.verify(&current, None).is_err());
    }
    assert!(program_identity("systemctl").is_err());
    assert!(program_identity("/mnt/another/systemctl").is_err());
}
