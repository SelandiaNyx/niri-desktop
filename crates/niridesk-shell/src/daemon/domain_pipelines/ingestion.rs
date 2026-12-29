//! Clipboard SQLite WAL ingestion and SwayNC-compatible notification rule evaluation pipeline.
//!
//! - **What this file owns**: [`ShellCoordinator::ingest_clipboard_bytes`] and
//!   [`ShellCoordinator::ingest_notification`].
//! - **Explicitly does NOT own**: UI event routing (`media_capture_clip.rs`, `notifications.rs`).
//! - **Safety invariants**: Enforces `MAX_CLIPBOARD_BYTES` and filters secret selections
//!   (`x-kde-passwordManagerHint`); caps `sync_tag_to_ext_id` at 256 entries so D-Bus
//!   `NotificationClosed` fires at most once per notification lifecycle.

use niridesk_ipc::DaemonEvent;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{NewNotification, NotificationEvalInput};
use niridesk_wayland::{MAX_CLIPBOARD_BYTES, is_secret_selection};

use super::super::{MAX_ARCHIVED_NOTIFICATIONS, ShellCoordinator};
use crate::notifications_dbus::{IncomingDbusNotification, NotificationLease};
use crate::state::{SecretBytes, now_epoch_ms};
use crate::surfaces::toast::ToastItem;

const MAX_ACTIVE_DBUS_EXT_IDS: usize = 1024;

fn sanitize_clipboard_preview(payload: &[u8]) -> String {
    let raw = String::from_utf8_lossy(&payload[..payload.len().min(256)]);
    let mut out = String::with_capacity(raw.len().min(256));
    let mut count = 0usize;
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch == '\0' || ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        if pending_space {
            if count >= 64 {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= 64 {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

impl ShellCoordinator {
    fn prune_notification_links(&mut self) {
        let archived: std::collections::HashSet<_> = self.model.store.notifications()
            .filter_map(|row| row.external_id.map(|ext| (ext, row.id))).collect();
        let model = &mut self.model;
        model.ext_id_to_db_id.retain(|ext, key| {
            let retained = archived.contains(&(*ext, *key));
            if !retained {
                model.active_dbus_ext_ids.remove(ext);
                model.sync_tag_to_ext_id.retain(|_, v| v != ext);
            }
            retained
        });
    }

    /// Restore the visible history after queued writes settle. Never re-arm D-Bus
    /// actions for a notification whose session was already dismissed.
    pub(crate) fn reconcile_notifications(&mut self) {
        self.prune_notification_links();
        self.model.snapshot.unread_notifications = self.model.store.unread_notification_count();
        self.rail.sync_notification_badge_only(&self.model);
        self.sync_stage_rail_if_changed();
        self.notif_drawer_dirty = !self.is_notif_drawer_open();
        if !self.notif_drawer_dirty {
            self.notif_drawer.sync_from_model(&self.model);
        }
        self.storage_warning("通知历史保存失败，已恢复上次保存的内容。", "Could not save notifications. Restored saved history.");
    }

    /// Ingest a clipboard item into SQLite WAL (ignoring `x-kde-passwordManagerHint` secrets and `>16MiB` blobs).
    pub fn ingest_clipboard_bytes(&mut self, mime_type: String, payload: Vec<u8>) {
        self.model.paste.cancel();
        if payload.is_empty() || payload.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        if is_secret_selection(std::slice::from_ref(&mime_type), Some(&payload)) {
            drop(SecretBytes::new(payload));
            return;
        }

        // Store work includes hashing, blob validation and disk I/O. No raw bytes are
        // posted back to GTK or retained by the metadata cache.
        let store = &self.model.store;
        store.publish_revision.advance();
        let now = now_epoch_ms();
        let cost = payload.capacity().saturating_add(mime_type.capacity());
        let secret = SecretBytes::new(payload);
        store.port.submit(cost, move |worker| {
            let bytes = secret.as_bytes();
            let entry_id = worker.db.record_clipboard(&mime_type, bytes, now)?;
            let preview = if mime_type.starts_with("image/") {
                format!("[{} · {}B]", mime_type, bytes.len())
            } else {
                sanitize_clipboard_preview(bytes)
            };
            Ok::<_, niridesk_sys::db::StoreError>(DaemonEvent::ClipboardUpdated {
                entry_id, mime_type, preview,
            })
        }, |coord, result| {
            let Ok(event) = result else {
                tracing::warn!("could not record clipboard entry");
                return;
            };
            let guard = coord.borrow();
            let _ = guard.event_tx.send(event);
            guard.refresh_clipboard();
        });
    }

    /// Evaluate SwayNC-compatible `NotificationRuleEngine`, persist non-ignored notifications,
    /// prune excess history, push `DaemonEvent::NotificationAdded`, and display Toast unless muted or DND.
    pub fn ingest_notification(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
    ) {
        self.ingest_with_lease(notif, assigned_ext_id, show_toast, NotificationLease::default());
    }

    pub(super) fn ingest_with_lease(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
        lease: NotificationLease,
    ) {
        // Refresh rules periodically or when non-burst so Studio rule edits apply live
        if !self.model.ephemeral && (assigned_ext_id == 1 || assigned_ext_id.is_multiple_of(16)) {
            let _ = self.model.request_rules(false);
        }

        let decision = self.model.notif_rules.evaluate(&NotificationEvalInput {
            app_name: &notif.app_name,
            summary: &notif.summary,
            body: &notif.body,
            category: &notif.category,
            desktop_entry: &notif.desktop_entry,
            urgency: notif.urgency,
        });

        let effective_urgency = decision.effective_urgency;

        // The relay has already assigned an ID (including synchronous replacements).
        // Re-deciding here can accidentally hide the row addressed by CloseNotification.
        // ID zero is reserved for local reminders with no D-Bus sender.
        let effective_ext_id = assigned_ext_id;
        let previous = self.model.ext_id_to_db_id.get(&effective_ext_id).copied();
        let popup = show_toast && decision.show_popup && !self.model.snapshot.dnd_enabled;
        if !popup && effective_ext_id > 0 {
            self.toast.remove_by_external_id(effective_ext_id);
        }
        if effective_ext_id > 0 {
            self.model.sync_tag_to_ext_id.retain(|_, v| *v != effective_ext_id);
            if let Some(tag) = &notif.sync_tag {
                if self.model.sync_tag_to_ext_id.len() >= 256 {
                    self.model.sync_tag_to_ext_id.clear();
                }
                self.model.sync_tag_to_ext_id.insert(tag.clone(), effective_ext_id);
            }
            if self.model.active_dbus_ext_ids.len() >= MAX_ACTIVE_DBUS_EXT_IDS
                && !self.model.active_dbus_ext_ids.contains_key(&effective_ext_id)
            {
                let db_map = &self.model.ext_id_to_db_id;
                self.model
                    .active_dbus_ext_ids
                    .retain(|id, lease| db_map.contains_key(id) && lease.active());
                if self.model.active_dbus_ext_ids.len() >= MAX_ACTIVE_DBUS_EXT_IDS {
                    self.model.active_dbus_ext_ids.clear();
                }
            }
            self.model.active_dbus_ext_ids.insert(effective_ext_id, lease);
        }

        let mut db_id = -1_i64;
        if decision.archive_to_drawer {
            let drawer_open = self.is_notif_drawer_open();
            let inserted = self.model.store.replace_notification(previous, &NewNotification {
                    external_id: (effective_ext_id > 0).then_some(effective_ext_id),
                    app_name: notif.app_name.clone(),
                    app_icon: notif.app_icon.clone(),
                    summary: notif.summary.clone(),
                    body: notif.body.clone(),
                    category: notif.category.clone(),
                    urgency: effective_urgency,
                    actions: notif.actions.clone(),
                    timestamp_ms: now_epoch_ms(),
                    read: drawer_open,
                });
            if let Some(key) = inserted {
                db_id = key;
                // Always update the new key. An earlier boolean short-circuit skipped
                // this after a replace, orphaning every second synchronous notification.
                if effective_ext_id != 0 {
                    self.model.ext_id_to_db_id.insert(effective_ext_id, db_id);
                }
            } else {
                self.storage_warning("通知未能存入历史。", "Notification history unavailable.");
            }
            if self.model.ext_id_to_db_id.len() >= MAX_ARCHIVED_NOTIFICATIONS {
                self.prune_notification_links();
            }
            self.model.snapshot.unread_notifications = self.model.store.unread_notification_count();

            let _ = self.event_tx.send(DaemonEvent::NotificationAdded {
                id: effective_ext_id,
                app_name: notif.app_name.clone(),
                summary: notif.summary.clone(),
                urgency: effective_urgency,
            });

            self.rail.sync_notification_badge_only(&self.model);
            self.stage_rail_dirty = true;
            self.notif_drawer_dirty = true;
        } else if let Some(old) = previous {
            if self.model.store.delete_notification(old) {
                self.model.ext_id_to_db_id.remove(&effective_ext_id);
                self.model.snapshot.unread_notifications = self.model.store.unread_notification_count();
                self.rail.sync_notification_badge_only(&self.model);
                self.stage_rail_dirty = true;
                self.notif_drawer_dirty = true;
            } else {
                self.storage_busy();
            }
        }

        if popup {
            let timeout_ms = if notif.expire_timeout_ms > 0 {
                i64::from(notif.expire_timeout_ms).clamp(1500, 15_000)
            } else if effective_urgency == 0 {
                4000
            } else {
                5500
            };
            self.toast.push_toast(ToastItem {
                db_id,
                external_id: effective_ext_id,
                app_name: notif.app_name,
                summary: notif.summary,
                body: notif.body,
                urgency: effective_urgency,
                actions: notif.actions,
                remaining_ms: timeout_ms,
                sticky_critical: effective_urgency >= 2 && notif.expire_timeout_ms == 0,
            });
        }
    }
}
