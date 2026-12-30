//! Correlate each wallpaper IPC call with the worker handling that selection.
//! Only the worker can distinguish an accepted renderer from a missing file
//! or rejected video. Neither GTK nor the socket task performs media I/O.

use super::{
    DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot,
    validate_wallpaper_ipc_path,
};
use crate::state::BackendCommand;
use niridesk_ipc::ErrorCode;
use std::time::Duration;

pub(super) fn unconfirmed() -> DaemonResponse {
    DaemonResponse::Error {
        code: ErrorCode::SubsystemUnavailable,
        message: "wallpaper_unconfirmed".into(),
    }
}

fn result(accepted: bool) -> DaemonResponse {
    if accepted {
        DaemonResponse::Ack {
            message: "wallpaper_accepted".into(),
        }
    } else {
        DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "wallpaper_rejected".into(),
        }
    }
}

pub(super) fn defer(
    rc: &Rc<RefCell<ShellCoordinator>>,
    call: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    let DaemonRequest::WallpaperSet { path } = call else {
        return false;
    };
    if rc.borrow().model.ephemeral {
        return false;
    }
    let Some(tx) = reply.take() else {
        return false;
    };
    let path = match validate_wallpaper_ipc_path(path) {
        Ok(path) => path,
        Err(message) => {
            let _ = tx.send(DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: message.to_owned(),
            });
            return true;
        }
    };
    let (worker, rx) = oneshot::channel();
    let mut guard = rc.borrow_mut();
    let request = guard.wallpaper.begin_request(false);
    if guard
        .backend
        .cmd_tx
        .send(BackendCommand::WallpaperApplyPath {
            path,
            request,
            reply: Some(worker),
        })
        .is_err()
    {
        let _ = guard.wallpaper.finish_request(request);
        let _ = tx.send(unconfirmed());
        return true;
    }
    drop(guard);
    // The transport deadline is five seconds. Once an action has started
    // the worker must finish the handoff, even if its caller goes away.
    // Keep no reference to the coordinator, and never replay on timeout.
    glib::MainContext::default().spawn_local(async move {
        let response = match glib::future_with_timeout(Duration::from_secs(4), rx).await {
            Ok(Ok(accepted)) => result(accepted),
            Ok(Err(_)) | Err(_) => unconfirmed(),
        };
        let _ = tx.send(response);
    });
    true
}
