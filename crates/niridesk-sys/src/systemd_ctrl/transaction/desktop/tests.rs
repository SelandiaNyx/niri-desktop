//! In-memory service manager and synthetic launcher+package relationships only.
//! No systemctl, pacman, session bus, host launcher roots or authorization.

use super::super::{Completion, execute, execute_guarded, final_guard};
use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use crate::systemd_ctrl::tests::transactions::installed;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const SOURCE: &str = "daily.timer";
const JOB: &str = "demo.service";

fn scope(launcher: &str, package: &str, files: &[(&str, bool)]) -> DesktopServiceScope {
    let app = crate::apps_and_store::parse_desktop_entry_str(
        "app.desktop",
        Path::new("synthetic/app.desktop"),
        "[Desktop Entry]\nType=Application\nName=Test\nExec=demo\n",
    )
    .unwrap();
    DesktopServiceScope::bind(
        &app,
        launcher,
        package,
        files
            .iter()
            .map(|(unit, user)| (unit.to_string(), *user))
            .collect(),
    )
    .unwrap()
}

fn app_scope(launcher: &str) -> DesktopServiceScope {
    scope(launcher, "demo", &[(JOB, true), (SOURCE, true)])
}

fn job() -> Snapshot {
    let mut snapshot = installed(false);
    snapshot.status.active = "inactive".into();
    snapshot.status.sub_state = "dead".into();
    snapshot.install = None;
    snapshot
}

struct Fake {
    job: Snapshot,
    trigger: Option<String>,
    active: AtomicBool,
    enabled: AtomicBool,
    writes: AtomicUsize,
}

impl Fake {
    fn new() -> Self {
        Self {
            job: job(),
            trigger: Some(JOB.into()),
            active: false.into(),
            enabled: false.into(),
            writes: 0.into(),
        }
    }

    async fn ticket(
        &self,
        scope: &DesktopServiceScope,
        action: Action,
    ) -> Result<ServicePlan, Error> {
        let plan = prepare(self, SOURCE, true, Some("demo"), Some(action)).await?;
        scope.attach(self, plan).await
    }
}

impl Control for Fake {
    async fn observe(&self, target: &Target, permanent: bool) -> Result<Snapshot, Error> {
        assert_eq!(target.package.as_deref(), Some("demo"));
        assert!(target.user);
        match target.unit.as_str() {
            JOB => {
                assert!(!permanent);
                Ok(self.job.clone())
            }
            SOURCE => {
                let mut view = installed(self.enabled.load(Ordering::SeqCst));
                let active = self.active.load(Ordering::SeqCst);
                view.names = [SOURCE.into()].into();
                view.status.active = if active { "active" } else { "inactive" }.into();
                view.status.sub_state = if active { "waiting" } else { "dead" }.into();
                view.fragment = Path::new("/usr/lib/systemd/user").join(SOURCE);
                view.trigger_service = self.trigger.clone();
                if !permanent {
                    view.install = None;
                }
                Ok(view)
            }
            _ => Err(Error::Identity),
        }
    }

    async fn mutate(
        &self,
        plan: &ServicePlan,
        gate: impl Future<Output = Result<(), Error>> + Send,
    ) -> Result<Completion, Error> {
        gate.await?;
        assert_eq!(plan.unit(), SOURCE);
        self.writes.fetch_add(1, Ordering::SeqCst);
        match plan.action {
            Action::Start => self.active.store(true, Ordering::SeqCst),
            Action::Stop => self.active.store(false, Ordering::SeqCst),
            Action::Enable => self.enabled.store(true, Ordering::SeqCst),
            Action::Disable => self.enabled.store(false, Ordering::SeqCst),
            Action::Restart => panic!("timer must not restart an unrelated service"),
        }
        Ok(Completion::Readback)
    }
}

#[test]
fn scope_retains_exact_bus_owner_and_approved_template() {
    let approved = scope("app", "suite", &[("helper@.service", true), (JOB, false)]);
    assert!(approved.includes("helper@instance.service", true));
    assert!(approved.includes(JOB, false));
    assert!(!approved.includes(JOB, true));
    assert!(!approved.includes("helper@instance.service", false));
    assert!(!approved.includes("helper@instance.timer", true));
    assert!(!approved.includes("helper@other@instance.service", true));
    assert!(approved.compare(Some(&approved.clone())).is_ok());
    for other in [
        scope("other", "suite", &[("helper@.service", true), (JOB, false)]),
        scope("app", "changed", &[("helper@.service", true), (JOB, false)]),
        scope("app", "suite", &[("helper@.service", false), (JOB, false)]),
    ] {
        assert_eq!(approved.compare(Some(&other)), Err(Error::Package));
    }
    assert_eq!(approved.compare(None), Err(Error::Package));
}

#[tokio::test]
async fn arming_or_installing_a_timer_requires_one_verified_service_in_the_same_package() {
    let owner = app_scope("owner");
    for target in [
        None,
        Some("unknown.service"),
        Some("daily.service"),
        Some("other.target"),
    ] {
        let fake = Fake {
            trigger: target.map(str::to_owned),
            ..Fake::new()
        };
        for action in [Action::Start, Action::Enable] {
            assert_eq!(
                fake.ticket(&owner, action).await.unwrap_err(),
                Error::TimerTarget
            );
        }
        // Disarming a running timer is permitted but cannot offer to start an unknown target.
        fake.active.store(true, Ordering::SeqCst);
        let stop = fake.ticket(&owner, Action::Stop).await.unwrap();
        let result = execute_guarded(&fake, stop, None, true, async { Ok(()) }).await;
        assert!(result.result.is_ok());
        assert!(result.undo.is_none());
    }
    let manager = Fake::new();
    let other_bus = scope("owner", "demo", &[(SOURCE, true), (JOB, false)]);
    assert_eq!(
        manager.ticket(&other_bus, Action::Start).await.unwrap_err(),
        Error::TimerTarget
    );
    let checked = manager.ticket(&owner, Action::Start).await.unwrap();
    assert_eq!(checked.timer_target(), Some(JOB));
    assert!(checked.trigger_timer().is_none());
}

#[tokio::test]
async fn protected_alias_busy_job_and_shutdown_side_effects_are_not_candidates() {
    let scope = app_scope("launcher");
    let mut alias = Fake::new();
    alias.job.names.insert("dbus.service".into());
    let mut busy = Fake::new();
    busy.job.pending = true;
    let mut shutdown = Fake::new();
    shutdown.job.unsafe_start = true;
    for (manager, error) in [
        (alias, Error::Protected),
        (busy, Error::Busy),
        (shutdown, Error::Protected),
    ] {
        assert_eq!(
            manager.ticket(&scope, Action::Enable).await.unwrap_err(),
            error
        );
        assert_eq!(manager.writes.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn every_action_and_its_inverse_keep_the_application_and_trigger_evidence() {
    let first = app_scope("before");
    let second = app_scope("replaced");
    let mut manager = Fake::new();
    let plan = manager.ticket(&first, Action::Start).await.unwrap();
    let generic = execute(&manager, plan.clone(), None).await;
    assert_eq!(generic.result, Err(Error::Changed));
    let changed = execute_guarded(&manager, plan.clone(), None, true, async {
        first.compare(Some(&second))
    })
    .await;
    assert_eq!(changed.result, Err(Error::Package));
    manager.job.digest = "new drop-in".into();
    let gate = first.verify_activation(&manager, &plan);
    let refused = execute_guarded(&manager, plan.clone(), None, true, gate).await;
    assert_eq!(refused.result, Err(Error::Changed));
    assert_eq!(manager.writes.load(Ordering::SeqCst), 0);
    manager.job = job();
    let result = execute_guarded(
        &manager,
        plan.clone(),
        None,
        true,
        first.verify_activation(&manager, &plan),
    )
    .await;
    let undo = result.undo.unwrap();
    assert_eq!(undo.action(), Action::Stop);
    assert_eq!(
        second.verify_activation(&manager, &undo).await,
        Err(Error::Changed)
    );
    assert_eq!(
        execute(&manager, undo.clone(), None).await.result,
        Err(Error::Changed)
    );
    manager.job.invocation = "fresh".into();
    let restored = execute_guarded(
        &manager,
        undo.clone(),
        None,
        true,
        first.verify_activation(&manager, &undo),
    )
    .await;
    assert!(restored.result.is_ok());
    assert_eq!(manager.writes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn final_session_guard_rechecks_the_reviewed_unit_after_domain_work() {
    let dir = SocketWorkspace::new().unwrap();
    let manager = Fake::new();
    let owner = app_scope("example");
    let plan = manager.ticket(&owner, Action::Enable).await.unwrap();
    let journal = Some(journal::Journal::open(dir.path(), true).unwrap());
    let gate = final_guard(&manager, Some(&plan), async {
        owner.verify_activation(&manager, &plan).await?;
        // A separate writer changed the startup link while we read the job.
        manager.enabled.store(true, Ordering::SeqCst);
        Ok(())
    });
    let outcome = execute_guarded(&manager, plan.clone(), journal, true, gate).await;
    assert_eq!(outcome.result, Err(Error::Changed));
    assert_eq!(outcome.after.unwrap().enablement, "enabled");
    assert!(!dir.path().join("user.json").exists());
    assert_eq!(manager.writes.load(Ordering::SeqCst), 0);
    // A cancellation takes precedence over a stale observation.
    let cancelled = final_guard(&manager, Some(&plan), async { Err(Error::Cancelled) }).await;
    assert_eq!(cancelled, Err(Error::Cancelled));
    manager.enabled.store(false, Ordering::SeqCst);
    assert!(
        final_guard(&manager, Some(&plan), async { Ok(()) })
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn permanent_receipts_survive_reopening_but_cannot_cross_domains_or_launchers() {
    let dir = SocketWorkspace::new().unwrap();
    let journal = || Some(journal::Journal::open(dir.path(), true).unwrap());
    let owner = app_scope("first");
    let other = app_scope("second");
    let manager = Fake::new();
    let plan = manager.ticket(&owner, Action::Enable).await.unwrap();
    let rejected = execute_guarded(&manager, plan.clone(), journal(), true, async {
        Err(Error::Cancelled)
    })
    .await;
    assert_eq!(rejected.result, Err(Error::Cancelled));
    assert!(!dir.path().join("user.json").exists());
    let outcome = execute_guarded(
        &manager,
        plan.clone(),
        journal(),
        true,
        owner.verify_activation(&manager, &plan),
    )
    .await;
    let undo = outcome.undo.unwrap();
    let record: journal::Record =
        serde_json::from_slice(&std::fs::read(dir.path().join("user.json")).unwrap()).unwrap();
    assert_eq!(owner.receipt_unit(&record).as_deref(), Some(SOURCE));
    assert!(other.receipt_unit(&record).is_none());
    let mut changed = undo.clone();
    changed.application = None;
    let wrong_domain = execute_guarded(&manager, changed, journal(), true, async { Ok(()) }).await;
    assert_eq!(wrong_domain.result, Err(Error::Changed));
    assert_eq!(manager.writes.load(Ordering::SeqCst), 1);
    let mut stale = undo.before.clone();
    stale.trigger_service = Some("new.service".into());
    stale.install.as_mut().unwrap().enabled = false;
    assert!(!undo.confirms(&stale, Completion::Readback));
    let result = execute_guarded(
        &manager,
        undo.clone(),
        journal(),
        true,
        owner.verify_activation(&manager, &undo),
    )
    .await;
    assert!(result.result.is_ok());
    assert!(!manager.enabled.load(Ordering::SeqCst));
    assert_eq!(manager.writes.load(Ordering::SeqCst), 2);
}
