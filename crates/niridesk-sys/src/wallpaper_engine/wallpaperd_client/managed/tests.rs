//! Protocol tests over private, in-process Unix sockets with two invented
//! displays. The actor controls when to acknowledge a load, drop the commit
//! reply, or change the output set. It never opens a media path.

mod batch;

use niridesk_ipc::wallpaper::{
    DaemonStatus, IpcRequest, IpcResponse, LoadRequest, ManagedChange, MediaKind, OutputStatus,
    WallpaperFitMode, WallpaperLayer, bind_private_socket, run_ipc_server,
};
use tokio::sync::{broadcast, mpsc, watch};

use super::present::targets;
use super::*;
use crate::wallpaper_engine::tests::TempTestDir;

const VIDEO: &str = "synthetic.mp4";

fn output(name: &str) -> OutputStatus {
    OutputStatus {
        name: name.into(),
        logical_width: 640,
        logical_height: 480,
        physical_width: 640,
        physical_height: 480,
        scale_120: 120,
        layer: WallpaperLayer::Background,
        active_path: Some(VIDEO.into()),
        media_kind: Some(MediaKind::Video),
        media_width: Some(640),
        media_height: Some(360),
        requested_fit_mode: WallpaperFitMode::Auto,
        effective_fit_mode: WallpaperFitMode::Cover,
        paused: false,
        muted: true,
        volume: 0,
        speed: 1.0,
        finite_playback: false,
        requested_hwdec: "no".into(),
        active_hwdec: None,
        crossfade_active: false,
        frame_callbacks_active: false,
    }
}

#[test]
fn matching_requires_each_output_and_nonzero_dimensions_for_the_exact_video() {
    let mut load = LoadRequest::new(VIDEO);
    let mut displays = [output("south"), output("north")];
    assert_eq!(targets(&displays, &load, true).unwrap(), ["north", "south"]);
    displays[0].media_height = Some(0);
    assert!(targets(&displays, &load, true).is_none());
    displays[0] = output("north");
    assert!(targets(&displays, &load, true).is_none());
    displays[0] = output("south");
    displays[0].active_path = Some("older".into());
    assert!(targets(&displays, &load, true).is_none());
    load.output = Some("north".into());
    assert!(targets(&displays, &load, true).is_none());
    displays[0].active_path = None;
    assert_eq!(targets(&displays, &load, true).unwrap(), ["north"]);
    load.output = Some("NORTH".into());
    assert!(targets(&displays, &load, true).is_none());
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum Case {
    DroppedReply,
    RefusedCommit,
    Rejected,
    MissingOutput,
    StaleCommit,
    Late,
    LostPrepare,
}

#[derive(Default, Debug)]
struct Counts {
    prepared: usize,
    committed: usize,
    cancelled: usize,
    retired: usize,
}

async fn switch(case: Case) -> (Result<u32, WallpaperError>, Counts) {
    let dir = TempTestDir::new("receipt");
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
        let mut counts = Counts::default();
        let pid = std::process::id();
        // The previous generation remains installed on refusal and timeout.
        let mut state = ManagedState::initial(pid)
            .advance(ManagedChange::Begin)
            .unwrap()
            .advance(ManagedChange::Display)
            .unwrap()
            .advance(ManagedChange::Commit)
            .unwrap();
        let previous = state.installed;
        while let Some(command) = commands.recv().await {
            let response = match command.request {
                IpcRequest::Status => {
                    let mut outputs = vec![output("south"), output("north")];
                    if case == Case::MissingOutput && state.phase == ManagedPhase::Displayed {
                        outputs.pop();
                    }
                    IpcResponse::Status(DaemonStatus {
                        pid,
                        version: "fixture".into(),
                        socket_path: String::new(),
                        headless: false,
                        default_hwdec: "no".into(),
                        default_layer: WallpaperLayer::Background,
                        crossfade_ms: 0,
                        outputs,
                    })
                }
                IpcRequest::Managed { request } => {
                    if let Some(expected) = request.expected() {
                        assert_eq!(state, expected);
                    }
                    let reply = request.reply().unwrap_or(state);
                    match request {
                        ManagedRequest::Inspect => {}
                        ManagedRequest::InspectOutputs | ManagedRequest::PrepareBatch { .. } => {
                            panic!("single source must not require batch support")
                        }
                        ManagedRequest::Claim { .. } => state = reply,
                        ManagedRequest::Prepare { targets, .. } => {
                            counts.prepared += 1;
                            assert_eq!(targets, ["north", "south"]);
                            state = match case {
                                Case::Rejected => reply.advance(ManagedChange::Reject).unwrap(),
                                Case::Late => reply,
                                _ => reply.advance(ManagedChange::Display).unwrap(),
                            };
                            if case == Case::LostPrepare {
                                continue;
                            }
                        }
                        ManagedRequest::Commit { .. } => {
                            counts.committed += 1;
                            assert_eq!(state.phase, ManagedPhase::Displayed);
                            match case {
                                Case::RefusedCommit => {
                                    state = state.advance(ManagedChange::Reject).unwrap();
                                }
                                Case::StaleCommit => {
                                    state = reply.advance(ManagedChange::Claim).unwrap();
                                }
                                _ => state = reply,
                            }
                            // Drop the oneshot reply. A read must verify the exact
                            // live revision, not infer success from the lost write.
                            continue;
                        }
                        ManagedRequest::Abort { .. } => {
                            counts.cancelled += 1;
                            state = reply;
                        }
                        ManagedRequest::Retire { .. } => {
                            counts.retired += 1;
                            state = reply;
                        }
                    }
                    IpcResponse::Managed { state: reply }
                }
                _ => panic!("legacy mutation reached managed daemon"),
            };
            let _ = command.reply_tx.send(response);
        }
        if counts.committed == 0 || case == Case::RefusedCommit {
            assert_eq!(state.installed, previous);
        }
        counts
    });
    let mut session = WallpaperdSession::new();
    session.set_socket_path(&path);
    session.set_binary_override(Some(None));
    let result = session
        .present_video(
            WallpaperLayer::Background,
            "no",
            0,
            LoadRequest::new(VIDEO),
            None,
        )
        .await
        .map(|(state, _)| state.daemon_pid);
    session.reset_events();
    stop.send(true).unwrap();
    server.await.unwrap();
    let counts = actor.await.unwrap();
    (result, counts)
}

#[tokio::test]
async fn lost_commit_needs_an_exact_live_readback_and_no_blind_retries() {
    for case in [Case::DroppedReply, Case::RefusedCommit, Case::StaleCommit] {
        let (result, counts) = switch(case).await;
        assert_eq!(counts.prepared, 1);
        assert_eq!(counts.committed, 1);
        assert_eq!(counts.retired, 0);
        match case {
            Case::DroppedReply => assert_eq!(result.unwrap(), std::process::id()),
            Case::RefusedCommit => assert!(matches!(result, Err(WallpaperError::RendererRejected))),
            _ => assert!(matches!(result, Err(WallpaperError::RendererUnconfirmed))),
        }
    }
}

#[tokio::test]
async fn partial_outputs_lost_prepare_and_timeout_abort_only_the_new_generation() {
    for case in [
        Case::MissingOutput,
        Case::LostPrepare,
        Case::Rejected,
        Case::Late,
    ] {
        let (result, counts) = switch(case).await;
        assert_eq!(counts.prepared, 1, "{case:?}");
        assert_eq!(counts.committed, 0);
        assert_eq!(counts.retired, 0);
        if case == Case::Rejected {
            assert_eq!(counts.cancelled, 0);
            assert!(matches!(result, Err(WallpaperError::RendererRejected)));
        } else {
            assert_eq!(counts.cancelled, 1, "{case:?}");
            assert!(matches!(result, Err(WallpaperError::RendererUnconfirmed)));
        }
    }
}
