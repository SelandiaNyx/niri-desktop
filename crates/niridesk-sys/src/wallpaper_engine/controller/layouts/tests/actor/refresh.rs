//! Installer and retry identity checks using a private, pinned actor.
//! Repeated notifications cannot trigger additional claims or retries.

use super::*;
use crate::wallpaper_engine::{OutputChange, OutputRefresh};

async fn change(controller: &WallpaperBackendController) -> OutputChange {
    let OutputRefresh::Reapply(change) = controller
        .output_refresh(&Fixture::devices())
        .await
        .unwrap()
    else {
        panic!("expected one recoverable change");
    };
    assert!(change.is_independent());
    assert!(!format!("{change:?}").contains("west"));
    change
}

#[tokio::test]
async fn output_change_requires_one_live_installation_and_converges_after_a_commit() {
    let f = Fixture::new();
    let mut ctl = f.controller();
    let devices = Fixture::devices();
    let library = f.library();
    assert_eq!(
        ctl.output_refresh(&devices).await.unwrap(),
        OutputRefresh::Inactive
    );
    let Server {
        fault,
        stop,
        server,
        actor,
    } = start(&ctl).await;
    ctl.set_screen_locked(true).await;
    let installed = ctl
        .apply_output_layout(&f.doc, &devices, &library)
        .await
        .unwrap();
    ctl.set_screen_locked(false).await;
    assert_eq!(
        ctl.output_refresh(&devices).await.unwrap(),
        OutputRefresh::Current
    );
    assert_eq!(
        ctl.output_refresh(&[]).await.unwrap(),
        OutputRefresh::Waiting
    );
    for bad in ["", "east", "*", "all", "  ", "west ", "w\u{202e}est"] {
        assert!(
            ctl.output_refresh(&["east".into(), bad.into()])
                .await
                .is_err()
        );
    }
    for case in [
        Case::WrongPid,
        Case::ShadowPid,
        Case::WrongOwner,
        Case::WrongGlobal,
        Case::MidRead,
        Case::WrongPath,
        Case::Incomplete,
    ] {
        fault.send(case).unwrap();
        assert!(ctl.output_refresh(&devices).await.is_err(), "{case:?}");
    }
    for case in [Case::Unplugged, Case::Empty] {
        fault.send(case).unwrap();
        assert_eq!(
            ctl.output_refresh(&devices).await.unwrap(),
            OutputRefresh::Waiting
        );
    }
    fault.send(Case::Reconnected).unwrap();
    let stale = change(&ctl).await;
    fault.send(Case::RejectedResize).unwrap();
    let retry = change(&ctl).await;
    assert_ne!(retry, stale);
    assert!(ctl.reapply_outputs(&stale, &f.doc, &library).await.is_err());
    assert!(matches!(
        ctl.reapply_outputs(&retry, &f.doc, &library).await,
        Err(WallpaperError::RendererRejected)
    ));
    assert_eq!(retry, change(&ctl).await);
    fault.send(Case::Resized).unwrap();
    assert_eq!(retry, change(&ctl).await);
    let receipt = ctl.reapply_outputs(&retry, &f.doc, &library).await.unwrap();
    assert!(receipt.generation > installed.generation && !receipt.needs_reapply);
    assert_eq!(receipt.outputs[1].physical, [800, 600]);
    for _ in 0..3 {
        assert_eq!(
            ctl.output_refresh(&devices).await.unwrap(),
            OutputRefresh::Current
        );
        assert!(ctl.reapply_outputs(&retry, &f.doc, &library).await.is_err());
    }
    fault.send(Case::Reconnected).unwrap();
    let fresh = change(&ctl).await;
    assert_ne!(fresh, stale);
    assert!(ctl.reapply_outputs(&stale, &f.doc, &library).await.is_err());
    let mut state = f.doc.values().clone();
    state.set_output_wallpaper("west", None);
    let edited = f.doc.commit(&state).unwrap();
    for doc in [&f.doc, &edited] {
        assert!(ctl.reapply_outputs(&fresh, doc, &library).await.is_err());
    }
    assert!(edited.is_current().unwrap());
    drop(ctl);
    stop.send(true).unwrap();
    server.await.unwrap();
    let actor = actor.await.unwrap();
    assert_eq!((actor.claims, actor.loads, actor.commits), (1, 3, 2));
}

#[tokio::test]
async fn ambiguous_new_outputs_only_permit_silencing_known_surviving_players() {
    let f = Fixture::new();
    let mut ctl = f.controller();
    let Server {
        fault,
        stop,
        server,
        actor,
    } = start(&ctl).await;
    ctl.set_screen_locked(true).await;
    ctl.apply_output_layout(&f.doc, &Fixture::devices(), &f.library())
        .await
        .unwrap();
    ctl.set_screen_locked(false).await;
    let audio = AudioController::default();
    let snapshot = AudioSnapshot::default();
    fault.send(Case::AmbiguousForeign).unwrap();
    ctl.set_screen_locked(true).await;
    ctl.sync_smart_mute(&audio, &snapshot, PerfMode::Gaming, true)
        .await;
    assert!(!ctl.is_renderer_paused());
    fault.send(Case::Ambiguous).unwrap();
    assert!(ctl.output_refresh(&Fixture::devices()).await.is_err());
    assert!(ctl.current_output_layout().await.is_err());
    ctl.set_screen_locked(true).await;
    ctl.sync_smart_mute(&audio, &snapshot, PerfMode::Gaming, true)
        .await;
    ctl.set_screen_locked(false).await;
    ctl.sync_smart_mute(&audio, &snapshot, PerfMode::Balanced, true)
        .await;
    assert!(ctl.is_renderer_paused());
    fault.send(Case::Normal).unwrap();
    ctl.set_screen_locked(false).await;
    ctl.sync_smart_mute(&audio, &snapshot, PerfMode::Balanced, true)
        .await;
    assert!(!ctl.is_renderer_paused());
    drop(ctl);
    stop.send(true).unwrap();
    server.await.unwrap();
    let actor = actor.await.unwrap();
    assert_eq!((actor.claims, actor.loads, actor.commits), (1, 1, 1));
    assert_eq!(
        actor.controls,
        [
            IpcRequest::SetPaused {
                paused: false,
                output: None
            },
            IpcRequest::SetPaused {
                paused: true,
                output: None
            },
            IpcRequest::SetAudio {
                muted: Some(true),
                volume: None,
                output: None
            },
            IpcRequest::SetPaused {
                paused: false,
                output: None
            },
            IpcRequest::SetAudio {
                muted: Some(false),
                volume: Some(71),
                output: None
            },
        ]
    );
}
