//! Mock service manager. Only the recorded call log can be changed. No actual
//! authentication, command execution, system files or state directory are involved.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;

use super::super::journal::Journal;
use super::super::oneshot::Completion;
use super::super::snapshot::{Snapshot, Target};
use super::super::transaction::{Control, execute, execute_guarded, prepare};
use super::super::{ServiceError, ServicePlan, ServiceStatus};
use crate::fs_safe::sockets::SocketWorkspace;
use crate::system_ops::SystemdUnitAction::{self, *};
use niridesk_config::services::InstallProof;

pub(in crate::systemd_ctrl) fn target() -> Target {
    Target {
        unit: "demo.service".into(),
        user: true,
        package: None,
    }
}

fn state(active: bool) -> Snapshot {
    Snapshot {
        status: ServiceStatus {
            active: if active { "active" } else { "inactive" }.into(),
            sub_state: if active { "running" } else { "dead" }.into(),
            enablement: "disabled".to_owned(),
        },
        fragment: PathBuf::from("/usr/lib/systemd/user/demo.service"),
        digest: "digest".into(),
        properties: "test".into(),
        additions: Vec::new(),
        names: ["demo.service".into()].into(),
        can_start: true,
        can_stop: true,
        unsafe_start: false,
        unsafe_stop: false,
        triggered: false,
        trigger_service: None,
        pending: false,
        oneshot: false,
        completed: true,
        changed_at: 1,
        invocation: "first".into(),
        install: None,
    }
}

pub(in crate::systemd_ctrl) fn installed(enabled: bool) -> Snapshot {
    let mut view = state(true);
    view.status.enablement = if enabled { "enabled" } else { "disabled" }.into();
    view.install = Some(InstallProof {
        identity: "links".into(),
        enabled,
        links: [PathBuf::from("default.target.wants/demo.service")].into(),
    });
    view
}

struct Mock {
    replies: RefCell<VecDeque<Snapshot>>,
    result: Result<(), ServiceError>,
    writes: RefCell<Vec<SystemdUnitAction>>,
}

impl Mock {
    fn new(replies: impl IntoIterator<Item = Snapshot>) -> Self {
        Self {
            replies: RefCell::new(replies.into_iter().collect()),
            result: Ok(()),
            writes: RefCell::default(),
        }
    }
}

impl Control for Mock {
    async fn observe(&self, current: &Target, permanent: bool) -> Result<Snapshot, ServiceError> {
        assert_eq!(current, &target());
        let reply = self
            .replies
            .borrow_mut()
            .pop_front()
            .ok_or(ServiceError::Unavailable)?;
        assert_eq!(reply.install.is_some(), permanent);
        Ok(reply)
    }

    async fn mutate(
        &self,
        plan: &ServicePlan,
        gate: impl Future<Output = Result<(), ServiceError>> + Send,
    ) -> Result<Completion, ServiceError> {
        assert_eq!(plan.unit(), target().unit);
        gate.await?;
        self.writes.borrow_mut().push(plan.action());
        self.result.clone().map(|()| Completion::Readback)
    }
}

#[tokio::test]
async fn rejects_critical_aliases_manual_refusal_and_pending_jobs_before_any_write() {
    let mut alias = state(true);
    alias.names.insert("dbus.service".into());
    let mut manual = state(true);
    manual.can_stop = false;
    let mut pending = state(true);
    pending.pending = true;
    let mut linked = state(true);
    linked.unsafe_stop = true;
    for (before, error) in [
        (alias, ServiceError::Protected),
        (manual, ServiceError::Manual),
        (pending, ServiceError::Busy),
        (linked, ServiceError::Protected),
    ] {
        let manager = Mock::new([before]);
        assert_eq!(
            prepare(&manager, "demo.service", true, None, Some(Stop))
                .await
                .unwrap_err(),
            error
        );
        assert!(manager.writes.borrow().is_empty());
    }
}

#[tokio::test]
async fn confirmation_is_invalidated_by_a_different_process_or_definition() {
    let mut changed = state(true);
    changed.digest = "new drop-in".into();
    let mut restarted = state(true);
    restarted.invocation = "different process".into();
    for changed in [changed, restarted, state(false)] {
        let manager = Mock::new([state(true), changed]);
        let plan = prepare(&manager, "demo.service", true, None, Some(Stop))
            .await
            .unwrap();
        let out = execute(&manager, plan, None).await;
        assert_eq!(out.result, Err(ServiceError::Changed));
        assert!(out.after.is_some());
        assert!(manager.writes.borrow().is_empty());
    }
}

#[tokio::test]
async fn successful_exit_needs_actual_readback_and_restart_evidence() {
    for action in [Stop, Restart] {
        let manager = Mock::new([state(true), state(true), state(true)]);
        let plan = prepare(&manager, "demo.service", true, None, Some(action))
            .await
            .unwrap();
        let out = execute(&manager, plan, None).await;
        assert_eq!(out.result, Err(ServiceError::Unverified));
        assert_eq!(out.after.unwrap().active, "active");
        assert!(out.undo.is_none());
        assert_eq!(*manager.writes.borrow(), vec![action]);
    }
    let mut same_process = state(true);
    same_process.changed_at = 3;
    let manager = Mock::new([state(true), state(true), same_process]);
    let plan = prepare(&manager, "demo.service", true, None, Some(Restart))
        .await
        .unwrap();
    assert_eq!(
        execute(&manager, plan, None).await.result,
        Err(ServiceError::Unverified)
    );

    let mut changed = state(true);
    changed.invocation = "second".into();
    let manager = Mock::new([state(true), state(true), changed]);
    let plan = prepare(&manager, "demo.service", true, None, Some(Restart))
        .await
        .unwrap();
    let out = execute(&manager, plan, None).await;
    assert!(out.result.is_ok() && out.undo.is_none());
}

#[tokio::test]
async fn timeout_and_dismissal_do_not_resend_or_hide_a_changed_state() {
    for failure in [
        ServiceError::Timeout,
        ServiceError::Cancelled,
        ServiceError::Denied,
    ] {
        let mut manager = Mock::new([state(false), state(false), state(true)]);
        manager.result = Err(failure.clone());
        let plan = prepare(&manager, "demo.service", true, None, Some(Start))
            .await
            .unwrap();
        let out = execute(&manager, plan, None).await;
        assert_eq!(out.result, Err(failure));
        assert_eq!(out.after.unwrap().active, "active");
        assert!(out.undo.is_none());
        assert_eq!(*manager.writes.borrow(), vec![Start]);
    }
}

#[tokio::test]
async fn guards_runtime_undo_and_oneshot_completion() {
    let manager = Mock::new([
        state(false),
        state(false),
        state(true),
        state(true),
        state(false),
    ]);
    let plan = prepare(&manager, "demo.service", true, None, Some(Start))
        .await
        .unwrap();
    let undo = execute(&manager, plan, None).await.undo.unwrap();
    assert_eq!(undo.action(), Stop);
    assert!(execute(&manager, undo, None).await.result.is_ok());
    assert_eq!(*manager.writes.borrow(), vec![Start, Stop]);

    let mut before = state(false);
    before.oneshot = true;
    let mut after = before.clone();
    after.changed_at = 2;
    for completed in [true, false] {
        after.completed = completed;
        let manager = Mock::new([before.clone(), before.clone(), after.clone()]);
        let plan = prepare(&manager, "demo.service", true, None, Some(Start))
            .await
            .unwrap();
        let out = execute(&manager, plan, None).await;
        assert_eq!(out.result.is_ok(), completed);
        assert!(out.undo.is_none());
    }
}

#[tokio::test]
async fn permanent_changes_must_have_a_snapshot_and_verify_the_round_trip() {
    let manager = Mock::new([
        installed(false),
        installed(false),
        installed(false),
        installed(true),
        installed(true),
        installed(false),
    ]);
    let plan = prepare(&manager, "demo.service", true, None, None)
        .await
        .unwrap();
    assert_eq!(plan.action(), Enable);
    assert_eq!(
        execute(&manager, plan.clone(), None).await.result,
        Err(ServiceError::Snapshot)
    );
    assert!(manager.writes.borrow().is_empty());

    let dir = SocketWorkspace::new().unwrap();
    let journal = || Some(Journal::open(dir.path(), true).unwrap());
    let out = execute(&manager, plan, journal()).await;
    assert_eq!(out.after.unwrap().enablement, "enabled");
    let undo = out.undo.unwrap();
    assert_eq!(undo.action(), Disable);
    let reverted = execute(&manager, undo, journal()).await;
    assert!(reverted.result.is_ok());
    assert_eq!(reverted.after.unwrap().enablement, "disabled");
    assert_eq!(*manager.writes.borrow(), vec![Enable, Disable]);
}

#[tokio::test]
async fn timer_review_is_bound_to_the_real_service_and_rejects_changed_triggers() {
    use super::super::transaction::prepare_trigger;
    struct Scheduled {
        timer: RefCell<VecDeque<Snapshot>>,
        service: Mock,
    }
    impl Control for Scheduled {
        async fn observe(
            &self,
            current: &Target,
            permanent: bool,
        ) -> Result<Snapshot, ServiceError> {
            if current.unit == "nightly.timer" {
                return self
                    .timer
                    .borrow_mut()
                    .pop_front()
                    .ok_or(ServiceError::Unavailable);
            }
            self.service.observe(current, permanent).await
        }
        async fn mutate(
            &self,
            plan: &ServicePlan,
            gate: impl Future<Output = Result<(), ServiceError>> + Send,
        ) -> Result<Completion, ServiceError> {
            self.service.mutate(plan, gate).await
        }
    }
    for changed in [false, true] {
        let mut timer = state(true);
        timer.trigger_service = Some("demo.service".into());
        let mut compare = timer.clone();
        if changed {
            compare.trigger_service = Some("different.service".into());
        }
        let manager = Scheduled {
            timer: RefCell::new([timer, compare].into()),
            service: Mock::new([state(false), state(false), state(true)]),
        };
        let plan = prepare_trigger(&manager, "nightly.timer", true)
            .await
            .unwrap();
        assert_eq!(plan.trigger_timer(), Some("nightly.timer"));
        assert_eq!(plan.unit(), "demo.service");
        let out = execute(&manager, plan, None).await;
        if changed {
            assert_eq!(out.result, Err(ServiceError::Changed));
            assert!(manager.service.writes.borrow().is_empty());
        } else {
            assert!(out.result.is_ok());
            assert_eq!(*manager.service.writes.borrow(), vec![Start]);
            assert!(out.undo.is_none());
        }
    }
}

#[tokio::test]
async fn undo_in_a_stale_dialog_cannot_consume_the_next_units_receipt() {
    let manager = Mock::new([
        installed(false),
        installed(false),
        installed(true),
        installed(true),
    ]);
    let plan = prepare(&manager, "demo.service", true, None, None)
        .await
        .unwrap();
    let dir = SocketWorkspace::new().unwrap();
    let journal = || Journal::open(dir.path(), true).unwrap();
    let undo = execute(&manager, plan, Some(journal())).await.undo.unwrap();
    let other = Target {
        unit: "other.service".into(),
        ..target()
    };
    let mut replacement = journal();
    replacement.save(&other, &installed(false), false).unwrap();
    replacement.complete(&installed(true)).unwrap();
    drop(replacement);
    let outcome = execute(&manager, undo, Some(journal())).await;
    assert_eq!(outcome.result, Err(ServiceError::Changed));
    assert_eq!(*manager.writes.borrow(), vec![Enable]);
    journal()
        .check_undo(&other, Disable, &installed(true), false)
        .unwrap();
}

#[tokio::test]
async fn guarded_undo_requires_the_same_scope_and_rechecks_the_domain_after_ready() {
    let dir = SocketWorkspace::new().unwrap();
    let journal = || Some(Journal::open(dir.path(), true).unwrap());
    let manager = Mock::new([
        installed(false),
        installed(false),
        installed(true),
        installed(true),
        installed(true),
        installed(true),
        installed(false),
    ]);
    let plan = prepare(&manager, "demo.service", true, None, None)
        .await
        .unwrap();
    let out = execute_guarded(&manager, plan, journal(), true, async { Ok(()) }).await;
    let inverse = out.undo.unwrap();
    let refused = execute(&manager, inverse.clone(), journal()).await;
    assert_eq!(refused.result, Err(ServiceError::Changed));

    let stale = execute_guarded(&manager, inverse.clone(), journal(), true, async {
        Err(ServiceError::Changed)
    })
    .await;
    assert_eq!(stale.result, Err(ServiceError::Changed));
    assert_eq!(stale.after.unwrap().enablement, "enabled");
    assert_eq!(*manager.writes.borrow(), [Enable]);

    // Rejecting a stale domain guard must retain the previous receipt.
    let undone = execute_guarded(&manager, inverse, journal(), true, async { Ok(()) }).await;
    assert!(undone.result.is_ok());
    assert_eq!(undone.after.unwrap().enablement, "disabled");
    assert_eq!(*manager.writes.borrow(), [Enable, Disable]);
}

#[tokio::test]
async fn startup_and_runtime_actions_cannot_silently_change_each_other() {
    for case in 0..6 {
        let permanent = case < 4;
        let before = if permanent {
            installed(false)
        } else {
            state(false)
        };
        let mut after = if permanent {
            installed(true)
        } else {
            state(true)
        };
        match case {
            0 => after.status.active = "inactive".into(),
            1 => after.status.sub_state = "dead".into(),
            2 => after.invocation = "other".into(),
            4 => after.status.enablement = "enabled".into(),
            _ => {
                after.names.insert("new-alias.service".into());
            }
        }
        let manager = Mock::new([before.clone(), before, after.clone()]);
        let action = if permanent { Enable } else { Start };
        let plan = prepare(&manager, "demo.service", true, None, Some(action))
            .await
            .unwrap();
        let dir = SocketWorkspace::new().unwrap();
        let log = permanent.then(|| Journal::open(dir.path(), true).unwrap());
        let outcome = execute(&manager, plan, log).await;
        assert_eq!(outcome.result, Err(ServiceError::Unverified));
        assert_eq!(outcome.after, Some(after.status));
        assert!(outcome.undo.is_none());
        assert_eq!(*manager.writes.borrow(), [action]);
    }
}
