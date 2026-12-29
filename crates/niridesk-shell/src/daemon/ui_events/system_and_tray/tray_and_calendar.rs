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
use crate::state::{BackendCommand, UiEvent};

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
        UiEvent::TrayActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TraySecondaryActivate {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TraySecondaryActivate {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayContextMenu {
            registered_id,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayContextMenu {
                    registered_id,
                    x,
                    y,
                });
        }
        UiEvent::TrayScroll {
            registered_id,
            delta,
            orientation,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::TrayScroll {
                registered_id,
                delta,
                orientation,
            });
        }
        UiEvent::TrayFetchMenu {
            registered_id,
            menu_path,
            x,
            y,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayFetchMenu {
                    registered_id,
                    menu_path,
                    x,
                    y,
                });
        }
        UiEvent::TrayMenuClick {
            registered_id,
            menu_path,
            item_id,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::TrayMenuClick {
                    registered_id,
                    menu_path,
                    item_id,
                });
        }
        UiEvent::TrayItemsUpdated(items) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.snapshot.tray_item_count = clamp_tray_item_count(items.len());
                guard.model.tray_items = items;
                guard.rail_tray_dirty = true;
                guard.stage_rail_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::TrayMenuFetched {
            registered_id,
            menu_path,
            root,
        } => {
            let sibling_unmaps = {
                let mut guard = rc_coord.borrow_mut();
                guard.rail_tooltip.hide_immediately();
                let unmaps = if !guard.open_interactive.is_empty() {
                    let u = guard.close_sibling_overlays("niridesk-tray-menu");
                    guard.sync_snapshot_surfaces();
                    guard.sync_compositor_blur_all();
                    u
                } else {
                    Vec::new()
                };
                guard.rail.present_tray_menu(
                    &registered_id,
                    &menu_path,
                    &root,
                    guard.model.locale(),
                    guard.last_stage_tray_anchor,
                );
                unmaps
            };
            for (key, seq, win) in sibling_unmaps {
                ShellCoordinator::schedule_deferred_unmap(rc_coord, key, seq, win);
            }
        }
        _ => {}
    }
}
