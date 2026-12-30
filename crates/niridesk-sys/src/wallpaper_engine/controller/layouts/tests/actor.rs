//! Unix peer tests for playback, ownership, hotplug and failed requests.
//! All outputs are invented. Requests go through the real NDJSON bridge,
//! with the in-process actor as the sole authenticated server.

mod refresh;
use super::*;
use crate::audio::{AudioController, AudioSnapshot};
use crate::wallpaper_engine::WallpaperLibraryFilter;
use niridesk_ipc::PerfMode;
use niridesk_ipc::wallpaper::{
    DaemonStatus, IpcRequest, IpcResponse, ManagedChange, ManagedRequest, ManagedState,
    OutputStatus, WallpaperFitMode as Fit, WallpaperLayer, bind_private_socket, run_ipc_server,
};
use tokio::sync::{broadcast, mpsc, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Normal,
    Rejected,
    Resized,
    Unplugged,
    Empty,
    Reconnected,
    WrongPath,
    WrongGlobal,
    WrongOwner,
    MidRead,
    LostCommit,
    Incomplete,
    RejectedResize,
    WrongPid,
    ShadowPid,
    Ambiguous,
    AmbiguousForeign,
}

struct Actor {
    state: ManagedState,
    entries: Vec<ManagedAssignment>,
    pending: Vec<ManagedAssignment>,
    controls: Vec<IpcRequest>,
    claims: usize,
    loads: usize,
    commits: usize,
}

impl Actor {
    fn new() -> Self {
        Self {
            state: ManagedState::initial(std::process::id()),
            entries: Vec::new(),
            pending: Vec::new(),
            controls: Vec::new(),
            claims: 0,
            loads: 0,
            commits: 0,
        }
    }

    fn targets(case: Case) -> Vec<ManagedOutput> {
        let target = |global, name: &str| ManagedOutput {
            name: name.into(),
            global,
            logical: [640, 480],
            physical: [640, 480],
            scale_120: 120,
        };
        let mut outputs = vec![target(1, "east"), target(2, "west")];
        match case {
            Case::Unplugged => {
                outputs.remove(0);
            }
            Case::Resized | Case::RejectedResize => {
                outputs[1].physical = [800, 600];
                outputs[1].scale_120 = 150;
            }
            Case::Reconnected | Case::WrongGlobal => outputs[0].global = 4,
            Case::Empty => outputs.clear(),
            Case::Ambiguous | Case::AmbiguousForeign => outputs.push(target(4, "west")),
            _ => {}
        }
        outputs
    }

    fn output(&self, target: ManagedOutput, case: Case) -> OutputStatus {
        let entries = if self.state.pending() {
            &self.pending
        } else {
            &self.entries
        };
        let entry = entries.iter().find(|a| {
            a.target.name == target.name
                && (a.target.global == target.global || case == Case::WrongGlobal)
        });
        let mut status = OutputStatus {
            name: target.name,
            logical_width: target.logical[0],
            logical_height: target.logical[1],
            physical_width: target.physical[0],
            physical_height: target.physical[1],
            scale_120: target.scale_120,
            layer: WallpaperLayer::Background,
            active_path: entry.map(|e| e.load.path.clone()),
            media_kind: entry.map(|e| e.kind),
            media_width: entry.map(|_| 640),
            media_height: entry.map(|_| 360),
            requested_fit_mode: entry.and_then(|e| e.load.fit_mode).unwrap_or(Fit::Auto),
            effective_fit_mode: Fit::Cover,
            paused: self.state.pending(),
            muted: self.state.pending() || entry.is_none_or(|e| e.load.muted.unwrap()),
            volume: 71,
            speed: 1.0,
            finite_playback: false,
            requested_hwdec: "no".into(),
            active_hwdec: None,
            crossfade_active: false,
            frame_callbacks_active: false,
        };
        if case == Case::WrongPath
            || (case == Case::AmbiguousForeign && status.name == "west" && entry.is_some())
        {
            status.active_path = Some("foreign".into());
        } else if case == Case::Incomplete {
            status.media_height = None;
        }
        status
    }

    fn respond(&mut self, request: IpcRequest, case: Case) -> IpcResponse {
        let targets = Self::targets(case);
        match request {
            IpcRequest::Status => IpcResponse::Status(DaemonStatus {
                pid: std::process::id() + u32::from(case == Case::ShadowPid),
                version: "synthetic".into(),
                socket_path: String::new(),
                headless: false,
                default_hwdec: String::new(),
                default_layer: WallpaperLayer::Background,
                crossfade_ms: 0,
                outputs: targets
                    .into_iter()
                    .rev()
                    .map(|o| self.output(o, case))
                    .collect(),
            }),
            IpcRequest::Managed {
                request: ManagedRequest::InspectOutputs,
            } => {
                if targets.is_empty() || matches!(case, Case::Ambiguous | Case::AmbiguousForeign) {
                    return IpcResponse::Error {
                        message: "empty".into(),
                    };
                }
                IpcResponse::ManagedOutputs {
                    state: if case == Case::WrongPid {
                        ManagedState {
                            daemon_pid: self.state.daemon_pid + 1,
                            ..self.state
                        }
                    } else if case == Case::WrongOwner {
                        self.state.advance(ManagedChange::Claim).unwrap()
                    } else {
                        self.state
                    },
                    outputs: targets,
                }
            }
            IpcRequest::Managed { request } => {
                if let Some(expected) = request.expected() {
                    assert_eq!(expected, self.state);
                }
                let reply = request.reply().unwrap_or(self.state);
                self.state = reply;
                match request {
                    ManagedRequest::Inspect => {}
                    ManagedRequest::Claim { .. } => self.claims += 1,
                    ManagedRequest::PrepareBatch { entries, .. } => {
                        self.loads += 1;
                        assert!(ManagedAssignment::valid_batch(&entries));
                        assert_eq!(entries[0].target.name, "east");
                        assert_eq!(entries[0].kind, MediaKind::Image);
                        assert_eq!(entries[0].load.fit_mode, Some(Fit::Cover));
                        assert_eq!(entries[1].target.name, "west");
                        assert_eq!(entries[1].load.fit_mode, Some(Fit::Contain));
                        assert_eq!(entries[1].load.volume, Some(71));
                        assert_eq!(entries[1].load.paused, Some(self.loads == 1));
                        assert!(
                            entries
                                .iter()
                                .all(|e| e.load.finite_playback == Some(false))
                        );
                        self.state = reply
                            .advance(if matches!(case, Case::Rejected | Case::RejectedResize) {
                                ManagedChange::Reject
                            } else {
                                ManagedChange::Display
                            })
                            .unwrap();
                        self.pending = entries;
                    }
                    ManagedRequest::Commit { .. } => {
                        self.commits += 1;
                        self.entries = std::mem::take(&mut self.pending);
                    }
                    _ => panic!("unexpected management operation"),
                }
                IpcResponse::Managed { state: reply }
            }
            IpcRequest::SetPaused { .. } | IpcRequest::SetAudio { .. } => {
                self.controls.push(request);
                IpcResponse::Ok {
                    message: String::new(),
                }
            }
            _ => panic!("unexpected legacy mutation"),
        }
    }
}

struct Server {
    fault: watch::Sender<Case>,
    stop: watch::Sender<bool>,
    server: tokio::task::JoinHandle<()>,
    actor: tokio::task::JoinHandle<Actor>,
}

async fn start(controller: &WallpaperBackendController) -> Server {
    let path = controller.wallpaperd_socket_path().to_path_buf();
    let listener = bind_private_socket(&path).await.unwrap();
    let (send, mut commands) = mpsc::channel(8);
    let (events, _) = broadcast::channel(2);
    let (stop, shutdown) = watch::channel(false);
    let (fault, mut mode) = watch::channel(Case::Normal);
    let server = tokio::spawn(run_ipc_server(listener, path, send, events, shutdown, None));
    let actor = tokio::spawn(async move {
        let mut actor = Actor::new();
        let mut first = true;
        let mut lost = false;
        while let Some(command) = commands.recv().await {
            let mut case = *mode.borrow_and_update();
            if case == Case::MidRead
                && matches!(
                    command.request,
                    IpcRequest::Managed {
                        request: ManagedRequest::InspectOutputs,
                    }
                )
            {
                if !first {
                    case = Case::Resized;
                }
                first = !first;
            }
            if case == Case::LostCommit && lost {
                case = Case::WrongGlobal;
            }
            let drop_reply = case == Case::LostCommit
                && matches!(
                    command.request,
                    IpcRequest::Managed {
                        request: ManagedRequest::Commit { .. }
                    }
                );
            let reply = actor.respond(command.request, case);
            if drop_reply {
                lost = true;
                continue;
            }
            let _ = command.reply_tx.send(reply);
        }
        actor
    });
    Server {
        fault,
        stop,
        server,
        actor,
    }
}

#[tokio::test]
async fn a_generation_survives_rejection_but_never_claims_replacements_or_advances_eof() {
    let f = Fixture::new();
    let mut controller = f.controller();
    let Server {
        fault,
        stop,
        server,
        actor,
    } = start(&controller).await;
    let devices = Fixture::devices();
    let library = f.library();
    assert!(controller.current_output_layout().await.unwrap().is_none());
    controller.set_screen_locked(true).await;
    let installed = controller
        .apply_output_layout(&f.doc, &devices, &library)
        .await
        .unwrap();
    assert_eq!(installed.pid, std::process::id());
    assert!(installed.has_video && controller.is_playing_video_renderer());
    assert_eq!(installed.outputs[1].path, f.video.media_path);
    assert_eq!(installed.disconnected, ["away"]);
    assert_eq!(
        controller.current_output_layout().await.unwrap().unwrap(),
        installed
    );
    assert!(!format!("{installed:?}").contains("west"));
    assert!(!format!("{:?}", installed.outputs).contains("night.mp4"));
    assert!(controller.is_renderer_paused());
    controller.set_screen_locked(false).await;
    assert!(!controller.is_renderer_paused());
    let filter = WallpaperLibraryFilter::default();
    assert!(!controller.poll_video_playback_finished().await);
    assert!(
        controller
            .select_next_wallpaper(&library, &filter)
            .is_none()
    );
    assert!(
        controller
            .poll_playlist_due(u64::MAX, &library, &filter)
            .is_none()
    );
    assert!(!controller.apply_display_live(None).await);

    fault.send(Case::Rejected).unwrap();
    assert!(matches!(
        controller
            .apply_output_layout(&f.doc, &devices, &library)
            .await,
        Err(WallpaperError::RendererRejected)
    ));
    assert_eq!(
        controller.current_output_layout().await.unwrap().unwrap(),
        installed
    );
    for case in [
        Case::WrongOwner,
        Case::WrongGlobal,
        Case::WrongPath,
        Case::MidRead,
        Case::Incomplete,
    ] {
        fault.send(case).unwrap();
        assert!(
            controller.current_output_layout().await.is_err(),
            "{case:?}"
        );
        fault.send(Case::WrongOwner).unwrap();
        controller.set_screen_locked(true).await;
        assert!(!controller.is_renderer_paused());
        controller.set_screen_locked(false).await;
    }
    fault.send(Case::Resized).unwrap();
    let resized = controller.current_output_layout().await.unwrap().unwrap();
    assert_eq!(resized.outputs[1].scale_120, 150);
    assert!(resized.needs_reapply);
    fault.send(Case::Unplugged).unwrap();
    let remaining = controller.current_output_layout().await.unwrap().unwrap();
    assert_eq!(remaining.disconnected, ["away", "east"]);
    assert_eq!(remaining.outputs.len(), 1);
    assert!(remaining.needs_reapply && remaining.has_video);
    controller.set_screen_locked(true).await;
    assert!(controller.is_renderer_paused());
    controller
        .sync_smart_mute(
            &AudioController::default(),
            &AudioSnapshot::default(),
            PerfMode::Gaming,
            true,
        )
        .await;
    fault.send(Case::Empty).unwrap();
    let empty = controller.current_output_layout().await.unwrap().unwrap();
    assert_eq!(empty.disconnected, ["away", "east", "west"]);
    assert!(empty.outputs.is_empty() && empty.blank.is_empty() && !empty.has_video);
    assert!(empty.needs_reapply);
    controller.set_screen_locked(false).await;
    assert!(controller.is_renderer_paused());
    fault.send(Case::Reconnected).unwrap();
    let recovery = controller.current_output_layout().await.unwrap().unwrap();
    assert_eq!(recovery.outputs.len(), 1);
    assert_eq!(recovery.blank, ["east"]);
    assert!(recovery.needs_reapply);
    controller.set_screen_locked(false).await;
    assert!(!controller.is_renderer_paused());
    controller
        .sync_smart_mute(
            &AudioController::default(),
            &AudioSnapshot::default(),
            PerfMode::Balanced,
            true,
        )
        .await;
    // A lost commit reply followed by an inconsistent readback changes
    // the installed generation. The old local entries still happen to match
    // the filenames. They cannot grant control or claim that new generation.
    fault.send(Case::LostCommit).unwrap();
    assert!(matches!(
        controller
            .apply_output_layout(&f.doc, &devices, &library)
            .await,
        Err(WallpaperError::RendererUnconfirmed)
    ));
    fault.send(Case::Normal).unwrap();
    assert!(controller.current_output_layout().await.is_err());
    controller.set_screen_locked(true).await;
    assert!(!controller.is_renderer_paused());
    controller.set_screen_locked(false).await;
    fault.send(Case::Reconnected).unwrap();
    let mut state = f.doc.values().clone();
    state.set_output_wallpaper("west", None);
    let fresh = f.doc.commit(&state).unwrap();
    assert!(
        controller
            .apply_output_layout(&f.doc, &devices, &library)
            .await
            .is_err()
    );
    let images = controller
        .apply_output_layout(&fresh, &devices, &library)
        .await
        .unwrap();
    assert!(!images.has_video && !controller.is_playing_video_renderer());
    assert!(controller.is_using_wallpaperd() && controller.has_output_layout());
    assert!(!images.needs_reapply);
    assert!(images.generation > installed.generation);
    assert_eq!(images.outputs[0].global, 4);
    assert_eq!(
        controller.current_output_layout().await.unwrap().unwrap(),
        images
    );
    controller.set_manual_paused(true).await;
    controller
        .sync_smart_mute(
            &AudioController::default(),
            &AudioSnapshot::default(),
            PerfMode::Gaming,
            true,
        )
        .await;
    assert!(fresh.is_current().unwrap());
    drop(controller);
    stop.send(true).unwrap();
    server.await.unwrap();
    let actor = actor.await.unwrap();
    assert_eq!((actor.claims, actor.loads, actor.commits), (1, 4, 3));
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
                volume: Some(71),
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
