//! Clock timezone, workspace rename, and overview toggle handlers
//! for `daemon::ipc_dispatch::request_handlers`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{DaemonResponse, ErrorCode};

use super::validate_workspace_name;
use crate::daemon::ShellCoordinator;
use crate::daemon::ui_events::handle_ui_event;
use crate::daemon::theme_engine::preferences::{LanguageTask, Reply};
use crate::state::UiEvent;

pub(super) fn queue_timezone(
    rc: &Rc<RefCell<ShellCoordinator>>,
    sync_with_system: bool,
    timezone: Option<String>,
    reply: Reply,
) {
    rc.borrow_mut().queue_language(LanguageTask::Clock { sync_with_system, timezone }, reply);
}

/// In-process mode transitions have no RPC sender. The common "follow
/// system" refresh is a pure synchronous redraw when already selected.
pub(super) fn handle_set_clock_timezone(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sync_with_system: bool,
    timezone: Option<String>,
) -> DaemonResponse {
    if sync_with_system && rc_coord.borrow().model.snapshot.clock_sync_system_tz {
        return rc_coord.borrow_mut().refresh_clock_zone();
    }
    queue_timezone(rc_coord, sync_with_system, timezone, Reply::default());
    DaemonResponse::Ack { message: "clock update queued".into() }
}

pub(super) fn handle_workspace_rename(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    name: String,
    workspace: Option<String>,
) -> DaemonResponse {
    let trimmed = match validate_workspace_name(&name) {
        Ok(v) => v,
        Err(message) => {
            return DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: message.to_string(),
            };
        }
    };
    handle_ui_event(
        rc_coord,
        UiEvent::WorkspaceRename {
            name: trimmed.clone(),
            workspace,
        },
    );
    DaemonResponse::Ack {
        message: format!("workspace_renamed={trimmed}"),
    }
}

pub(super) fn handle_toggle_overview(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::ToggleOverview);
    let open = !rc_coord.borrow().model.niri.overview_open;
    DaemonResponse::Ack {
        message: format!("overview_open={open}"),
    }
}
