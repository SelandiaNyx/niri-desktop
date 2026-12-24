//! Clock timezone, screencast targeting/stop, workspace rename, and overview toggle handlers
//! for `daemon::ipc_dispatch::request_handlers`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{DaemonEvent, DaemonResponse, ErrorCode};
use niridesk_sys::LanguageConfigFile;

use super::{
    MAX_IPC_LABEL_CHARS, sanitize_error_snippet, validate_cast_output_name,
    validate_workspace_name,
};
use crate::daemon::ShellCoordinator;
use crate::daemon::ui_events::handle_ui_event;
use crate::state::UiEvent;

pub(super) fn handle_set_clock_timezone(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sync_with_system: bool,
    timezone: Option<String>,
) -> DaemonResponse {
    let mut guard = rc_coord.borrow_mut();
    let clean_tz = if sync_with_system {
        None
    } else {
        let raw = timezone.as_deref().unwrap_or("").trim();
        if raw.is_empty() || !niridesk_sys::is_valid_iana_timezone(raw) {
            let safe_tz = sanitize_error_snippet(raw, MAX_IPC_LABEL_CHARS);
            return DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: format!("invalid IANA timezone: {safe_tz}"),
            };
        }
        Some(raw.to_string())
    };

    crate::state::set_clock_timezone_override(clean_tz.clone());
    guard.model.snapshot.clock_sync_system_tz = sync_with_system;
    guard.model.snapshot.clock_timezone = clean_tz.clone();

    if !guard.model.ephemeral {
        let lang_path = LanguageConfigFile::default_path();
        let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
        lang_cfg.clock_sync_system_tz = sync_with_system;
        if let Some(ref tz) = clean_tz {
            lang_cfg.clock_timezone = tz.clone();
        }
        let _ = lang_cfg.save_to(&lang_path);
    }

    guard.rail.refresh_clock();
    guard.sync_stage_rail_if_changed();
    if guard.is_notif_drawer_open() {
        guard.notif_drawer.sync_from_model(&guard.model);
    } else {
        guard.notif_drawer_dirty = true;
    }
    let _ = guard
        .event_tx
        .send(DaemonEvent::StateUpdated(Box::new(guard.model.snapshot.clone())));

    DaemonResponse::Ack {
        message: format!(
            "clock_sync_system_tz={} clock_timezone={}",
            sync_with_system,
            clean_tz.as_deref().unwrap_or("system")
        ),
    }
}

pub(super) fn handle_cast_set_window(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    id: Option<u64>,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::CastSetWindow(id));
    DaemonResponse::Ack {
        message: format!(
            "cast_window={}",
            id.map_or("focused".to_string(), |v| v.to_string())
        ),
    }
}

pub(super) fn handle_cast_set_monitor(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    output: Option<String>,
) -> DaemonResponse {
    let clean_output = match validate_cast_output_name(output) {
        Ok(o) => o,
        Err(message) => {
            return DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: message.to_string(),
            };
        }
    };
    let label = clean_output
        .clone()
        .unwrap_or_else(|| "focused".to_string());
    handle_ui_event(rc_coord, UiEvent::CastSetMonitor(clean_output));
    DaemonResponse::Ack {
        message: format!("cast_monitor={label}"),
    }
}

pub(super) fn handle_cast_stop(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    session_id: u64,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::CastStop(session_id));
    DaemonResponse::Ack {
        message: format!("cast_stopped_session={session_id}"),
    }
}

pub(super) fn handle_cast_stop_all(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    let count = rc_coord.borrow().model.niri.stoppable_session_ids().len();
    handle_ui_event(rc_coord, UiEvent::CastStopAll);
    DaemonResponse::Ack {
        message: format!("cast_stopped_all={count}"),
    }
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
