//! Synthetic two-output actors for mixed presentations, lost replies,
//! generation conflicts and same-name hotplug. Every operation goes through
//! the real private Unix socket bridge with a pinned renderer process.

use super::*;
use crate::wallpaper_engine::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperKind,
    tests::make_test_item,
};
use niridesk_ipc::wallpaper::{ManagedAssignment, ManagedOutput};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    None,
    Legacy,
    Missing,
    Renamed,
    Reconnected,
    Rescaled,
    Duplicated,
    WrongMedia,
    WrongPath,
    Audible,
    Failed,
    LostPrepare,
    LostCommit,
    ReplugAfterCommit,
}

fn layout(fault: Fault, state: ManagedState) -> Vec<ManagedOutput> {
    let output = |global, name: &str| ManagedOutput {
        global,
        name: name.into(),
        logical: [640, 480],
        physical: [640, 480],
        scale_120: 120,
    };
    let mut targets = vec![output(1, "north"), output(2, "south")];
    if fault == Fault::Missing {
        targets.pop();
    } else if fault == Fault::Renamed {
        targets[1].name = "west".into();
    } else if state.phase == ManagedPhase::Displayed {
        match fault {
            Fault::Reconnected => targets[1].global = 3,
            Fault::Rescaled => targets[1].scale_120 = 150,
            Fault::Duplicated => targets[1].global = 1,
            _ => {}
        }
    } else if fault == Fault::ReplugAfterCommit && state.installed == Some(3) {
        targets[0].global = 4;
    }
    targets
}

fn reported(entries: &[ManagedAssignment], fault: Fault, state: ManagedState) -> DaemonStatus {
    let mut outputs: Vec<_> = entries
        .iter()
        .map(|entry| {
            let mut out = output(&entry.target.name);
            out.active_path = Some(entry.load.path.clone());
            out.media_kind = Some(entry.kind);
            out.requested_fit_mode = entry.load.fit_mode.unwrap();
            out.paused = state.pending();
            out.muted = state.pending() || entry.load.muted.unwrap();
            out
        })
        .collect();
    outputs.reverse();
    if state.pending() {
        match fault {
            Fault::WrongMedia => outputs[1].media_kind = Some(MediaKind::Video),
            Fault::WrongPath => outputs[0].active_path = outputs[1].active_path.clone(),
            Fault::Audible => outputs[0].muted = false,
            _ => {}
        }
    }
    DaemonStatus {
        pid: state.daemon_pid,
        version: "synthetic".into(),
        socket_path: String::new(),
        headless: false,
        default_hwdec: String::new(),
        default_layer: WallpaperLayer::Background,
        crossfade_ms: 0,
        outputs,
    }
}

#[derive(Default)]
struct Statistics {
    claims: usize,
    prepares: usize,
    commits: usize,
    aborts: usize,
}

async fn apply(fault: Fault) -> (Result<(), WallpaperError>, Statistics) {
    let dir = TempTestDir::new("managed-layout");
    let path = dir.path().join("actor.sock");
    let listener = bind_private_socket(&path).await.unwrap();
    let (send, mut commands) = mpsc::channel(8);
    let (events, _) = broadcast::channel(2);
    let (stop, shutdown) = watch::channel(false);
    let server = tokio::spawn(run_ipc_server(
        listener,
        path.clone(),
        send,
        events,
        shutdown,
        None,
    ));
    let actor = tokio::spawn(async move {
        let mut state = ManagedState {
            revision: 1,
            phase: ManagedPhase::Live,
            installed: Some(1),
            ..ManagedState::initial(std::process::id())
        };
        let mut counts = Statistics::default();
        let mut entries = Vec::new();
        while let Some(command) = commands.recv().await {
            let reply = match command.request {
                IpcRequest::Status => IpcResponse::Status(reported(&entries, fault, state)),
                IpcRequest::Managed {
                    request: ManagedRequest::InspectOutputs,
                } => {
                    if fault == Fault::Legacy {
                        IpcResponse::Error {
                            message: "unknown action".into(),
                        }
                    } else {
                        IpcResponse::ManagedOutputs {
                            state,
                            outputs: layout(fault, state),
                        }
                    }
                }
                IpcRequest::Managed { request } => {
                    if let Some(expected) = request.expected() {
                        assert_eq!(state, expected);
                    }
                    let next = request.reply().unwrap_or(state);
                    match request {
                        ManagedRequest::Inspect => {}
                        ManagedRequest::Claim { .. } => {
                            counts.claims += 1;
                            state = next;
                        }
                        ManagedRequest::PrepareBatch {
                            entries: received, ..
                        } => {
                            assert!(ManagedAssignment::valid_batch(&received));
                            assert_eq!(received.len(), 2);
                            assert_eq!(received[0].kind, MediaKind::Image);
                            assert_eq!(received[1].kind, MediaKind::Video);
                            assert_eq!(received[0].load.muted, Some(true));
                            assert_eq!(received[1].load.muted, Some(false));
                            counts.prepares += 1;
                            entries = received;
                            state = next
                                .advance(if fault == Fault::Failed {
                                    ManagedChange::Reject
                                } else {
                                    ManagedChange::Display
                                })
                                .unwrap();
                            if fault == Fault::LostPrepare {
                                continue;
                            }
                        }
                        ManagedRequest::Commit { .. } => {
                            counts.commits += 1;
                            state = next;
                            if matches!(fault, Fault::LostCommit | Fault::ReplugAfterCommit) {
                                continue;
                            }
                        }
                        ManagedRequest::Abort { .. } => {
                            counts.aborts += 1;
                            state = next;
                        }
                        _ => panic!("unexpected mutation"),
                    }
                    IpcResponse::Managed { state: next }
                }
                _ => panic!("unmanaged request"),
            };
            let _ = command.reply_tx.send(reply);
        }
        if counts.commits == 0 {
            assert_eq!(state.installed, Some(1));
        }
        counts
    });
    let mut session = WallpaperdSession::new();
    session.set_socket_path(path);
    session.set_binary_override(Some(None));
    let image = make_test_item(
        "a",
        WallpaperKind::Image,
        &dir.path().join("north.png"),
        None,
    );
    let video = make_test_item(
        "b",
        WallpaperKind::Video,
        &dir.path().join("south.mp4"),
        None,
    );
    let display = WallpaperDisplayPrefs::default();
    let result = session
        .send_batch(
            &[("south", &video, &display), ("north", &image, &display)],
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            false,
            None,
        )
        .await;
    let outcome = match result {
        Ok(batch) => {
            session.set_batch(batch);
            assert!(session.is_batch() && session.has_video() && session.is_active());
            assert!(session.can_control().await);
            assert!(session.active_target().is_none());
            assert!(!session.poll_video_finished());
            Ok(())
        }
        Err(error) => Err(error),
    };
    session.reset_events();
    stop.send(true).unwrap();
    server.await.unwrap();
    (outcome, actor.await.unwrap())
}

#[tokio::test]
async fn unsupported_or_disconnected_layout_receives_no_claim_or_mutation() {
    for fault in [Fault::Legacy, Fault::Missing, Fault::Renamed] {
        let (result, counts) = apply(fault).await;
        assert!(matches!(result, Err(WallpaperError::RendererBusy)));
        assert_eq!((counts.claims, counts.prepares, counts.commits), (0, 0, 0));
    }
}

#[tokio::test]
async fn malformed_display_or_lost_preparation_acknowledgement_rolls_back_the_entire_batch() {
    for fault in [
        Fault::Reconnected,
        Fault::Rescaled,
        Fault::Duplicated,
        Fault::WrongMedia,
        Fault::WrongPath,
        Fault::Audible,
        Fault::Failed,
        Fault::LostPrepare,
    ] {
        let (result, counts) = apply(fault).await;
        assert_eq!(
            (counts.claims, counts.prepares, counts.commits),
            (1, 1, 0),
            "{fault:?}"
        );
        if fault == Fault::Failed {
            assert!(matches!(result, Err(WallpaperError::RendererRejected)));
            assert_eq!(counts.aborts, 0);
        } else {
            assert!(
                matches!(result, Err(WallpaperError::RendererUnconfirmed)),
                "{fault:?}"
            );
            assert_eq!(counts.aborts, 1);
        }
    }
}

#[tokio::test]
async fn commit_reply_loss_requires_same_renderer_generation_and_same_physical_layout() {
    for fault in [Fault::None, Fault::LostCommit, Fault::ReplugAfterCommit] {
        let (result, counts) = apply(fault).await;
        assert_eq!(
            (
                counts.claims,
                counts.prepares,
                counts.commits,
                counts.aborts
            ),
            (1, 1, 1, 0)
        );
        if fault == Fault::ReplugAfterCommit {
            assert!(matches!(result, Err(WallpaperError::RendererUnconfirmed)));
        } else {
            result.unwrap();
        }
    }
}
