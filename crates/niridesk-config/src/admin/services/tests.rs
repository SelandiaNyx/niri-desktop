//! Exercise authorization delay, stale observations, concurrent claims and
//! lost acknowledgements against fake records in private directories. The
//! real system manager and the installed commands are never invoked.

use super::*;
use niridesk_config::services::{InstallProof, SystemdUnitAction as Action, parse_show};
use niridesk_fs::sockets::SocketWorkspace;
use std::collections::VecDeque;

const ACTOR: u32 = 1001;

fn record(unit: &str) -> (Target, Snapshot) {
    let target = Target {
        unit: unit.into(),
        user: false,
        package: None,
    };
    let mut view = parse_show(&target, &format!(
        "Id={unit}\nNames={unit}\nLoadState=loaded\nActiveState=inactive\nSubState=dead\n\
        UnitFileState=disabled\nFragmentPath=/usr/lib/systemd/system/{unit}\nDropInPaths=\nTransient=no\n\
        NeedDaemonReload=no\nJob=\nCanStart=yes\nCanStop=yes\nRefuseManualStart=no\nRefuseManualStop=no\n\
        StateChangeTimestampMonotonic=4123\nInvocationID=\nType=simple\nRemainAfterExit=no\nResult=success\n\
        ConditionResult=yes\nTriggeredBy=\nConflicts=shutdown.target\nRequires=basic.target\n"
    )).unwrap();
    view.digest = proof::content("test", Some(unit));
    (target, view)
}

fn workspace() -> (SocketWorkspace, Directory) {
    let ws = SocketWorkspace::new().unwrap();
    let state = Directory::open(ws.path(), niridesk_fs::effective_uid()).unwrap();
    (ws, state)
}

#[derive(Default)]
struct Fake {
    observations: VecDeque<(Target, Snapshot)>,
    sent: Vec<Request>,
    fail: Option<ErrorKind>,
    blocked: bool,
}
impl Fake {
    fn push(&mut self, target: &Target, view: &Snapshot) {
        self.observations.push_back((target.clone(), view.clone()));
    }
}

impl Control for Fake {
    fn inspect(&mut self, target: &Target, install: bool) -> io::Result<Snapshot> {
        let (expected, view) = self.observations.pop_front().unwrap();
        assert_eq!(target, &expected);
        assert_eq!(install, view.install.is_some());
        Ok(view)
    }
    fn guard(&mut self, _: &Request) -> io::Result<()> {
        if self.blocked {
            return Err(ErrorKind::Unsupported.into());
        }
        Ok(())
    }
    fn dispatch(&mut self, request: &Request) -> io::Result<()> {
        self.sent.push(request.clone());
        self.fail.map_or(Ok(()), |kind| Err(kind.into()))
    }
}

#[test]
fn rejected_actor_future_and_busy_claim_never_even_read_the_manager() {
    let (_ws, state) = workspace();
    let (target, view) = record("demo.service");
    let request = Request::new(ACTOR, &target, Action::Start, &view, None).unwrap();
    let mut args = request.arguments();
    assert_eq!(parse(&args, ACTOR).unwrap(), request);
    assert_eq!(
        parse(&args, ACTOR + 1).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let (issued, rest) = args[5].split_once('.').unwrap();
    args[5] = format!("{}.{}", issued.parse::<i64>().unwrap() + 99, rest);
    assert_eq!(
        parse(&args, ACTOR).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    let surface = state.reopen().unwrap();
    let _lock = surface.lock().unwrap();
    assert_eq!(
        commit(&state, &request, &mut Fake::default())
            .unwrap_err()
            .kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn changed_alias_install_or_package_input_at_either_check_stops_before_dispatch() {
    for first in [true, false] {
        for change in 0..4 {
            let (_ws, state) = workspace();
            let (mut target, mut view) = record("demo.service");
            target.package = Some("demo-tools".into());
            view.install = Some(InstallProof {
                enabled: false,
                identity: "original".into(),
                links: ["default.target.wants/demo.service".into()].into(),
            });
            let request = Request::new(ACTOR, &target, Action::Enable, &view, None).unwrap();
            let mut manager = Fake::default();
            if !first {
                manager.push(&target, &view)
            }
            match change {
                0 => view.install.as_mut().unwrap().identity = "replacement".into(),
                1 => {
                    view.names.insert("same-name.service".into());
                }
                2 => view.digest = proof::content("test", Some("new package revision")),
                _ => view.pending = true,
            }
            manager.push(&target, &view);
            assert_eq!(
                commit(&state, &request, &mut manager).unwrap_err().kind(),
                ErrorKind::AlreadyExists
            );
            assert!(manager.sent.is_empty() && manager.observations.is_empty());
        }
    }
}

#[test]
fn a_timer_retargeted_after_staging_must_not_start_the_reviewed_service() {
    let (_ws, state) = workspace();
    let (target, view) = record("demo.service");
    let (timer, mut schedule) = record("nightly.timer");
    schedule.trigger_service = Some(target.unit.clone());
    let request = Request::new(
        ACTOR,
        &target,
        Action::Start,
        &view,
        Some((&timer, &schedule)),
    )
    .unwrap();
    let mut manager = Fake::default();
    for fresh in [true, false] {
        if !fresh {
            schedule.trigger_service = Some("elsewhere.service".into());
        }
        manager.push(&timer, &schedule);
        manager.push(&target, &view);
    }
    assert_eq!(
        commit(&state, &request, &mut manager).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(manager.sent.is_empty() && manager.observations.is_empty());
}

#[test]
fn a_success_timeout_or_error_must_never_replay_a_transient_job() {
    for fail in [
        None,
        Some(ErrorKind::TimedOut),
        Some(ErrorKind::Unsupported),
        Some(ErrorKind::PermissionDenied),
    ] {
        let (ws, state) = workspace();
        let (target, view) = record("demo.service");
        let request = Request::new(ACTOR, &target, Action::Start, &view, None).unwrap();
        let mut manager = Fake {
            fail,
            ..Fake::default()
        };
        for _ in 0..3 {
            manager.push(&target, &view)
        }
        let result = commit(&state, &request, &mut manager);
        match fail {
            None => assert_eq!(result.unwrap(), request.receipt()),
            Some(ErrorKind::TimedOut) => {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut)
            }
            _ => assert_eq!(result.unwrap_err().kind(), ErrorKind::Other),
        }
        let again = commit(&state.reopen().unwrap(), &request, &mut manager).unwrap_err();
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
        assert_eq!(manager.sent, [request]);
        let recent = std::fs::read_to_string(ws.path().join("recent")).unwrap();
        assert!(!recent.contains("demo"));
        assert_eq!(recent.lines().count(), 1);
    }
}

#[test]
fn a_domain_guard_veto_is_distinct_from_a_failed_job() {
    let (_ws, state) = workspace();
    let (target, view) = record("demo.service");
    let request = Request::new(ACTOR, &target, Action::Start, &view, None).unwrap();
    let mut manager = Fake {
        blocked: true,
        ..Fake::default()
    };
    manager.push(&target, &view);
    assert_eq!(
        commit(&state, &request, &mut manager).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert!(manager.sent.is_empty());
}
