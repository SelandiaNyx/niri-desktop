//! Synthetic manager, logind and authorization results only. No test here
//! may inspect the machine, initiate a connection or launch a helper.

use super::probe::Preview;
use super::safety::{alone, assess, listener, session_ids};
use super::*;
use crate::systemd_ctrl::{ServiceOutcome, ServiceStatus};
use RemoteField::*;
use RemoteIssue::*;
use RemoteServiceKind::*;
use RemoteValue::{Off, On};
use niridesk_config::services::{InstallProof, Snapshot, Target, parse_show};

const INFO: &str = "Id=sshd.service\nLoadState=loaded\nActiveState=active\nSubState=running\nUnitFileState=disabled\nDropInPaths=\nTriggeredBy=\nNeedDaemonReload=no\nJob=\n";
const LOCAL: &str = "Id=3\nUser=1400\nRemote=no\nActive=yes\nType=wayland\nClass=user\nSeat=seat0\nService=greetd\n";
const OTHER: &str =
    "Id=c2\nUser=1200\nRemote=no\nActive=no\nType=tty\nClass=user\nSeat=seat0\nService=login\n";
const LIST: &str = "3 1400\nc2 1200\n";
const LISTENER: &str =
    r#"[{"unit":"sshd.service","load":"loaded","active":"active","sub":"running"}]"#;
const TASKS: &str = "Id=sshd.service\nActiveState=active\nSubState=running\nJob=\nMainPID=3\nControlPID=0\nTasksCurrent=1\n";

fn preview(raw: &str) -> Preview {
    Preview::parse("sshd.service", raw).unwrap()
}

fn view() -> Snapshot {
    let target = Target {
        unit: Sshd.unit_name().into(),
        user: false,
        package: Some(Sshd.package().into()),
    };
    let show = format!(
        "{INFO}Names=sshd.service\nFragmentPath=/usr/lib/systemd/system/sshd.service\nTransient=no\n\
        CanStart=yes\nCanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\nStateChangeTimestampMonotonic=13\n\
        InvocationID=epoch\nType=simple\nResult=success\nConditionResult=yes\n"
    );
    let mut snapshot = parse_show(&target, &show).unwrap();
    snapshot.digest = "stable".into();
    snapshot.install = Some(InstallProof {
        enabled: false,
        identity: "proof".into(),
        links: ["multi-user.target.wants/sshd.service".into()].into(),
    });
    snapshot
}

fn status() -> RemoteStatus {
    RemoteStatus::assessed(Sshd, preview(INFO), view(), None)
}

#[test]
fn authorization_cannot_outlive_the_seat_session_or_unit_identity() {
    let seat = || assess(LOCAL, session_ids("3 1400").unwrap(), 1400, None);
    let extra = assess(
        &format!("{LOCAL}\n{OTHER}"),
        session_ids(LIST).unwrap(),
        1400,
        None,
    );
    let expected = seat().unwrap();
    let plan = status().change(Startup).unwrap().plan.clone();
    let check = |view: &Snapshot, data| transaction::verify_state(&plan, &expected, view, data);
    assert_eq!(check(&view(), seat()), Ok(()));
    assert_eq!(check(&view(), extra), Err(Service(ServiceError::Changed)));
    assert_eq!(check(&view(), Err(RemoteSession)), Err(RemoteSession));
    let mut changed = view();
    changed.digest = "external-change".into();
    assert_eq!(check(&changed, seat()), Err(Service(ServiceError::Changed)));
}

#[test]
fn all_sessions_must_be_local_and_only_volatile_ids_survive() {
    let ids = session_ids(LIST).unwrap();
    let ok = format!("{LOCAL}\n{OTHER}");
    let inspect = |text: &str| assess(text, ids.clone(), 1400, None);
    assert!(inspect(&ok).is_ok());
    assert!(assess(&ok, ids.clone(), 1400, Some("3")).is_ok());
    assert!(assess(&ok, ids.clone(), 1400, Some("c2")).is_err());
    for invalid in [
        "",
        "--help 0\n",
        "3 ?\n",
        "1 2\n1 3\n",
        &"x 1\n".repeat(200),
    ] {
        assert!(session_ids(invalid).is_err());
    }
    for changed in [
        LOCAL.into(),
        ok.replace("Class=user", "Class=manager"),
        ok.replace("User=1400", "User=1300"),
        ok.replace("Seat=seat0", "Seat="),
        ok.replace("Remote=no", "Remote="),
        ok.replace("Id=c2", "Id=3"),
        ok.replace("Active=yes", "Active=no"),
        ok.replace("Remote=no", "Remote=no\nRemote=no"),
        ok.replace("Service=login", "Service=login\nInvalid"),
    ] {
        assert!(matches!(inspect(&changed), Err(SessionsUnknown)));
    }
    for other in [
        OTHER.replace("Remote=no", "Remote=yes"),
        OTHER.replace("login", "sshd"),
        OTHER.replace("login", "xrdp-sesman"),
        OTHER.replace("login", "tailscale-ssh"),
    ] {
        assert!(matches!(
            inspect(&format!("{LOCAL}\n{other}")),
            Err(RemoteSession)
        ));
    }
}

#[test]
fn unknown_or_ambiguous_passive_listener_evidence_is_never_idle() {
    assert_eq!(listener(LISTENER, true), Ok(Some("sshd.service")));
    assert_eq!(listener("[]", false), Ok(None));
    for invalid in [
        "[]".into(),
        "{}".into(),
        "[{}]".into(),
        LISTENER.replace("sshd.service", "sshd.socket"),
        LISTENER.replace("sshd.service", "sshd@4.service"),
        LISTENER.replace("running", "exited"),
        LISTENER.replace("loaded", "unknown"),
    ] {
        assert!(listener(&invalid, true).is_err());
    }
    assert_eq!(alone(TASKS, "sshd.service"), Ok(()));
    for value in ["", "0", "2", "[not set]", "18446744073709551616"] {
        assert!(
            alone(
                &TASKS.replace("Current=1", &format!("Current={value}")),
                "sshd.service"
            )
            .is_err()
        );
    }
    for field in ["ControlPID=1", "Job=1", "MainPID=0"] {
        assert!(alone(&format!("{TASKS}{field}"), "sshd.service").is_err());
    }
}

#[test]
fn masked_unknown_and_custom_units_never_look_like_disabled_services() {
    assert_eq!(preview(INFO).running, On);
    assert_eq!(preview(INFO).startup, Off);
    assert_eq!(
        preview(&INFO.replace("disabled", "static")).startup,
        RemoteValue::Unknown
    );
    for (input, expected) in [
        (
            INFO.replace("DropInPaths=", "DropInPaths=/etc/example.conf"),
            Custom,
        ),
        (
            INFO.replace("TriggeredBy=", "TriggeredBy=sshd.socket"),
            Activation,
        ),
        (
            INFO.replace("loaded", "masked"),
            Service(ServiceError::Masked),
        ),
        (INFO.replace("Job=", "Job=1"), Service(ServiceError::Busy)),
        (INFO.replace("running", "exited"), Unknown),
        (
            INFO.replace("loaded", "not-found")
                .replace("=active", "=inactive")
                .replace("running", "dead"),
            Missing,
        ),
    ] {
        assert_eq!(preview(&input).issue, Some(expected));
    }
    assert!(Preview::parse("sshd.service", &format!("{INFO}Id=sshd.service")).is_none());
    assert!(Preview::parse("tailscaled.service", INFO).is_none());
}

#[test]
fn startup_and_runtime_have_separate_evidence_and_scope() {
    let status = status();
    let start = status.change(Startup).unwrap();
    let stop = status.change(Running).unwrap();
    assert_eq!(
        (start.enabled(), start.links(), stop.enabled(), stop.links()),
        (true, 1, false, 0)
    );
    assert!(status.accepts(start));
    assert!(!status.accepts(&RemoteChange {
        kind: Tailscaled,
        ..stop.clone()
    }));
    let mut changed = view();
    changed.invocation = "restarted".into();
    let fresh = RemoteStatus::assessed(Sshd, preview(INFO), changed, None);
    assert!(!fresh.accepts(stop));
    let conflict = RemoteStatus::assessed(
        Sshd,
        preview(&INFO.replace("disabled", "enabled")),
        view(),
        None,
    );
    assert!(conflict.change(Running).is_err());
    assert!(conflict.change(Startup).is_err());
    let fixed = RemoteStatus::assessed(Sshd, preview(INFO), view(), Some(ServiceError::Fixed));
    assert!(fixed.change(Running).is_ok());
    assert_eq!(
        fixed.change(Startup).unwrap_err(),
        &Service(ServiceError::Fixed)
    );
}

#[test]
fn connection_risk_blocks_stop_and_remote_session_blocks_both_directions() {
    let mut state = status();
    let local = assess(LOCAL, session_ids("3 1400").unwrap(), 1400, None);
    state.restrict(&local, &Err(Connections));
    assert_eq!(state.change(Running).unwrap_err(), &Connections);
    assert!(state.change(Startup).is_ok());
    state.restore = state.change(Startup).ok().cloned();
    state.restrict(&Err(RemoteSession), &Ok(()));
    assert_eq!(state.change(Startup).unwrap_err(), &RemoteSession);
    assert!(state.startup_undo().is_none());
}

fn finished(
    field: RemoteField,
    active: &str,
    sub: &str,
    policy: &str,
) -> Result<Option<RemoteChange>, RemoteIssue> {
    let after = ServiceStatus {
        active: active.into(),
        sub_state: sub.into(),
        enablement: policy.into(),
    };
    status()
        .change(field)
        .unwrap()
        .clone()
        .finish(ServiceOutcome {
            result: Ok(()),
            after: Some(after),
            undo: None,
        })
}

#[test]
fn an_exit_code_cannot_substitute_for_orthogonal_readback() {
    assert!(
        finished(Running, "inactive", "dead", "disabled")
            .unwrap()
            .is_none()
    );
    assert!(
        finished(Startup, "active", "running", "enabled")
            .unwrap()
            .is_none()
    );
    for result in [
        finished(Running, "active", "running", "disabled"),
        finished(Running, "inactive", "dead", "enabled"),
        finished(Startup, "inactive", "dead", "enabled"),
        finished(Startup, "active", "running", "disabled"),
    ] {
        assert_eq!(result.unwrap_err(), Service(ServiceError::Unverified));
    }
    for error in [
        ServiceError::Cancelled,
        ServiceError::Timeout,
        ServiceError::Denied,
        ServiceError::Changed,
    ] {
        let outcome = ServiceOutcome {
            result: Err(error.clone()),
            after: None,
            undo: None,
        };
        let change = status().change(Running).unwrap().clone();
        assert_eq!(change.finish(outcome).unwrap_err(), Service(error));
    }
}
