//! Correlate a recording request with the single controller in the backend.
//! A disconnected request still in the queue is discarded. Once a stop
//! begins, it must finish independently even if the UI or socket disappears.

use super::{DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot};
use crate::state::BackendCommand;
use std::time::Duration;

pub(super) fn unconfirmed() -> DaemonResponse {
    DaemonResponse::Error {
        code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
        message: "recording_unconfirmed".into(),
    }
}

pub(super) fn defer(
    rc: &Rc<RefCell<ShellCoordinator>>,
    call: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    if !matches!(
        call,
        DaemonRequest::ScreenRecordToggle
            | DaemonRequest::GetScreenRecording
            | DaemonRequest::SetScreenRecording { .. }
    ) {
        return false;
    }
    let Some(mut client) = reply.take() else {
        return false;
    };
    if client.is_closed() {
        return true;
    }
    let (worker, result) = oneshot::channel();
    let command = BackendCommand::RecordingCall {
        request: Box::new(call.clone()),
        reply: worker,
    };
    if rc.borrow().backend.cmd_tx.send(command).is_err() {
        let _ = client.send(unconfirmed());
        return true;
    }
    // Activation can include a user choosing a window. Leave that deadline
    // inside the client's 102s budget. A stop needs no user input.
    let limit = if matches!(
        call,
        DaemonRequest::SetScreenRecording { active: true, .. } | DaemonRequest::ScreenRecordToggle
    ) {
        Duration::from_secs(99)
    } else {
        Duration::from_secs(26)
    };
    glib::MainContext::default().spawn_local(async move {
        let response = tokio::select! {
            _ = client.closed() => return,
            response = glib::future_with_timeout(limit, result) =>
                response.ok().and_then(Result::ok).unwrap_or_else(unconfirmed),
        };
        let _ = client.send(response);
    });
    true
}
