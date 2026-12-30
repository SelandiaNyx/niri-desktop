//! SQLite calendar reminder CRUD, Stage rail hover tooltip pill updates, and native SNI
//! system tray / DBusMenu forwarding for `daemon::ui_events::system_and_tray`.
//!
//! ## What This File Owns
//! - Calendar reminder creation, completion toggle, deletion, and drawer refresh.
//! - Zero-focus hover tooltip synchronization for `niridesk-stage --role full`.
//! - SNI tray icon actions, item snapshot dirty-flagging, and DBusMenu presentation.
//!
//! ## What This File Does NOT Own
//! - Radio/perf/theme events (`radio_and_modes`), power/Polkit (`power_and_polkit`), or
//!   DBusMenu protocol parsing (`niridesk-sys` / backend worker).
//!
//! ## Concurrency & Safety Invariants
//! - `RefCell` borrows on `rc_coord` are dropped before `schedule_coalesced_ui_flush` and
//!   `ShellCoordinator::schedule_deferred_unmap` so sibling surface teardowns never re-enter
//!   an active borrow.

use std::cell::RefCell;
use std::rc::Rc;

use crate::daemon::ShellCoordinator;
use crate::daemon::surfaces_lifecycle::schedule_coalesced_ui_flush;
use crate::state::{BackendCommand, TrayDestination, UiEvent};

pub(super) fn clamp_tray_item_count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn calendar_write(
    rc: &Rc<RefCell<ShellCoordinator>>, adding: bool,
    run: impl FnOnce(&niridesk_sys::StateStore) -> bool + Send + 'static,
) {
    let guard = rc.borrow();
    if !guard.model.store.port.submit(4096, move |worker| run(&worker.db), move |coord, saved| {
        let guard = coord.borrow();
        if adding {
            guard.notif_drawer.finish_reminder_add(saved);
        }
        if !saved {
            guard.storage_warning("无法保存日程提醒。", "Could not save the reminder.");
        }
        guard.notif_drawer.sync_calendar_only(&guard.model);
    }) {
        if adding {
            guard.notif_drawer.finish_reminder_add(false);
        }
        guard.storage_busy();
    }
}

pub(super) fn handle_tray_or_calendar_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        // SQLite Calendar Reminders CRUD
        UiEvent::AddCalendarReminder {
            date_ymd,
            time_hhmm,
            title,
        } => {
            let now_ms = crate::state::now_epoch_ms();
            calendar_write(rc_coord, true, move |db| {
                db.add_calendar_reminder(&date_ymd, time_hhmm.as_deref(), &title, now_ms).is_ok()
            });
        }
        UiEvent::ToggleCalendarReminder(id) => {
            calendar_write(rc_coord, false, move |db| matches!(db.toggle_calendar_reminder_done(id), Ok(Some(_))));
        }
        UiEvent::DeleteCalendarReminder(id) => {
            calendar_write(rc_coord, false, move |db| matches!(db.delete_calendar_reminder(id), Ok(true)));
        }
        UiEvent::RefreshCalendarReminders => {
            let guard = rc_coord.borrow();
            guard.notif_drawer.sync_calendar_only(&guard.model);
        }

        // Zero-focus click-through hover tooltip pill for `niridesk-stage --role full`
        UiEvent::StageRailHoverChanged {
            target,
            anchor_x,
            anchor_y,
        } => {
            let guard = rc_coord.borrow();
            let suppress = !guard.open_interactive.is_empty();
            guard.rail_tooltip.handle_hover(
                &guard.model,
                target.as_deref(),
                anchor_x,
                anchor_y,
                suppress,
            );
        }

        // Native SNI System Tray & DBusMenu forwarding
        UiEvent::TrayActivate { registered_id, x, y } => {
            let guard = rc_coord.borrow();
            if let Some(target) = TrayDestination::lookup(&guard.model, &registered_id) {
                guard.rail.retire_active_popover();
                guard.backend.send(BackendCommand::TrayActivate { target, x, y });
            }
        }
        UiEvent::TraySecondaryActivate { registered_id, x, y } => {
            let guard = rc_coord.borrow();
            if let Some(target) = TrayDestination::lookup(&guard.model, &registered_id) {
                guard.rail.retire_active_popover();
                guard.backend.send(BackendCommand::TraySecondaryActivate { target, x, y });
            }
        }
        UiEvent::TrayContextMenu { registered_id, x, y } => {
            let guard = rc_coord.borrow();
            if let Some(request) = guard.rail.begin_tray_request(
                &guard.model, &registered_id, None, (x, y),
            ) {
                guard.backend.send(BackendCommand::TrayContextMenu { request });
            }
        }
        UiEvent::TrayScroll { registered_id, delta, orientation } => {
            let guard = rc_coord.borrow();
            if let Some(target) = TrayDestination::lookup(&guard.model, &registered_id) {
                guard.backend.send(BackendCommand::TrayScroll { target, delta, orientation });
            }
        }
        UiEvent::TrayFetchMenu { registered_id, menu_path, x, y } => {
            let guard = rc_coord.borrow();
            if let Some(request) = guard.rail.begin_tray_request(
                &guard.model, &registered_id, Some(menu_path), (x, y),
            ) {
                guard.backend.send(BackendCommand::TrayFetchMenu { request });
            }
        }
        UiEvent::TrayMenuClick { request, item_id } => {
            let guard = rc_coord.borrow();
            if guard.rail.accept_tray_click(&guard.model, &request) {
                guard.backend.send(BackendCommand::TrayMenuClick { request, item_id });
            }
        }
        UiEvent::TrayItemsUpdated(publication) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.snapshot.tray_item_count = clamp_tray_item_count(publication.items.len());
                guard.model.publish_tray(publication);
                guard.rail.reconcile_tray_request(&guard.model);
                guard.rail_tray_dirty = true;
                guard.stage_rail_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::TrayMenuFetched { request, root } => {
            let sibling_unmaps = {
                let mut guard = rc_coord.borrow_mut();
                if !guard.rail.accept_tray_reply(&guard.model, &request) {
                    return;
                }
                let Some(root) = root else {
                    // Qt, Electron and Wine may only implement native ContextMenu. A failed
                    // GetLayout does not authorize it until the UI rechecks the same request.
                    guard.rail.authorize_tray_fallback(&request);
                    guard.backend.send(BackendCommand::TrayContextMenu { request });
                    return;
                };
                guard.rail_tooltip.hide_immediately();
                let unmaps = if !guard.open_interactive.is_empty() {
                    let u = guard.close_sibling_overlays("niridesk-tray-menu");
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    u
                } else {
                    Vec::new()
                };
                guard.rail.present_tray_menu(&request, &root, guard.model.locale());
                unmaps
            };
            for (key, seq, win) in sibling_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, key, seq, win);
            }
        }
        _ => {}
    }
}
