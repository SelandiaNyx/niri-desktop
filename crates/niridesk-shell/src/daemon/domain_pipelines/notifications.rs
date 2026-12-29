//! D-Bus and drawer notification actions. History IDs are session view keys.
//! SQL is confined to the storage worker. This file owns badge updates, drawer
//! synchronization, and delivery of a single close signal per live notification.

use std::cell::RefCell;
use std::rc::Rc;

use super::super::ShellCoordinator;
use super::super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::super::theme_engine::schedule_deferred_theme_housekeeping;
use crate::notifications_dbus::{
    NotificationCloseReason, NotificationLease, OutboundNotificationSignal,
};
use crate::state::UiEvent;

fn sync_notification_unread_and_drawer(guard: &mut ShellCoordinator) {
    guard.model.snapshot.unread_notifications = guard.model.store.unread_notification_count();
    guard.rail.sync_notification_badge_only(&guard.model);
    guard.sync_stage_rail_if_changed();
    guard.notif_drawer_dirty = true;
    if guard.is_surface_key_open("niridesk-notifications") {
        guard.notif_drawer_dirty = false;
        guard.notif_drawer.sync_from_model(&guard.model);
    }
}

/// Handle interactive and D-Bus-driven notification drawer/toast lifecycle events.
pub(in crate::daemon) fn handle_notification_ui_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::DismissNotification {
            db_id,
            external_id,
            reason,
        } => {
            let mut guard = rc_coord.borrow_mut();
            // Expiration ends the popup's action lifetime, not the drawer record.
            // The real timer sends its view key, including for archived entries.
            let remove = db_id >= 0 && reason != NotificationCloseReason::Expired;
            if remove && !guard.model.store.delete_notification(db_id) {
                guard.storage_busy();
                return;
            }
            if let Some(ext_id) = external_id
                && (ext_id == 0
                    || db_id < 0
                    || guard.model.ext_id_to_db_id.get(&ext_id) == Some(&db_id))
            {
                if remove {
                    guard.model.ext_id_to_db_id.remove(&ext_id);
                    guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                }
                guard.toast.remove_by_external_id(ext_id);
                if guard
                    .model
                    .active_dbus_ext_ids
                    .remove(&ext_id)
                    .is_some_and(|lease| lease.retire())
                {
                    let _ = guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::Closed { id: ext_id, reason });
                }
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::InvokeNotificationAction {
            db_id,
            external_id,
            action_key,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 && !guard.model.store.mark_notification_read(db_id) {
                guard.storage_busy();
                return;
            }
            if let Some(ext_id) = external_id
                && (db_id < 0 || guard.model.ext_id_to_db_id.get(&ext_id) == Some(&db_id))
                && guard
                    .model
                    .active_dbus_ext_ids
                    .get(&ext_id)
                    .is_some_and(NotificationLease::active)
            {
                guard.toast.remove_by_external_id(ext_id);
                let _ =
                    guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::ActionInvoked {
                            id: ext_id,
                            action_key,
                        });
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::MarkNotificationRead(db_id) => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 && !guard.model.store.mark_notification_read(db_id) {
                guard.storage_busy();
                return;
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count();
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::MarkAllNotificationsRead => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.store.mark_all_notifications_read() {
                guard.storage_busy();
                return;
            }
            guard.model.snapshot.unread_notifications = 0;
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::ClearAllNotifications => {
            {
                let mut guard = rc_coord.borrow_mut();
                if !guard.model.store.clear_notifications() {
                    guard.storage_busy();
                    return;
                }
                guard.model.snapshot.unread_notifications = 0;
                guard.model.ext_id_to_db_id.clear();
                guard.model.sync_tag_to_ext_id.clear();
                let remaining_ext_ids: Vec<u32> = guard
                    .model
                    .active_dbus_ext_ids
                    .drain()
                    .filter_map(|(id, lease)| lease.retire().then_some(id))
                    .collect();
                for ext_id in remaining_ext_ids {
                    let _ = guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::Closed {
                            id: ext_id,
                            reason:
                                crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                        });
                }
                guard.toast.clear_all();
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.sync_stage_rail_if_changed();
                if guard.is_surface_key_open("niridesk-notifications") {
                    guard.notif_drawer_dirty = false;
                    guard.notif_drawer.sync_from_model(&guard.model);
                } else {
                    guard.notif_drawer.clear_cached_cards();
                    guard.notif_drawer_dirty = true;
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::DbusNotificationArrived {
            notif,
            assigned_id,
            lease,
        } => {
            rc_coord
                .borrow_mut()
                .ingest_with_lease(*notif, assigned_id, true, lease);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::DbusNotificationCloseRequested(ext_id) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(db_id) = guard.model.ext_id_to_db_id.remove(&ext_id)
                    && !guard.model.store.delete_notification(db_id)
                {
                    guard.storage_busy();
                }
                guard.model.active_dbus_ext_ids.remove(&ext_id);
                guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                guard.toast.remove_by_external_id(ext_id);
                guard.model.snapshot.unread_notifications =
                    guard.model.store.unread_notification_count();
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.stage_rail_dirty = true;
                guard.notif_drawer_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        _ => {
            tracing::error!(
                "unexpected non-notification UiEvent routed to handle_notification_ui_event"
            );
        }
    }
}
