//! Route the exact saved placement to the serialized Stage worker. An
//! ephemeral preview has no authority to read or apply desktop preferences.
//! Only the reply channel crosses threads, never the GTK coordinator.

use super::{DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot};
use crate::state::BackendCommand;
use niridesk_ipc::protocol::RailPlacementStatus;

pub(super) fn inactive() -> DaemonResponse {
    DaemonResponse::RailPlacement(RailPlacementStatus::Inactive)
}

pub(super) fn defer(
    rc: &Rc<RefCell<ShellCoordinator>>,
    request: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    let DaemonRequest::RailPlacement { revision, apply } = request else {
        return false;
    };
    let Some(tx) = reply.take() else { return false };
    let guard = rc.borrow();
    if guard.model.ephemeral {
        let _ = tx.send(inactive());
    } else if let Err(error) = guard.backend.cmd_tx.send(BackendCommand::RailPlacement {
        revision: *revision,
        apply: *apply,
        reply: tx,
    }) && let BackendCommand::RailPlacement { reply, .. } = error.0
    {
        let _ = reply.send(DaemonResponse::RailPlacement(
            RailPlacementStatus::Unconfirmed,
        ));
    }
    true
}
