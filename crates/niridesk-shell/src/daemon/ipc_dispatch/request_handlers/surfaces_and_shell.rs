//! Surface visibility, Studio card jump, rail style/edge, locale, DND, OSD, lock session, and
//! state snapshot handlers for `daemon::ipc_dispatch::request_handlers`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{
    DaemonResponse, DockEdge, ErrorCode, OsdPayload, PROTOCOL_VERSION, RailStyle, ShellSurface,
    StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id,
};

use super::{MAX_IPC_LABEL_CHARS, sanitize_error_snippet};
use crate::daemon::ShellCoordinator;
use crate::daemon::ui_events::handle_ui_event;
use crate::state::{PowerActionKind, UiEvent};

pub(super) fn toggle_surface_ipc(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    surface: ShellSurface,
    ns: &'static str,
    spawn_studio_process: bool,
) -> DaemonResponse {
    let visible = ShellCoordinator::set_surface_visibility(
        rc_coord,
        &surface,
        SurfaceAction::Toggle,
        spawn_studio_process,
    );
    DaemonResponse::SurfaceState {
        surface: ns.to_string(),
        visible,
    }
}

pub(super) fn handle_ping(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    let guard = rc_coord.borrow();
    DaemonResponse::Pong {
        pid: guard.model.snapshot.daemon_pid,
        protocol_version: PROTOCOL_VERSION,
        timestamp_ns: u64::try_from(guard.model.started_at.elapsed().as_nanos()).unwrap_or(0),
    }
}

pub(super) fn handle_surface(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    surface: ShellSurface,
    action: SurfaceAction,
) -> DaemonResponse {
    let ns = surface.namespace().to_string();
    let visible = ShellCoordinator::set_surface_visibility(rc_coord, &surface, action, true);
    DaemonResponse::SurfaceState {
        surface: ns,
        visible,
    }
}

pub(super) fn handle_open_studio_card(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    tab: StudioTab,
    card_id: String,
) -> DaemonResponse {
    if !is_valid_studio_card_id(&card_id) {
        let safe_id = sanitize_error_snippet(&card_id, MAX_IPC_LABEL_CHARS);
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: format!(
                "invalid Studio card_id '{safe_id}' (expected ^[a-z0-9_-]{{1,64}}$)"
            ),
        }
    } else {
        let visible = ShellCoordinator::open_studio_card(rc_coord, tab, card_id, true);
        DaemonResponse::SurfaceState {
            surface: "niridesk-studio".to_string(),
            visible,
        }
    }
}

pub(super) fn handle_dnd_toggle(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::ToggleDnd);
    let dnd = rc_coord.borrow().model.snapshot.dnd_enabled;
    DaemonResponse::Ack {
        message: format!("dnd={dnd}"),
    }
}

pub(super) fn handle_osd(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    payload: OsdPayload,
) -> DaemonResponse {
    let _ = ShellCoordinator::set_surface_visibility(
        rc_coord,
        &ShellSurface::Osd(payload),
        SurfaceAction::Open,
        false,
    );
    DaemonResponse::SurfaceState {
        surface: "niridesk-osd".to_string(),
        visible: true,
    }
}

pub(super) fn handle_bar_toggle(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::BarToggle);
    let visible = rc_coord.borrow().model.snapshot.rail_visible;
    DaemonResponse::BarState { visible }
}

pub(super) fn handle_set_dock_edge(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    edge: DockEdge,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetDockEdge(edge));
    DaemonResponse::Ack {
        message: format!("rail_edge={}", edge.as_slug()),
    }
}

pub(super) fn handle_set_rail_style(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    style: RailStyle,
    show_telemetry: Option<bool>,
) -> DaemonResponse {
    handle_ui_event(
        rc_coord,
        UiEvent::SetRailStyle {
            style,
            show_telemetry,
        },
    );
    let show = rc_coord.borrow().model.snapshot.rail_show_telemetry;
    DaemonResponse::Ack {
        message: format!("rail_style={} telemetry={show}", style.as_slug()),
    }
}

pub(super) fn handle_set_locale(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    locale: UiLocale,
) -> DaemonResponse {
    handle_ui_event(rc_coord, UiEvent::SetLocale(locale));
    DaemonResponse::Ack {
        message: format!("locale={}", locale.as_code()),
    }
}

pub(super) fn handle_lock_session(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    for s in [
        ShellSurface::Launcher,
        ShellSurface::QuickDeck,
        ShellSurface::AiDrawer,
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        let _ = ShellCoordinator::set_surface_visibility(rc_coord, &s, SurfaceAction::Close, false);
    }
    handle_ui_event(rc_coord, UiEvent::ExecutePowerAction(PowerActionKind::Lock));
    DaemonResponse::Ack {
        message: "session lock dispatched".to_string(),
    }
}

pub(super) fn handle_get_state_snapshot(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
) -> DaemonResponse {
    let mut guard = rc_coord.borrow_mut();
    if guard.model.brightness_available {
        guard.model.snapshot.brightness_percent = guard.backend.brightness.get_percent();
    }
    guard.sync_snapshot_surfaces();
    DaemonResponse::StateSnapshot(Box::new(guard.model.snapshot.clone()))
}

pub(super) fn handle_launcher_windows(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    let visible = ShellCoordinator::set_surface_visibility(
        rc_coord,
        &ShellSurface::Launcher,
        SurfaceAction::Open,
        false,
    );
    if visible {
        let guard = rc_coord.borrow();
        guard.omniray.open_windows_mode(&guard.model);
    }
    DaemonResponse::SurfaceState {
        surface: "niridesk-omniray".to_string(),
        visible,
    }
}

pub(super) fn handle_launcher_commands(rc_coord: &Rc<RefCell<ShellCoordinator>>) -> DaemonResponse {
    let visible = ShellCoordinator::set_surface_visibility(
        rc_coord,
        &ShellSurface::Launcher,
        SurfaceAction::Open,
        false,
    );
    if visible {
        let guard = rc_coord.borrow();
        guard.omniray.open_command_palette_mode(&guard.model);
    }
    DaemonResponse::SurfaceState {
        surface: "niridesk-omniray".to_string(),
        visible,
    }
}
