//! Load rail-layout.json on a worker, binding Studio's receipt to its exact
//! snapshot. Legacy reloads take the same path without a revision constraint.
//! A bad or superseded read leaves both visible modules and old probes alive.
//! The reply certifies Shell acceptance, not the presentation of a Stage frame.

use super::{DaemonRequest, DaemonResponse, Rc, RefCell, ShellCoordinator, oneshot};
use crate::state::BackendCommand;
use niridesk_ipc::ErrorCode;
use niridesk_sys::{RailLayoutConfig, RailLayoutDocument};
use std::{path::Path, time::Duration};

pub(super) fn unavailable() -> DaemonResponse {
    DaemonResponse::Error {
        code: ErrorCode::SubsystemUnavailable,
        message: "rail_layout_unavailable".into(),
    }
}

struct Reviewed {
    layout: RailLayoutConfig,
    revision: [u8; 32],
}

fn inspect(root: &Path, expected: Option<[u8; 32]>) -> Result<Reviewed, DaemonResponse> {
    let document = RailLayoutDocument::open_in(root).map_err(|_| unavailable())?;
    let revision = document.revision();
    if expected.is_some_and(|id| id != revision) || document.check_current().is_err() {
        return Err(DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: "rail_layout_changed".into(),
        });
    }
    Ok(Reviewed {
        layout: document.value().clone(),
        revision,
    })
}

fn accept(
    coordinator: &mut ShellCoordinator,
    serial: u64,
    reviewed: Reviewed,
    legacy: bool,
) -> DaemonResponse {
    if coordinator.model.ephemeral || coordinator.model.rail_layout_requested != serial {
        return unavailable();
    }
    if coordinator.model.rail_layout != reviewed.layout {
        // A clock or order edit must not restart unrelated hardware probes.
        if coordinator.model.rail_layout.capsules != reviewed.layout.capsules {
            let command =
                BackendCommand::ReloadRailLayout(serial, Box::new(reviewed.layout.clone()));
            if coordinator.backend.cmd_tx.send(command).is_err() {
                return unavailable();
            }
            // Late events from the previous worker already in the UI queue
            // must not restore a disabled capsule.
            coordinator.model.rail_layout_applied = serial;
            coordinator.model.evaluated_rail_capsules.clear();
        }
        if coordinator.model.rail_layout.show_tray != reviewed.layout.show_tray {
            coordinator.model.renew_stage_tray();
        }
        coordinator.model.rail_layout = reviewed.layout;
        coordinator.rail.sync_from_model(&coordinator.model);
        coordinator.sync_stage_rail_if_changed();
    }
    if legacy {
        DaemonResponse::Ack {
            message: "rail layout reloaded".into(),
        }
    } else {
        DaemonResponse::RailLayoutLoaded {
            revision: reviewed.revision,
        }
    }
}

pub(super) fn defer(
    rc: &Rc<RefCell<ShellCoordinator>>,
    request: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    let expected = match request {
        DaemonRequest::ReloadRailLayout if !rc.borrow().model.ephemeral => None,
        DaemonRequest::ReloadRailLayoutReviewed { revision } => Some(*revision),
        _ => return false,
    };
    let Some(tx) = reply.take() else { return false };
    if tx.is_closed() {
        return true;
    }
    let mut guard = rc.borrow_mut();
    let Some(runtime) = guard
        .backend
        .launch_runtime
        .clone()
        .filter(|_| !guard.model.ephemeral)
    else {
        let _ = tx.send(unavailable());
        return true;
    };
    let Some(serial) = guard.model.rail_layout_requested.checked_add(1) else {
        let _ = tx.send(unavailable());
        return true;
    };
    guard.model.rail_layout_requested = serial;
    drop(guard);
    let read = runtime.spawn_blocking(move || inspect(&niridesk_sys::state_root_dir(), expected));
    let weak = Rc::downgrade(rc);
    glib::MainContext::default().spawn_local(async move {
        let loaded = glib::future_with_timeout(Duration::from_secs(2), read).await;
        if tx.is_closed() {
            return;
        }
        let response = match (weak.upgrade(), loaded) {
            (Some(main), Ok(Ok(Ok(reviewed)))) => {
                accept(&mut main.borrow_mut(), serial, reviewed, expected.is_none())
            }
            (_, Ok(Ok(Err(error)))) => error,
            _ => unavailable(),
        };
        let _ = tx.send(response);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::fs_safe::sockets::SocketWorkspace;
    #[test]
    fn passive_legacy_and_reviewed_reload_reject_corruption_or_a_different_revision() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join("rail-layout.json");
        let first = inspect(&root, None).unwrap();
        assert!(!path.exists());
        assert!(inspect(&root, Some(first.revision)).is_ok());
        std::fs::write(&path, r#"{"show_media_capsule":false}"#).unwrap();
        assert!(matches!(
            inspect(&root, Some(first.revision)),
            Err(DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                ..
            })
        ));
        assert!(!inspect(&root, None).unwrap().layout.show_media_capsule);
        std::fs::write(&path, "{").unwrap();
        assert!(inspect(&root, None).is_err());
        assert!(inspect(&root, Some(first.revision)).is_err());
    }
}
