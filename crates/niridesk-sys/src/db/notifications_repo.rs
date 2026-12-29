//! Notification history (`notifications`) and SwayNC-compatible rule persistence
//! (`notification_rules`) repositories with zero-body-read retention pruning.
//!
//! Does NOT own D-Bus `org.freedesktop.Notifications` serving (handled by `niridesk-shell`).

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::{
    MAX_NOTIFICATION_ENTRIES, StateStore, StoreError, has_control_or_bidi, invalid_input,
    sanitize_multiline_text, sanitize_single_line_text,
};

const MAX_NOTIF_APP_NAME_CHARS: usize = 128;
const MAX_NOTIF_ICON_CHARS: usize = 512;
const MAX_NOTIF_SUMMARY_CHARS: usize = 256;
const MAX_NOTIF_BODY_CHARS: usize = 8_192;
const MAX_NOTIF_CATEGORY_CHARS: usize = 128;
const MAX_NOTIF_ACTIONS: usize = 32;
const MAX_NOTIF_ACTION_KEY_CHARS: usize = 128;
const MAX_NOTIF_ACTION_LABEL_CHARS: usize = 128;
const MAX_NOTIF_ACTIONS_JSON_BYTES: usize = 16 * 1024;
const MAX_NOTIF_LIST_LIMIT: usize = 10_000;
const MAX_NOTIFICATION_RULES: usize = 512;
const MAX_NOTIFICATION_RULE_ID_BYTES: usize = 256;
const MAX_NOTIFICATION_RULE_JSON_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewNotification {
    pub external_id: Option<u32>,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub urgency: u8,
    /// Pairs of `(action_key, localized_label)`.
    pub actions: Vec<(String, String)>,
    pub timestamp_ms: i64,
    pub read: bool,
}

/// Stored desktop notification row read from SQLite WAL archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRow {
    pub id: i64,
    pub external_id: Option<u32>,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub urgency: u8,
    pub actions: Vec<(String, String)>,
    pub timestamp_ms: i64,
    pub read: bool,
}

/// Validated once for both the drawer and the SQLite journal. The view key is
/// local to a running shell. It must never be used as an SQLite row identifier.
pub struct PreparedNotification {
    row: NotificationRow,
    actions_json: String,
}

impl PreparedNotification {
    pub fn row(&self) -> &NotificationRow { &self.row }
}

impl NewNotification {
    pub fn prepare(&self, view_key: i64) -> Result<PreparedNotification, StoreError> {
        let notif = self;
        let app_name = sanitize_single_line_text(&notif.app_name, MAX_NOTIF_APP_NAME_CHARS);
        let app_icon = sanitize_single_line_text(&notif.app_icon, MAX_NOTIF_ICON_CHARS);
        let summary = sanitize_single_line_text(&notif.summary, MAX_NOTIF_SUMMARY_CHARS);
        let body = sanitize_multiline_text(&notif.body, MAX_NOTIF_BODY_CHARS);
        let category = sanitize_single_line_text(&notif.category, MAX_NOTIF_CATEGORY_CHARS);
        let actions: Vec<(String, String)> = notif
            .actions
            .iter()
            .take(MAX_NOTIF_ACTIONS)
            .map(|(k, v)| {
                (
                    sanitize_single_line_text(k, MAX_NOTIF_ACTION_KEY_CHARS),
                    sanitize_single_line_text(v, MAX_NOTIF_ACTION_LABEL_CHARS),
                )
            })
            .collect();
        let actions_json = serde_json::to_string(&actions)?;
        if actions_json.len() > MAX_NOTIF_ACTIONS_JSON_BYTES {
            return Err(invalid_input("notification actions payload too large"));
        }
        Ok(PreparedNotification {
            row: NotificationRow {
                id: view_key,
                external_id: notif.external_id,
                app_name, app_icon, summary, body, category,
                urgency: notif.urgency,
                actions, timestamp_ms: notif.timestamp_ms, read: notif.read,
            },
            actions_json,
        })
    }
}

impl StateStore {
    /// Persist a notification and return the stable SQLite row ID.
    pub fn insert_notification(&self, notif: &NewNotification) -> Result<i64, StoreError> {
        self.replace_notification(None, &notif.prepare(0)?)
    }

    /// Delete a replaced row, insert the validated notification and enforce the
    /// history cap in *one* transaction. An insert failure preserves the old row.
    pub fn replace_notification(
        &self, previous_id: Option<i64>, prepared: &PreparedNotification,
    ) -> Result<i64, StoreError> {
        let tx = self.begin_immediate()?;
        if let Some(previous_id) = previous_id {
            self.delete_notification(previous_id)?;
        }
        let notif = prepared.row();
        self.conn.execute(
            "INSERT INTO notifications
                 (external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                notif.external_id.map(i64::from),
                notif.app_name,
                notif.app_icon,
                notif.summary,
                notif.body,
                notif.category,
                i64::from(notif.urgency),
                prepared.actions_json,
                notif.timestamp_ms,
                i64::from(notif.read),
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.prune_notifications(MAX_NOTIFICATION_ENTRIES)?;
        tx.commit()?;
        Ok(id)
    }

    /// Prune oldest notifications so total row count stays `<= max_entries`.
    pub fn prune_notifications(&self, max_entries: usize) -> Result<usize, StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0))?;
        let cap = i64::try_from(max_entries).unwrap_or(i64::MAX);
        let excess = total.saturating_sub(cap);
        if excess <= 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            "DELETE FROM notifications
             WHERE id IN (
                 SELECT id FROM notifications
                 ORDER BY timestamp_ms ASC, id ASC
                 LIMIT ?1
             )",
            params![excess],
        )?;
        Ok(deleted)
    }

    /// List recent notifications ordered newest-first, optionally filtering to unread items only.
    pub fn list_notifications(
        &self,
        limit: usize,
        unread_only: bool,
    ) -> Result<Vec<NotificationRow>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let bounded_limit = i64::try_from(limit.min(MAX_NOTIF_LIST_LIMIT)).unwrap_or(i64::MAX);
        let sql = if unread_only {
            "SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read
             FROM notifications
             WHERE is_read = 0
             ORDER BY timestamp_ms DESC, id DESC
             LIMIT ?1"
        } else {
            "SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read
             FROM notifications
             ORDER BY timestamp_ms DESC, id DESC
             LIMIT ?1"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params![bounded_limit], |row| {
            let actions_raw: String = row.get(8)?;
            let mut actions: Vec<(String, String)> = if actions_raw.len() <= MAX_NOTIF_ACTIONS_JSON_BYTES {
                serde_json::from_str(&actions_raw).unwrap_or_default()
            } else {
                Vec::new()
            };
            actions.truncate(MAX_NOTIF_ACTIONS);
            Ok(NotificationRow {
                id: row.get(0)?,
                external_id: row
                    .get::<_, Option<i64>>(1)?
                    .and_then(|v| u32::try_from(v).ok()),
                app_name: row.get(2)?,
                app_icon: row.get(3)?,
                summary: row.get(4)?,
                body: row.get(5)?,
                category: row.get(6)?,
                urgency: row.get::<_, i64>(7)?.clamp(0, 255) as u8,
                actions,
                timestamp_ms: row.get(9)?,
                read: row.get::<_, i64>(10)? != 0,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Count currently unread notifications.
    pub fn unread_notification_count(&self) -> Result<u32, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM notifications WHERE is_read = 0",
            [],
            |r| r.get(0),
        )?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    /// Mark a single notification row as read.
    pub fn mark_notification_read(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE notifications SET is_read = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// Mark all notifications as read.
    pub fn mark_all_notifications_read(&self) -> Result<usize, StoreError> {
        Ok(self
            .conn
            .execute("UPDATE notifications SET is_read = 1 WHERE is_read = 0", [])?)
    }

    /// Delete a notification row by SQLite ID.
    pub fn delete_notification(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM notifications WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Clear all stored notifications.
    pub fn clear_notifications(&self) -> Result<usize, StoreError> {
        Ok(self.conn.execute("DELETE FROM notifications", [])?)
    }

    /// Prune notifications older than the newest `max_keep` rows without loading notification
    /// `body` text, returning deleted `external_id`s so callers can prune in-memory maps cheaply.
    pub fn prune_notifications_beyond(&self, max_keep: usize) -> Result<Vec<u32>, StoreError> {
        let keep = i64::try_from(max_keep.max(1)).unwrap_or(i64::MAX);
        let tx = self.begin_immediate()?;
        let stale: Vec<(i64, Option<u32>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, external_id FROM notifications ORDER BY timestamp_ms DESC, id DESC LIMIT -1 OFFSET ?1",
            )?;
            let rows = stmt.query_map(params![keep], |row| {
                let id: i64 = row.get(0)?;
                let ext: Option<i64> = row.get(1)?;
                Ok((id, ext.and_then(|v| u32::try_from(v).ok())))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if stale.is_empty() {
            tx.commit()?;
            return Ok(Vec::new());
        }
        let mut removed_ext_ids = Vec::new();
        {
            let mut del_stmt = self
                .conn
                .prepare_cached("DELETE FROM notifications WHERE id = ?1")?;
            for (id, ext) in stale {
                let _ = del_stmt.execute(params![id])?;
                if let Some(ext_id) = ext {
                    removed_ext_ids.push(ext_id);
                }
            }
        }
        tx.commit()?;
        Ok(removed_ext_ids)
    }

    // ========================================================================
    // Calendar Reminders & Scheduled Tasks (SQLite WAL)
    // ========================================================================


    /// Atomically replace the ordered list of `(rule_id, rule_json)` entries using `BEGIN IMMEDIATE`.
    pub fn save_notification_rule_rows(
        &mut self,
        rows: &[(String, String)],
    ) -> Result<(), StoreError> {
        if rows.len() > MAX_NOTIFICATION_RULES {
            return Err(invalid_input("too many notification rules"));
        }
        for (id, json_str) in rows {
            if id.is_empty() || id.len() > MAX_NOTIFICATION_RULE_ID_BYTES || has_control_or_bidi(id)
            {
                return Err(invalid_input("invalid notification rule id"));
            }
            if json_str.len() > MAX_NOTIFICATION_RULE_JSON_BYTES {
                return Err(invalid_input("notification rule JSON exceeds 64 KiB limit"));
            }
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM notification_rules", [])?;
        for (idx, (id, json_str)) in rows.iter().enumerate() {
            let pos = i64::try_from(idx).unwrap_or(i64::MAX);
            tx.execute(
                "INSERT INTO notification_rules (id, position, rule_json) VALUES (?1, ?2, ?3)",
                params![id, pos, json_str],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Load ordered `rule_json` strings from `notification_rules`.
    pub fn load_notification_rule_rows(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT rule_json FROM notification_rules ORDER BY position ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

}
