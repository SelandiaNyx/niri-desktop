//! Actor-level tests run the real dispatch code in ephemeral mode. No
//! compositor, preferences, media process or wall clock is involved.

use super::*;

async fn call(owner: &ScreenRecorderState, request: DaemonRequest) -> DaemonResponse {
    let (tx, rx) = oneshot::channel();
    owner.dispatch(request, Some(tx));
    rx.await.unwrap()
}

async fn state(owner: &ScreenRecorderState, expected: bool) -> [u8; 16] {
    let read = call(owner, DaemonRequest::GetScreenRecording).await;
    let DaemonResponse::ScreenRecording {
        active,
        revision,
        output_path,
        file_size_bytes,
        ..
    } = read
    else {
        panic!("missing status")
    };
    assert_eq!(active, expected);
    assert!(output_path.is_empty());
    assert_eq!(file_size_bytes, 0);
    revision
}

fn set(active: bool, revision: [u8; 16]) -> DaemonRequest {
    DaemonRequest::SetScreenRecording {
        active,
        revision,
        settings: active.then_some([7; 32]),
    }
}

fn owner() -> ScreenRecorderState {
    ScreenRecorderState::new(true, mpsc::unbounded_channel().0)
}

#[tokio::test]
async fn old_stop_cannot_terminate_a_new_recording_or_survive_a_restart() {
    let rec = owner();
    let initial = state(&rec, false).await;
    let start = set(true, initial);
    assert!(matches!(
        call(&rec, start.clone()).await,
        DaemonResponse::ScreenRecording { active: true, .. }
    ));
    let first = state(&rec, true).await;
    assert_ne!(first, initial);
    assert!(matches!(
        call(&rec, start).await,
        DaemonResponse::Error { .. }
    ));
    let old_stop = set(false, first);
    assert!(matches!(call(&rec, old_stop.clone()).await,
        DaemonResponse::ScreenRecording { active: false, file_size_bytes: 0, output_path, .. } if output_path.is_empty()));
    let idle = state(&rec, false).await;
    assert_ne!(idle, first);
    assert!(matches!(
        call(&rec, DaemonRequest::ScreenRecordToggle).await,
        DaemonResponse::Ack { .. }
    ));
    let now = state(&rec, true).await;
    assert_ne!(now, first);
    assert!(matches!(
        call(&rec, old_stop.clone()).await,
        DaemonResponse::Error { .. }
    ));
    assert_eq!(state(&rec, true).await, now);
    assert!(matches!(
        call(&owner(), old_stop).await,
        DaemonResponse::Error { .. }
    ));
}

#[tokio::test]
async fn busy_dropped_and_invalid_commands_do_not_queue_or_consume_the_review() {
    let rec = owner();
    let initial = state(&rec, false).await;
    let (tx, rx) = oneshot::channel();
    drop(rx);
    rec.dispatch(set(true, initial), Some(tx));
    let held = rec.session.lock().await;
    assert!(
        matches!(call(&rec, set(true, initial)).await, DaemonResponse::Error { message, .. } if message == "recording_busy")
    );
    drop(held);
    let invalid = DaemonRequest::SetScreenRecording {
        active: true,
        revision: initial,
        settings: None,
    };
    assert!(matches!(
        call(&rec, invalid).await,
        DaemonResponse::Error { .. }
    ));
    assert_eq!(state(&rec, false).await, initial);
    assert!(matches!(
        call(&rec, set(false, initial)).await,
        DaemonResponse::ScreenRecording { active: false, .. }
    ));
    assert_eq!(state(&rec, false).await, initial);
}

#[tokio::test]
async fn a_lost_live_helper_invalidates_stop_before_a_shortcut_can_restart_it() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let rec = ScreenRecorderState::new(false, tx);
    let prior = state(&rec, false).await;
    // An active notification exists, but the controller has no child.
    rec.session.lock().await.active = true;
    assert!(matches!(
        call(&rec, DaemonRequest::ScreenRecordToggle).await,
        DaemonResponse::Error { .. }
    ));
    assert_ne!(prior, state(&rec, false).await);
    assert!(matches!(
        rx.try_recv(),
        Ok(UiEvent::ScreenRecordingChanged {
            active: false,
            error: Some(_),
            finished: None,
            ..
        })
    ));
    assert!(!rec.begin_shutdown());
    rec.shutdown().await;
}

#[tokio::test]
async fn cancel_needs_the_pending_idle_revision_and_cannot_affect_another_session() {
    let rec = owner();
    let held = rec.session.lock().await;
    let (cancel, mut rx) = oneshot::channel();
    *rec.pending.lock().await = Some(Pending {
        revision: [1; 16],
        cancel,
    });
    assert!(matches!(
        call(&rec, set(false, [2; 16])).await,
        DaemonResponse::Error { .. }
    ));
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        call(&rec, set(false, [1; 16])).await,
        DaemonResponse::Ack { .. }
    ));
    rx.await.unwrap();
    assert!(matches!(
        call(&rec, set(false, [1; 16])).await,
        DaemonResponse::Error { .. }
    ));
    drop(held);
}
