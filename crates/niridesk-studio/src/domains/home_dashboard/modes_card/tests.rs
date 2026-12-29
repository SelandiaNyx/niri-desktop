//! No host connection or user directory is needed. Exercise the real
//! framing, same-connection negotiation, stale receipts and bilingual card.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, PROTOCOL_VERSION, SceneAction, SceneAwake, SceneNight,
    SceneReview, StudioTab, bind_unix_listener, spawn_ipc_server_with_shutdown,
};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn fixture() -> SceneReview {
    let mut view = SceneReview {
        stage: SceneStage::Ready,
        revision: [42; 32],
        goal: Some(SceneGoal::Apply(SceneProfile::Focus)),
        ..Default::default()
    };
    view.before.night = Some(SceneNight {
        enabled: false,
        kelvin: 3650,
    });
    view.target.night = Some(SceneNight {
        enabled: true,
        kelvin: 4200,
    });
    view.changes.set(ScenePart::Night, true);
    view
}

#[test]
fn scenes_remote_accepts_only_the_reviewed_response_no_offline_retry() {
    let dir = SocketWorkspace::new().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for case in 0..5 {
            let socket = dir.join(format!("peer{case}.sock"));
            let listener = bind_unix_listener(&socket).await.unwrap();
            let (events, _) = tokio::sync::broadcast::channel(4);
            let attempts = Arc::new(AtomicUsize::new(0));
            let seen = attempts.clone();
            let server =
                spawn_ipc_server_with_shutdown(listener, Some(&socket), events, move |request| {
                    let counter = seen.clone();
                    async move {
                        match request {
                            DaemonRequest::Ping => DaemonResponse::Pong {
                                pid: 10,
                                timestamp_ns: 0,
                                protocol_version: if case == 0 { 99 } else { PROTOCOL_VERSION },
                            },
                            DaemonRequest::Scene(SceneAction::Inspect(goal))
                                if goal == fixture().goal =>
                            {
                                DaemonResponse::SceneReview(fixture())
                            }
                            DaemonRequest::Scene(SceneAction::Confirm { revision })
                                if revision == [42; 32] =>
                            {
                                counter.fetch_add(1, Ordering::Relaxed);
                                let mut receipt = fixture();
                                receipt.stage = SceneStage::Completed;
                                receipt.confirmed = receipt.changes;
                                receipt.active = Some(SceneProfile::Focus);
                                match case {
                                    1 => {
                                        return DaemonResponse::Ack {
                                            message: "queued".into(),
                                        };
                                    }
                                    2 => receipt.target.night = None,
                                    3 => receipt.confirmed = SceneParts::default(),
                                    _ => {}
                                }
                                DaemonResponse::SceneReview(receipt)
                            }
                            _ => panic!("unreviewed fallback"),
                        }
                    }
                });
            let result = client::inspect(socket.clone(), fixture().goal).await;
            if case == 0 {
                assert!(matches!(result, Err(Issue::Peer)));
                assert_eq!(attempts.load(Ordering::Relaxed), 0);
            } else {
                let preview = result.unwrap();
                assert!(preview.ready());
                assert_eq!(attempts.load(Ordering::Relaxed), 0);
                let result = preview.confirm(socket.clone()).await;
                if case == 4 {
                    assert_eq!(result.unwrap().view.stage, SceneStage::Completed)
                } else {
                    assert!(matches!(result, Err(Issue::Unconfirmed)))
                }
                assert_eq!(attempts.load(Ordering::Relaxed), 1);
            }
            server.shutdown().await;
            assert!(matches!(
                client::inspect(socket, None).await,
                Err(Issue::Offline)
            ));
        }
    });
}

#[test]
fn scene_copy_preserves_one_language_and_the_locking_boundary() {
    for l in UiLocale::ALL {
        let validate =
            |text: &str| assert_eq!(validate_single_language_copy(l, text), Ok(()), "{text}");
        for p in SceneProfile::ALL {
            validate(copy::title(p, l));
            validate(copy::hint(p, l));
        }
        for e in [
            Issue::Offline,
            Issue::Peer,
            Issue::Read,
            Issue::Unconfirmed,
            Issue::Changed,
        ] {
            validate(copy::issue(e, l));
        }
        let mut view = fixture();
        view.changes.set(ScenePart::Awake, true);
        view.before.awake = Some(SceneAwake::Available);
        view.target.awake = Some(SceneAwake::Scene);
        view.legacy = true;
        for stage in [
            SceneStage::Status,
            SceneStage::NoChange,
            SceneStage::Changed,
            SceneStage::Ready,
            SceneStage::RestoreFirst,
            SceneStage::Incomplete,
            SceneStage::Unavailable,
            SceneStage::Completed,
        ] {
            view.stage = stage;
            let text = copy::review(view, l);
            assert!(text.contains(tr(l, "自动锁屏", "Automatic locking")));
            for line in text.lines() {
                validate(line)
            }
        }
    }
}

#[test]
fn scene_widgets_keep_existing_grid_and_require_a_fresh_preview() {
    crate::run_on_adw_test_thread(|| {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            StudioTab::Home,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                rt.read_only_mode = readonly;
                let (root, jump, panel) = assemble(&rt, &coord, loc, Rc::new(|_| {}));
                assert_eq!(panel.pills.len(), 4);
                assert!(!panel.footer.upgrade().unwrap().is_visible());
                for (_, button) in &panel.pills {
                    let b = button.upgrade().unwrap();
                    assert_eq!(b.is_sensitive(), !readonly);
                    b.emit_clicked();
                    assert!(!panel.busy.get());
                }
                let mut view = fixture();
                view.changes.set(ScenePart::Performance, true);
                view.skipped.set(ScenePart::Telemetry, true);
                *panel.preview.borrow_mut() = Some(Preview::new(view, None));
                panel.render(None);
                assert_eq!(panel.confirm.upgrade().unwrap().is_sensitive(), !readonly);
                let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Scene minimum width {loc:?} readonly={readonly} {width}");
                assert!(width <= 660);
                panel.confirm.upgrade().unwrap().emit_clicked();
                assert!(!panel.busy.get(), "unmapped widgets must never act");
                panel.hidden.set(true);
                jump("home");
                assert!(!panel.busy.get());
                let weak = Rc::downgrade(&panel);
                drop(panel);
                drop(root);
                assert!(
                    weak.upgrade().is_none(),
                    "no widget or coordinator ownership cycle"
                );
            }
        }
    });
}
