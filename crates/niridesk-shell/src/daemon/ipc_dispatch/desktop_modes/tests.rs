//! Pure ticket and UI scope tests. No GTK client, power service or socket
//! is needed. All persisted state is confined to a private synthetic root.

use super::*;
use niridesk_ipc::SceneProfile;
use niridesk_sys::fs_safe::sockets::SocketWorkspace;

#[test]
fn tickets_and_pending_links_are_session_scoped_one_shot_and_expiring() {
    let dir = SocketWorkspace::new().unwrap();
    let mut a = SceneHub::default();
    let mut b = SceneHub::default();
    let goal = SceneGoal::Apply(SceneProfile::Eco);
    a.link = Some((Instant::now(), goal));
    assert_eq!(b.resolve(None), None);
    assert_eq!(a.resolve(None), Some(goal));
    assert_eq!(a.resolve(None), None);
    a.link = Some((Instant::now() - LINK_TTL, goal));
    assert_eq!(a.resolve(None), None);
    let make = || ScenePlan::inspect_in(&dir, None, Some(goal)).unwrap();
    for expired in [true, false] {
        let plan = make();
        let revision = plan.review().revision;
        let issued = if expired {
            Instant::now() - PREVIEW_TTL
        } else {
            Instant::now()
        };
        a.review = Some((issued, plan));
        assert!(b.take(revision).is_none());
        assert!(a.take([0; 32]).is_none());
        assert_eq!(a.take(revision).is_some(), !expired);
        assert!(a.take(revision).is_none());
    }
}

#[test]
fn suppression_restores_the_exact_outer_scope() {
    assert!(!is_sub_osd_suppressed());
    {
        let _outer = SuppressSubOsdGuard::enter();
        {
            let _inner = SuppressSubOsdGuard::enter();
            assert!(is_sub_osd_suppressed());
        }
        assert!(is_sub_osd_suppressed());
    }
    assert!(!is_sub_osd_suppressed());
}

#[test]
fn live_scene_confirms_once_restores_verified_fields_and_respects_manual_idle() {
    use crate::{
        backend::BackendHandle,
        state::{BackendCommand, PerformanceOp, ShellModel},
    };
    use gio::prelude::*;
    use niridesk_ipc::{DaemonEvent, SceneAwake, ScenePart};
    use niridesk_sys::{BrightnessController, StateStore, UserDesktopState};
    use tokio::sync::{broadcast, mpsc};

    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.SceneReceipts")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_visible = false;
        model.snapshot.dnd_enabled = false;
        model.night_light_enabled = false;
        model.night_light_kelvin = 4200;
        let (cmd_tx, mut commands) = mpsc::unbounded_channel::<BackendCommand>();
        let (notif_sig_tx, _) = mpsc::unbounded_channel();
        let backend = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        let (ui_tx, _) = mpsc::unbounded_channel::<UiEvent>();
        let (events, _) = broadcast::channel::<DaemonEvent>(16);
        let rc = ShellCoordinator::build(&app, model, backend, ui_tx, events);
        let dir = SocketWorkspace::new().unwrap();
        let session = [12; 32];
        // The only "live" endpoint in this test is an in-memory command
        // queue. No system bus, filesystem default or compositor is opened.
        rc.borrow_mut().model.ephemeral = false;
        rc.borrow_mut().scenes.session = Some(session);
        let context = glib::MainContext::default();
        let owner = Rc::new(Cell::new(SceneAwake::Available));
        let observed = owner.clone();
        let worker = context.spawn_local(async move {
            while let Some(command) = commands.recv().await {
                match command {
                    BackendCommand::ReviewIdle { change, reply } => {
                        if let Some((before, target)) = change
                            && observed.get() == before
                        {
                            observed.set(target);
                        }
                        let _ = reply.send(Some(observed.get()));
                    }
                    BackendCommand::Performance(req) => {
                        assert_eq!(req.operation, PerformanceOp::SceneInspect);
                        req.reject();
                    }
                    _ => {}
                }
            }
        });
        let ticket = |goal| {
            let weak = Rc::downgrade(&rc);
            let live = context
                .block_on(project::observe(&weak, session, Some(goal)))
                .unwrap();
            let plan = ScenePlan::inspect_in(&dir, Some(live), Some(goal)).unwrap();
            let view = plan.review();
            assert_eq!(view.stage, SceneStage::Ready);
            rc.borrow_mut().scenes.review = Some((Instant::now(), plan));
            view
        };
        let request = |action| {
            let (tx, rx) = oneshot::channel();
            queue(&rc, action, Reply(Some(tx)));
            context
                .block_on(glib::future_with_timeout(Duration::from_secs(4), rx))
                .unwrap()
                .unwrap()
        };
        let submit = |v: SceneReview| {
            let response = request(SceneAction::Confirm {
                revision: v.revision,
            });
            let DaemonResponse::SceneReview(receipt) = response else {
                panic!("missing receipt")
            };
            receipt
        };
        let gaming = SceneGoal::Apply(SceneProfile::Gaming);
        let stale = ticket(gaming);
        owner.set(SceneAwake::Manual);
        assert_eq!(submit(stale).stage, SceneStage::Changed);
        assert!(!rc.borrow().model.snapshot.dnd_enabled);
        assert!(!dir.join("desktop-mode-snapshot-v2.json").exists());
        owner.set(SceneAwake::Available);
        let preview = ticket(gaming);
        let applied = submit(preview);
        assert_eq!(applied.stage, SceneStage::Completed);
        assert!(applied.confirmed.contains(ScenePart::Awake));
        assert!(rc.borrow().model.snapshot.dnd_enabled);
        assert_eq!(owner.get(), SceneAwake::Scene);
        assert_eq!(submit(preview).stage, SceneStage::Changed);
        assert_eq!(owner.get(), SceneAwake::Scene);
        assert!(matches!(
            request(SceneAction::Quiet { before: false }),
            DaemonResponse::Error { .. }
        ));
        assert!(rc.borrow().model.snapshot.dnd_enabled);
        let restored = submit(ticket(SceneGoal::Undo));
        assert_eq!(restored.stage, SceneStage::Completed);
        assert_eq!(owner.get(), SceneAwake::Available);
        assert!(!rc.borrow().model.snapshot.dnd_enabled);
        assert_eq!(submit(ticket(gaming)).stage, SceneStage::Completed);
        assert_eq!(submit(ticket(SceneGoal::Keep)).stage, SceneStage::Completed);
        assert_eq!(owner.get(), SceneAwake::Manual);
        assert!(rc.borrow().model.snapshot.dnd_enabled);
        assert!(
            matches!(request(SceneAction::Quiet{before:true}),DaemonResponse::StateSnapshot(s) if !s.dnd_enabled)
        );
        worker.abort();
        rc.borrow_mut().model.ephemeral = true;
    });
}

#[test]
fn manual_toggles_revoke_only_their_own_reversal() {
    let mut hub = SceneHub::default();
    {
        let _guard = SuppressSubOsdGuard::enter();
        hub.quiet_changed();
        hub.rail_changed();
    }
    assert_eq!((hub.quiet_generation, hub.rail_generation), (0, 0));
    hub.quiet_changed();
    hub.quiet_changed();
    assert_eq!((hub.quiet_generation, hub.rail_generation), (2, 0));
    hub.rail_changed();
    assert_eq!((hub.quiet_generation, hub.rail_generation), (2, 1));
}
