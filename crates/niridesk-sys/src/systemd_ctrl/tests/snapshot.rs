//! Synthetic systemctl show, cat and package-owner responses. Tests do not contact a
//! manager, read vendor files, run pacman or authenticate.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;

fn target() -> Target {
    Target {
        unit: "demo.service".into(),
        user: true,
        package: Some("demo-bin".into()),
    }
}

const UNIT: &str = "\
Id=demo.service
Names=demo.service app.service
LoadState=loaded
ActiveState=active
SubState=running
FragmentPath=/usr/lib/systemd/user/demo.service
UnitFileState=enabled
DropInPaths=
Transient=no
NeedDaemonReload=no
CanStart=yes
CanStop=yes
RefuseManualStart=no
RefuseManualStop=no
Job=
TriggeredBy=demo.socket
Type=simple
RemainAfterExit=no
Result=success
ConditionResult=yes
SuccessAction=none
FailureAction=none
Conflicts=shutdown.target
StateChangeTimestampMonotonic=567
InvocationID=004455
";

#[test]
fn canonical_id_and_package_must_match_exactly() {
    let parsed = parse_show(&target(), UNIT).unwrap();
    assert!(parsed.triggered && parsed.can_start && parsed.can_stop);
    assert!(!parsed.unsafe_start && !parsed.unsafe_stop && !parsed.pending);
    assert_eq!(parsed.status.active, "active");
    assert!(
        matches!(parse_show(&target(),&UNIT.replace("Id=demo","Id=real")),Err(ServiceError::Alias(id)) if id=="real.service")
    );
    for bad in [
        UNIT.replace("Names=demo.service", "Names=wrong.service"),
        UNIT.replace("user/demo", "user/other"),
        UNIT.replace("user/demo", "system/demo"),
        UNIT.replace("DropInPaths=", "DropInPaths=/etc/override.conf"),
        UNIT.replace("/usr/lib/systemd", "/home/example/.config/systemd"),
        UNIT.replace("Transient=no", "Transient=yes"),
        UNIT.replace("Job=\n", ""),
        UNIT.replace("NeedDaemonReload=no", "NeedDaemonReload=yes"),
        format!("{UNIT}Id=other.service"),
    ] {
        assert!(parse_show(&target(), &bad).is_err(), "{bad}");
    }
    assert!(owner_matches("demo-bin", "demo-bin\n"));
    for owner in [
        "demo-bin-extra\n",
        "demo-bin \n",
        "demo-bin\nother\n",
        "demo\u{202e}-bin\n",
        "",
    ] {
        assert!(!owner_matches("demo-bin", owner));
    }
}

#[test]
fn template_is_only_authority_for_its_concrete_instance_and_not_its_boot_state() {
    let mut instance = target();
    instance.unit = "demo@one.service".into();
    let text = UNIT
        .replace("demo.service", "demo@one.service")
        .replace("user/demo@one.service", "user/demo@.service");
    let state = parse_show(&instance, &text).unwrap();
    assert_eq!(state.status.enablement, "");
    assert!(parse_show(&instance, &text.replace("demo@.service", "other@.service")).is_err());
    assert!(
        parse_show(
            &instance,
            &text.replace("demo@.service", "demo@two.service")
        )
        .is_err()
    );
}

#[test]
fn manually_installed_user_units_still_work_outside_the_package_panel() {
    let ws = SocketWorkspace::new().unwrap();
    let fragment = ws.path().join("demo.service");
    std::fs::write(&fragment, b"[Service]\nExecStart=/usr/bin/true\n").unwrap();
    let text = UNIT.replace(
        "/usr/lib/systemd/user/demo.service",
        fragment.to_str().unwrap(),
    );
    let mut local = target();
    local.package = None;
    let view = parse_show(&local, &text).unwrap();
    verify_source(
        &local,
        &view.fragment,
        &format!("# {}\n[Service]", fragment.display()),
    )
    .unwrap();
    assert!(verify_source(&local, &fragment, "# /wrong/demo.service").is_err());

    let identity = source_identity(&local, &view).unwrap();
    let mut observation = view.clone();
    let merged = format!(
        "# {}\n[Service]\nExecStart=/usr/bin/true\n",
        fragment.display()
    );
    bind_definition(&local, &mut observation, &identity, &merged).unwrap();
    let replacement = ws.path().join("replacement");
    std::fs::copy(&fragment, &replacement).unwrap();
    std::fs::rename(&replacement, &fragment).unwrap();
    assert_eq!(
        bind_definition(&local, &mut observation, &identity, &merged),
        Err(ServiceError::Changed),
    );
    std::fs::remove_file(&fragment).unwrap();
    std::os::unix::fs::symlink("elsewhere", &fragment).unwrap();
    assert!(verify_source(&local, &fragment, &format!("# {}\n", fragment.display())).is_err());
}

#[test]
fn propagation_jobs_and_manual_refusals_are_retained() {
    let sample = format!(
        "{}RequiredBy=graphical-session.target\nRequires=reboot.target\n",
        UNIT.replace("Job=", "Job=42")
            .replace("RefuseManualStart=no", "RefuseManualStart=yes")
    );
    let view = parse_show(&target(), &sample).unwrap();
    assert!(view.unsafe_start && view.unsafe_stop && view.pending && !view.can_start);
    let oneshot = parse_show(&target(), &UNIT.replace("Type=simple", "Type=oneshot")).unwrap();
    assert!(oneshot.oneshot && oneshot.completed);
}

#[test]
fn timer_needs_matching_unit_and_triggers_from_the_manager() {
    let mut timer = target();
    timer.unit = "demo.timer".into();
    let sample = format!(
        "{}Unit=nightly.service\nTriggers=nightly.service\n",
        UNIT.replace("demo.service", "demo.timer")
            .replace("app.service", "app.timer")
    );
    assert_eq!(
        parse_show(&timer, &sample)
            .unwrap()
            .trigger_service
            .as_deref(),
        Some("nightly.service")
    );
    for name in [
        "",
        "other.service",
        "nightly.service other.service",
        "poweroff.target",
    ] {
        let changed = sample.replace("Triggers=nightly.service", &format!("Triggers={name}"));
        assert_eq!(parse_show(&timer, &changed).unwrap().trigger_service, None);
    }
    let power = sample.replace("nightly.service", "systemd-poweroff.service");
    assert!(parse_show(&timer, &power).unwrap().unsafe_start);
}
