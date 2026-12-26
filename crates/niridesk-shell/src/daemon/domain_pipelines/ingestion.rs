//! Clipboard SQLite WAL ingestion and SwayNC-compatible notification rule evaluation pipeline.
//!
//! - **What this file owns**: [`ShellCoordinator::ingest_clipboard_bytes`] and
//!   [`ShellCoordinator::ingest_notification`].
//! - **Explicitly does NOT own**: UI event routing (`media_capture_clip.rs`, `notif_and_ai.rs`).
//! - **Safety invariants**: Enforces `MAX_CLIPBOARD_BYTES` and filters secret selections
//!   (`x-kde-passwordManagerHint`); caps `sync_tag_to_ext_id` at 256 entries so D-Bus
//!   `NotificationClosed` fires at most once per notification lifecycle.

use niridesk_ipc::DaemonEvent;
use niridesk_sys::{NewNotification, NotificationEvalInput};
use niridesk_wayland::{MAX_CLIPBOARD_BYTES, is_secret_selection};

use super::super::{MAX_ARCHIVED_NOTIFICATIONS, ShellCoordinator};
use crate::notifications_dbus::IncomingDbusNotification;
use crate::state::{OmniMode, SecretBytes, now_epoch_ms};
use crate::surfaces::toast::ToastItem;

const MAX_ACTIVE_DBUS_EXT_IDS: usize = 512;

/// Canonical 17-character Unicode Bidi formatting filter (Trojan Source class).
#[inline]
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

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
        if ch == '\0' || ch.is_control() || is_bidi_format_char(ch) {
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
    /// Ingest a clipboard item into SQLite WAL (ignoring `x-kde-passwordManagerHint` secrets and `>16MiB` blobs).
    pub fn ingest_clipboard_bytes(&mut self, mime_type: String, payload: Vec<u8>) {
        if payload.is_empty() || payload.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        if is_secret_selection(std::slice::from_ref(&mime_type), Some(&payload)) {
            drop(SecretBytes::new(payload));
            return;
        }

        let now = now_epoch_ms();
        if let Ok(entry_id) = self.model.store.record_clipboard(&mime_type, &payload, now) {
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
            let preview = if mime_type.starts_with("image/") {
                format!("[{} · {}B]", mime_type, payload.len())
            } else {
                sanitize_clipboard_preview(&payload)
            };
            let _ = self.event_tx.send(DaemonEvent::ClipboardUpdated {
                entry_id,
                mime_type,
                preview,
            });
            if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard {
                self.omniray_clip_dirty = true;
            }
        }
    }

    /// Evaluate SwayNC-compatible `NotificationRuleEngine`, persist non-ignored notifications,
    /// prune excess history, push `DaemonEvent::NotificationAdded`, and display Toast unless muted or DND.
    pub fn ingest_notification(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
    ) {
        // Refresh rules periodically or when non-burst so Studio rule edits apply live
        if !self.model.ephemeral && (assigned_ext_id == 1 || assigned_ext_id.is_multiple_of(16)) {
            self.model.reload_notification_rules();
        }

        let decision = self.model.notif_rules.evaluate(&NotificationEvalInput {
            app_name: &notif.app_name,
            summary: &notif.summary,
            body: &notif.body,
            category: &notif.category,
            desktop_entry: &notif.desktop_entry,
            urgency: notif.urgency,
        });

        if !decision.archive_to_drawer && !decision.show_popup {
            return;
        }
        let effective_urgency = decision.effective_urgency;

        let mut replaced_prev = false;
        let effective_ext_id = if let Some(ref tag) = notif.sync_tag {
            if let Some(&prev_ext) = self.model.sync_tag_to_ext_id.get(tag) {
                if let Some(prev_db) = self.model.ext_id_to_db_id.remove(&prev_ext) {
                    let _ = self.model.store.delete_notification(prev_db);
                    replaced_prev = true;
                }
                prev_ext
            } else {
                if self.model.sync_tag_to_ext_id.len() >= 256 {
                    self.model.sync_tag_to_ext_id.clear();
                }
                self.model
                    .sync_tag_to_ext_id
                    .insert(tag.clone(), assigned_ext_id);
                assigned_ext_id
            }
        } else {
            if notif.replaces_id != 0 {
                if let Some(prev_db) = self.model.ext_id_to_db_id.remove(&notif.replaces_id) {
                    let _ = self.model.store.delete_notification(prev_db);
                    replaced_prev = true;
                }
                self.model.active_dbus_ext_ids.remove(&notif.replaces_id);
                self.model
                    .sync_tag_to_ext_id
                    .retain(|_, v| *v != notif.replaces_id);
            }
            assigned_ext_id
        };
        if effective_ext_id > 0 {
            if self.model.active_dbus_ext_ids.len() >= MAX_ACTIVE_DBUS_EXT_IDS
                && !self.model.active_dbus_ext_ids.contains(&effective_ext_id)
            {
                let db_map = &self.model.ext_id_to_db_id;
                self.model
                    .active_dbus_ext_ids
                    .retain(|id| db_map.contains_key(id));
                if self.model.active_dbus_ext_ids.len() >= MAX_ACTIVE_DBUS_EXT_IDS {
                    self.model.active_dbus_ext_ids.clear();
                }
            }
            self.model.active_dbus_ext_ids.insert(effective_ext_id);
        }

        let mut db_id = -1_i64;
        if decision.archive_to_drawer {
            if (effective_ext_id.is_multiple_of(32)
                || self.model.ext_id_to_db_id.len() >= MAX_ARCHIVED_NOTIFICATIONS)
                && let Ok(removed_ext_ids) = self
                    .model
                    .store
                    .prune_notifications_beyond(MAX_ARCHIVED_NOTIFICATIONS.saturating_sub(1))
            {
                for ext_id in removed_ext_ids {
                    self.model.ext_id_to_db_id.remove(&ext_id);
                    self.model.active_dbus_ext_ids.remove(&ext_id);
                    self.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                }
            }

            let drawer_open = self.is_notif_drawer_open();
            db_id = self
                .model
                .store
                .insert_notification(&NewNotification {
                    external_id: Some(effective_ext_id),
                    app_name: notif.app_name.clone(),
                    app_icon: notif.app_icon.clone(),
                    summary: notif.summary.clone(),
                    body: notif.body.clone(),
                    category: notif.category.clone(),
                    urgency: effective_urgency,
                    actions: notif.actions.clone(),
                    timestamp_ms: now_epoch_ms(),
                    read: drawer_open,
                })
                .unwrap_or(0);

            let replaced_existing = replaced_prev
                || self
                    .model
                    .ext_id_to_db_id
                    .insert(effective_ext_id, db_id)
                    .is_some();
            if drawer_open {
                self.model.snapshot.unread_notifications = 0;
            } else if replaced_existing || effective_ext_id.is_multiple_of(32) {
                self.model.snapshot.unread_notifications =
                    self.model.store.unread_notification_count().unwrap_or(0);
            } else {
                self.model.snapshot.unread_notifications =
                    self.model.snapshot.unread_notifications.saturating_add(1);
            }

            let _ = self.event_tx.send(DaemonEvent::NotificationAdded {
                id: effective_ext_id,
                app_name: notif.app_name.clone(),
                summary: notif.summary.clone(),
                urgency: effective_urgency,
            });

            self.rail.sync_notification_badge_only(&self.model);
            self.stage_rail_dirty = true;
            self.notif_drawer_dirty = true;
        }

        if show_toast && decision.show_popup && !self.model.snapshot.dnd_enabled {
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
