//! Correlate each wallpaper IPC call with the worker handling that selection.
//! Only the worker can distinguish an accepted renderer from a missing file
//! or rejected video. Neither GTK nor the socket task performs media I/O.

use super::{
    DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot,
    validate_wallpaper_ipc_path,
};
use crate::state::{BackendCommand, WallpaperChoice};
use niridesk_ipc::{ErrorCode, WallpaperResult};
use std::time::Duration;

pub(super) fn unconfirmed() -> DaemonResponse {
    WallpaperResult::Unconfirmed.response()
}

pub(super) fn defer(
    rc: &Rc<RefCell<ShellCoordinator>>,
    call: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    if let DaemonRequest::WallpaperReviewed { revision, intent } = call {
        let Some(tx) = reply.take() else { return false };
        let guard = rc.borrow();
        if tx.is_closed() { return true; }
        if guard.model.ephemeral {
            let _ = tx.send(unconfirmed());
            return true;
        }
        if let niridesk_ipc::protocol::WallpaperIntent::Choose { path } = intent
            && !matches!(validate_wallpaper_ipc_path(path), Ok(checked) if checked == *path)
        {
            let _ = tx.send(WallpaperResult::Failed.response());
            return true;
        }
        // Forward the original sender. A cancelled transport closes it, so a
        // queued request cannot start after its caller already gave up.
        let command = BackendCommand::WallpaperReviewed {
            revision: *revision, intent: intent.clone(), reply: tx,
        };
        if let Err(error) = guard.backend.cmd_tx.send(command)
            && let BackendCommand::WallpaperReviewed { reply, .. } = error.0
        {
            let _ = reply.send(unconfirmed());
        }
        return true;
    }
    if !matches!(
        call,
        DaemonRequest::WallpaperSet { .. }
            | DaemonRequest::WallpaperCycle
            | DaemonRequest::WallpaperReloadDisplay
    ) || rc.borrow().model.ephemeral
    {
        return false;
    }
    let Some(mut tx) = reply.take() else {
        return false;
    };
    if tx.is_closed() {
        return true;
    }
    let (worker, rx) = oneshot::channel();
    let mut guard = rc.borrow_mut();
    let mut pending = None;
    let cmd = if matches!(call, DaemonRequest::WallpaperReloadDisplay) {
        BackendCommand::WallpaperReloadDisplay {
            reply: Some(worker),
        }
    } else {
        let choice = if let DaemonRequest::WallpaperSet { path } = call {
            match validate_wallpaper_ipc_path(path) {
                Ok(path) => WallpaperChoice::Path(path),
                Err(message) => {
                    let _ = tx.send(DaemonResponse::Error {
                        code: ErrorCode::InvalidArgument,
                        message: message.to_owned(),
                    });
                    return true;
                }
            }
        } else {
            guard.model.next_wallpaper_choice()
        };
        let request = guard
            .wallpaper
            .begin_request(matches!(choice, WallpaperChoice::Next { .. }));
        pending = Some(request);
        BackendCommand::WallpaperSelect {
            choice,
            request,
            reply: Some(worker),
        }
    };
    if guard.backend.cmd_tx.send(cmd).is_err() {
        if let Some(request) = pending {
            let _ = guard.wallpaper.finish_request(request);
        }
        let _ = tx.send(unconfirmed());
        return true;
    }
    drop(guard);
    // The transport deadline is five seconds. Once an action has started
    // the worker must finish the handoff, even if its caller goes away.
    // Keep no reference to the coordinator, and never replay on timeout.
    glib::MainContext::default().spawn_local(async move {
        let response = tokio::select! {
            _ = tx.closed() => return,
            result = glib::future_with_timeout(Duration::from_secs(4), rx) => match result {
            Ok(Ok(result)) => result.response(),
            Ok(Err(_)) | Err(_) => unconfirmed(),
            }
        };
        let _ = tx.send(response);
    });
    true
}
