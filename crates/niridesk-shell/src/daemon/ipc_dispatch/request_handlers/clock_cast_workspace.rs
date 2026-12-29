//! Clock timezone, screencast targeting/stop, workspace rename, and overview toggle handlers
//! for `daemon::ipc_dispatch::request_handlers`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{DaemonEvent, DaemonResponse, ErrorCode};
use niridesk_sys::LanguageConfigFile;

use super::{validate_cast_output_name, validate_workspace_name};
use crate::daemon::ShellCoordinator;
use crate::daemon::ui_events::handle_ui_event;
use crate::daemon::theme_engine::preferences::{Edits, Reply};
use crate::state::{ClockZone, UiEvent};

pub(super) fn queue_timezone(
    rc: &Rc<RefCell<ShellCoordinator>>,
    sync_with_system: bool,
    timezone: Option<String>,
    reply: Reply,
) {
    let guard = rc.borrow();
    let token = guard.preferences.clock.advance();
    guard.preferences.reload.advance();
    let previous = guard.model.snapshot.clock_timezone.clone();
    let ephemeral = guard.model.ephemeral;
    // This disk access includes IANA zoneinfo validation, not only the JSON
    // read. Build the complete immutable GTimeZone off the GTK thread.
    let _ = guard.model.store.port.submit(256 * 1024, move |_| {
        let zone = if sync_with_system {
            Some(ClockZone::system())
        } else {
            timezone.as_deref().and_then(ClockZone::custom)
        };
        let inactive = if !ephemeral && !sync_with_system && previous.is_none() {
            LanguageConfigFile::load_from(&LanguageConfigFile::default_path()).clock_timezone
        } else {
            previous.unwrap_or_default()
        };
        (zone, inactive)
    }, move |coord, (zone, inactive)| {
        let mut guard = coord.borrow_mut();
        if !guard.preferences.clock.current(token) || ephemeral != guard.model.ephemeral {
            reply.rejected();
            return;
        }
        let Some(zone) = zone else {
            reply.finish(DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message: "invalid IANA timezone".into(),
            });
            return;
        };
        let mut edits = Edits::language();
        let sync = zone.selected.is_none();
        edits.set("clock_sync_system_tz", guard.model.snapshot.clock_sync_system_tz, sync);
        if let Some(tz) = &zone.selected {
            edits.set("clock_timezone", &inactive, tz);
        }
        guard.preferences.system_clock.advance();
        guard.model.snapshot.clock_sync_system_tz = sync;
        guard.model.snapshot.clock_timezone = zone.selected.clone();
        zone.install();
        guard.persist_preferences(edits);
        reply.finish(refresh_clock(&mut guard));
    });
}

fn refresh_clock(guard: &mut ShellCoordinator) -> DaemonResponse {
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
            guard.model.snapshot.clock_sync_system_tz,
            guard.model.snapshot.clock_timezone.as_deref().unwrap_or("system")
        ),
    }
}

/// In-process mode transitions have no RPC sender. The common "follow
/// system" refresh is a pure synchronous redraw when already selected.
pub(super) fn handle_set_clock_timezone(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sync_with_system: bool,
    timezone: Option<String>,
) -> DaemonResponse {
    if sync_with_system && rc_coord.borrow().model.snapshot.clock_sync_system_tz {
        return refresh_clock(&mut rc_coord.borrow_mut());
    }
    queue_timezone(rc_coord, sync_with_system, timezone, Reply::default());
    DaemonResponse::Ack { message: "clock update queued".into() }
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
