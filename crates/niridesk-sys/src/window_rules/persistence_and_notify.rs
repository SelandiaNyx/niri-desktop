//! Notification history and bounded user-session notification delivery.
//! This module never opens or writes a Niri configuration. Window-rule
//! transactions belong exclusively to the reviewed editor.

use super::validation::{is_bidi_format_char, validate_no_control_chars};
use crate::system_ops::SystemOpsError;
use std::{collections::HashMap, path::Path, time::Duration};

use serde::{Deserialize, Serialize};
use zbus::Variant as ZbusValue;

use crate::db::{NotificationRow, StateStore, StoreError, default_state_db_path};
const DBUS_NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_NOTIFICATION_APP_BYTES: usize = 128;
const MAX_NOTIFICATION_SUMMARY_BYTES: usize = 256;
const MAX_NOTIFICATION_BODY_BYTES: usize = 4096;

/// Transport used to dispatch a live test notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestNotificationDeliveryMethod {
    Dbus,
    NotifySendFallback,
}

/// Outcome returned by [`send_test_desktop_notification`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestNotificationOutcome {
    pub method: TestNotificationDeliveryMethod,
    pub assigned_id: Option<u32>,
}

/// Read up to `limit` most recent desktop notifications from `db_path` (`notifications` table).
/// Returns an empty list cleanly if the database does not exist yet.
pub fn load_recent_notification_history_from(
    db_path: &Path,
    limit: usize,
) -> Result<Vec<NotificationRow>, StoreError> {
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let store = StateStore::open_wal(db_path)?;
    store.list_notifications(limit.max(1), false)
}

/// Read up to `limit` most recent desktop notifications from the default `shell.db` archive.
pub fn load_recent_notification_history(limit: usize) -> Vec<NotificationRow> {
    load_recent_notification_history_from(&default_state_db_path(), limit).unwrap_or_default()
}

/// Clear all stored notification rows from `db_path`.
pub fn clear_notification_history_from(db_path: &Path) -> Result<usize, StoreError> {
    if !db_path.is_file() {
        return Ok(0);
    }
    let store = StateStore::open_wal(db_path)?;
    store.clear_notifications()
}

/// Build validated `notify-send` CLI arguments (zero shell interpolation) for fallback delivery.
pub fn build_notify_send_args(
    app_name: &str,
    summary: &str,
    body: &str,
    urgency: u8,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_app = app_name.trim();
    let clean_summary = summary.trim();
    let clean_body = body.trim();
    if clean_app.is_empty() || clean_summary.is_empty() {
        return Err(SystemOpsError::Validation(
            "test notification app name and summary must not be empty".into(),
        ));
    }
    if clean_app.len() > MAX_NOTIFICATION_APP_BYTES
        || clean_summary.len() > MAX_NOTIFICATION_SUMMARY_BYTES
        || clean_body.len() > MAX_NOTIFICATION_BODY_BYTES
    {
        return Err(SystemOpsError::Validation(
            "test notification field exceeds maximum allowed length".into(),
        ));
    }
    if clean_app.starts_with('-') || clean_summary.starts_with('-') {
        return Err(SystemOpsError::Validation(
            "notification app name and summary must not start with '-'".into(),
        ));
    }
    validate_no_control_chars("notification app name", clean_app)?;
    validate_no_control_chars("notification summary", clean_summary)?;
    if clean_body
        .chars()
        .any(|c| is_bidi_format_char(c) || (c.is_control() && !matches!(c, '\n' | '\t')))
    {
        return Err(SystemOpsError::Validation(
            "notification body must not contain Bidi or unsafe control characters".into(),
        ));
    }

    let urgency_str = match urgency.min(2) {
        0 => "low",
        2 => "critical",
        _ => "normal",
    };

    let mut args = vec![
        "-a".to_string(),
        clean_app.to_string(),
        "-u".to_string(),
        urgency_str.to_string(),
        "-i".to_string(),
        "dialog-information-symbolic".to_string(),
        clean_summary.to_string(),
    ];
    if !clean_body.is_empty() {
        args.push(clean_body.to_string());
    }
    Ok(args)
}

/// Send a live test desktop notification via session D-Bus `org.freedesktop.Notifications.Notify`
/// to verify notification rules end-to-end, falling back gracefully to `notify-send` if needed.
pub async fn send_test_desktop_notification(
    app_name: &str,
    summary: &str,
    body: &str,
    urgency: u8,
) -> Result<TestNotificationOutcome, SystemOpsError> {
    let _clean_args = build_notify_send_args(app_name, summary, body, urgency)?;
    let clean_app = app_name.trim().to_string();
    let clean_summary = summary.trim().to_string();
    let clean_body = body.trim().to_string();
    let clamped_urgency = urgency.min(2);

    // 1. Primary pure-Rust D-Bus `org.freedesktop.Notifications.Notify`
    let dbus_attempt = tokio::time::timeout(DBUS_NOTIFY_TIMEOUT, async {
        let conn = zbus::Connection::session().await?;
        let mut hints: HashMap<&str, ZbusValue<'_>> = HashMap::new();
        hints.insert("urgency", ZbusValue::U8(clamped_urgency));
        let actions: Vec<&str> = Vec::new();
        let reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    clean_app.as_str(),
                    0_u32,
                    "dialog-information-symbolic",
                    clean_summary.as_str(),
                    clean_body.as_str(),
                    actions,
                    hints,
                    5000_i32,
                ),
            )
            .await?;
        let assigned_id = reply.body().deserialize::<u32>().ok();
        Ok::<Option<u32>, zbus::Error>(assigned_id)
    })
    .await;

    match dbus_attempt {
        Ok(Ok(assigned_id)) => Ok(TestNotificationOutcome {
            method: TestNotificationDeliveryMethod::Dbus,
            assigned_id,
        }),
        Ok(Err(err)) => Err(SystemOpsError::CommandFailed(format!(
            "D-Bus org.freedesktop.Notifications unavailable: {err}"
        ))),
        Err(_) => Err(SystemOpsError::CommandFailed(
            "D-Bus org.freedesktop.Notifications unavailable: timed out".to_string(),
        )),
    }
}
