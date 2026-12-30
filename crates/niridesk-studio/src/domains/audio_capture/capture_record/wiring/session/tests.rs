//! Synthetic Unix peers check the real Bincode transport. No desktop,
//! recording tool or user settings are needed for these failure paths.

use super::*;
use niridesk_ipc::{RpcRequestEnvelope, RpcResponseEnvelope, read_frame, write_frame};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use tokio::{net::UnixListener, time::timeout};

fn unreviewed() -> Selection {
    Selection {
        config: ScreenRecorderConfig::default(),
        document: None,
    }
}

fn owner() -> Owner {
    Arc::new(Mutex::new(ScreenRecorderController::new()))
}

fn status(active: bool, revision: u8, path: &str, size: u64) -> DaemonResponse {
    DaemonResponse::ScreenRecording {
        active,
        revision: [revision; 16],
        output_path: path.into(),
        duration_ms: 300,
        file_size_bytes: size,
    }
}

async fn reply(peer: &UnixListener, response: DaemonResponse) -> DaemonRequest {
    let (mut stream, _) = timeout(Duration::from_secs(3), peer.accept())
        .await
        .unwrap()
        .unwrap();
    let (request, codec): (RpcRequestEnvelope, _) = read_frame(&mut stream).await.unwrap().unwrap();
    let frame = RpcResponseEnvelope {
        request_id: request.request_id,
        response,
    };
    write_frame(&mut stream, codec, &frame).await.unwrap();
    request.request
}

#[test]
fn a_status_ack_or_inconsistent_response_is_not_a_verified_recording() {
    for response in [
        DaemonResponse::Ack {
            message: "accepted".into(),
        },
        status(true, 2, "", 0),
        status(false, 1, "/movie.mp4", 200),
        status(false, 2, "", 0),
        status(false, 2, "/movie.mp4", 0),
        status(false, 2, "movie.mp4", 200),
        status(false, 2, "/folder/../movie.mp4", 200),
        status(false, 2, "/movie.png", 200),
    ] {
        assert!(matches!(
            received(response, false, [1; 16], 60),
            Err(Issue::Unconfirmed)
        ));
    }
    let accepted = received(
        status(false, 2, "/recordings/movie.mp4", 4200),
        false,
        [1; 16],
        60,
    );
    assert!(
        matches!(accepted, Ok((Review::Shell { active: false, .. }, Event::Saved(result))) if result.file_size_bytes == 4200)
    );
}

#[tokio::test]
async fn a_missing_socket_is_distinct_from_an_incompatible_or_broken_peer() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    assert_eq!(probe(&socket, &owner()).await, Review::Offline);
    let listener = UnixListener::bind(&socket).unwrap();
    let control = owner();
    let (result, request) = tokio::join!(
        probe(&socket, &control),
        reply(
            &listener,
            DaemonResponse::Ack {
                message: "old daemon".into()
            }
        )
    );
    assert_eq!(request, DaemonRequest::GetScreenRecording);
    assert_eq!(result, Review::Unknown);
    let other = dir.join("link");
    std::os::unix::fs::symlink(dir.join("missing"), &other).unwrap();
    assert_eq!(probe(&other, &control).await, Review::Unknown);
}

#[tokio::test]
async fn a_stale_display_is_refreshed_without_toggling_or_starting_another_owner() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    let listener = UnixListener::bind(&socket).unwrap();
    let past = Review::Shell {
        active: true,
        revision: [1; 16],
    };
    let mut draft = unreviewed();
    let (result, request) = tokio::join!(
        act(socket, owner(), past, &mut draft, None),
        reply(&listener, status(true, 2, "", 0))
    );
    assert_eq!(request, DaemonRequest::GetScreenRecording);
    assert_eq!(
        result.0,
        Review::Shell {
            active: true,
            revision: [2; 16]
        }
    );
    assert!(matches!(result.1, Event::Failed(Issue::Changed)));
    assert!(
        timeout(Duration::from_millis(40), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn timed_out_start_is_issued_once_and_never_replayed_as_a_toggle() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    let listener = UnixListener::bind(&socket).unwrap();
    let peer = async {
        let (mut stream, _) = timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let (request, _): (RpcRequestEnvelope, _) = read_frame(&mut stream).await.unwrap().unwrap();
        assert_eq!(
            request.request,
            DaemonRequest::SetScreenRecording {
                active: true,
                revision: [1; 16],
                settings: Some([7; 32])
            }
        );
        assert!(
            timeout(Duration::from_millis(420), listener.accept())
                .await
                .is_err()
        );
    };
    let (result, _) = tokio::join!(
        remote(
            &socket,
            [1; 16],
            Some([7; 32]),
            60,
            Duration::from_millis(200)
        ),
        peer
    );
    assert!(matches!(result, Err(Issue::Timeout)));
}

#[tokio::test]
async fn stop_uses_the_displayed_token_and_never_requires_settings() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    let listener = UnixListener::bind(&socket).unwrap();
    let displayed = Review::Shell {
        active: true,
        revision: [9; 16],
    };
    let mut draft = unreviewed();
    let (result, _) = tokio::join!(act(socket, owner(), displayed, &mut draft, None), async {
        assert_eq!(
            reply(&listener, status(true, 9, "", 0)).await,
            DaemonRequest::GetScreenRecording
        );
        assert_eq!(
            reply(&listener, status(false, 10, "/movie.mp4", 123)).await,
            DaemonRequest::SetScreenRecording {
                active: false,
                revision: [9; 16],
                settings: None
            }
        );
    });
    assert!(matches!(result.1, Event::Saved(saved) if saved.file_size_bytes == 123));
}

#[tokio::test]
async fn a_failed_chooser_leaves_only_the_reviewed_save_and_its_undo() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    let listener = UnixListener::bind(&socket).unwrap();
    let document = RecordingDocument::open_in(&dir.join("niridesk")).unwrap();
    let mut config = document.values().clone();
    config.target = niridesk_sys::RecordTarget::FocusedWindow;
    let draft = Selection {
        config: config.clone(),
        document: Some(document),
    };
    let displayed = Review::Shell {
        active: false,
        revision: [9; 16],
    };
    let (_tx, shutdown) = tokio::sync::watch::channel(false);
    let ((review, event, receipt), sent) = tokio::join!(
        control(socket, owner(), displayed.clone(), draft, None, shutdown),
        async {
            assert_eq!(
                reply(&listener, status(false, 9, "", 0)).await,
                DaemonRequest::GetScreenRecording
            );
            let change = reply(
                &listener,
                DaemonResponse::Error {
                    code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
                    message: "recording_cancelled".into(),
                },
            )
            .await;
            assert_eq!(
                reply(&listener, status(false, 9, "", 0)).await,
                DaemonRequest::GetScreenRecording
            );
            change
        }
    );
    assert_eq!(review, displayed);
    assert!(matches!(event, Event::Failed(Issue::Cancelled)));
    let receipt = receipt.unwrap();
    assert_eq!(receipt.values(), &config);
    assert_eq!(
        sent,
        DaemonRequest::SetScreenRecording {
            active: true,
            revision: [9; 16],
            settings: Some(receipt.start_revision().unwrap()),
        }
    );
    assert!(!receipt.undo().unwrap().exists());
}

#[tokio::test]
async fn concurrent_edits_block_both_publication_and_a_start_request() {
    let dir = SocketWorkspace::new().unwrap();
    let socket = dir.join("rec");
    let listener = UnixListener::bind(&socket).unwrap();
    let root = dir.join("niridesk");
    let document = RecordingDocument::open_in(&root).unwrap();
    let config = document.values().clone();
    let mut manual = config.clone();
    manual.include_microphone = true;
    document.save(&manual).unwrap();
    let displayed = Review::Shell {
        active: false,
        revision: [2; 16],
    };
    let (_tx, shutdown) = tokio::sync::watch::channel(false);
    let ((review, event, updated), _) = tokio::join!(
        control(
            socket,
            owner(),
            displayed.clone(),
            Selection {
                config,
                document: Some(document)
            },
            None,
            shutdown
        ),
        async {
            for _ in 0..2 {
                assert_eq!(
                    reply(&listener, status(false, 2, "", 0)).await,
                    DaemonRequest::GetScreenRecording
                );
            }
        }
    );
    assert_eq!(review, displayed);
    assert!(matches!(event, Event::Failed(Issue::Settings)));
    assert!(updated.is_none());
    assert_eq!(RecordingDocument::open_in(&root).unwrap().values(), &manual);
}
