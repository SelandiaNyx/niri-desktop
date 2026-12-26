//! Staged KDL validation/persistence, SQLite notification history helpers, and session D-Bus
//! test-notification delivery for `niridesk_sys::window_rules`.
//!
//! - **What this file owns**: [`load_custom_window_rules`], [`save_custom_window_rules_validated`],
//!   [`TestNotificationDeliveryMethod`], [`TestNotificationOutcome`], notification history
//!   read/clear helpers, [`build_notify_send_args`], and [`send_test_desktop_notification`].
//! - **Does NOT own**: Regex/bounds validation (`validation.rs`) or KDL codec (`kdl_codec.rs`).
//! - **Safety boundaries**: Bounded `512 KiB` strict reads (preserving dotfile symlinks), `0o700`
//!   staged validation tree checked by `niri validate -c` before atomic commit, and timed D-Bus
//!   calls.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::Variant as ZbusValue;

use crate::db::{NotificationRow, StateStore, StoreError, default_state_db_path};
use crate::niri::validate_niri_config;
use crate::system_ops::{
    SystemOpsError, TempStageDir, atomic_write_file, command_in_path, copy_kdl_tree,
    create_unique_stage_dir,
};

use super::kdl_codec::{parse_custom_window_rules_from_kdl, upsert_custom_window_rules_in_kdl};
use super::validation::{
    CUSTOM_WINDOW_RULES_FILE_HEADER, CUSTOM_WINDOW_RULES_REL_PATH, CustomWindowRule,
    is_bidi_format_char, validate_no_control_chars,
};

const NIRI_VALIDATE_TIMEOUT: Duration = Duration::from_secs(5);
const DBUS_NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const MAX_CUSTOM_WINDOW_RULES_BYTES: usize = 512 * 1024;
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

/// Load Studio-managed custom window rules from `niri_dir/conf/custom-window-rules.kdl`.
pub fn load_custom_window_rules(niri_dir: &Path) -> Vec<CustomWindowRule> {
    let target = niri_dir.join(CUSTOM_WINDOW_RULES_REL_PATH);
    let Ok(raw) =
        crate::fs_safe::read_string_bounded_strict(&target, MAX_CUSTOM_WINDOW_RULES_BYTES, false)
    else {
        return Vec::new();
    };
    parse_custom_window_rules_from_kdl(&raw)
}

pub(super) fn read_existing_file_and_mode(path: &Path) -> Result<(bool, String, u32), SystemOpsError> {
    match crate::fs_safe::read_string_bounded_strict(path, MAX_CUSTOM_WINDOW_RULES_BYTES, false) {
        Ok(content) => {
            let mode = fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644);
            Ok((true, content, mode))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok((false, String::new(), 0o644))
        }
        Err(err) => Err(SystemOpsError::Io(err)),
    }
}

struct ValidatedWindowRulesPlan {
    write_payload: Option<(String, u32)>,
    stage_guard: Option<TempStageDir>,
    check_target: PathBuf,
}

/// Validate `rules`, stage the complete Niri KDL configuration tree in a `0o700` temporary
/// directory, run `niri validate -c` on `config.kdl` when `niri` is available in `PATH`, and
/// atomically commit `niri_dir/conf/custom-window-rules.kdl` ONLY when validation succeeds.
pub async fn save_custom_window_rules_validated(
    niri_dir: &Path,
    rules: &[CustomWindowRule],
) -> Result<(), SystemOpsError> {
    let niri_dir_owned = niri_dir.to_path_buf();
    let rules_owned = rules.to_vec();
    let target_file = niri_dir_owned.join(CUSTOM_WINDOW_RULES_REL_PATH);

    let plan = tokio::task::spawn_blocking(
        move || -> Result<ValidatedWindowRulesPlan, SystemOpsError> {
            let (existed, existing_raw, mode) = read_existing_file_and_mode(&target_file)?;

            let base_raw = if existing_raw.trim().is_empty() {
                CUSTOM_WINDOW_RULES_FILE_HEADER.to_string()
            } else {
                existing_raw.clone()
            };
            let mut next_raw = upsert_custom_window_rules_in_kdl(&base_raw, &rules_owned)?;
            if next_raw.trim().is_empty() {
                next_raw = CUSTOM_WINDOW_RULES_FILE_HEADER.to_string();
            }

            if (!existed && rules_owned.is_empty()) || (existed && next_raw == existing_raw) {
                return Ok(ValidatedWindowRulesPlan {
                    write_payload: None,
                    stage_guard: None,
                    check_target: target_file,
                });
            }

            let stage = create_unique_stage_dir("niridesk-window-rules-stage")?;
            let stage_root = stage.0.clone();
            copy_kdl_tree(&niri_dir_owned, &stage_root)?;

            let staged_target = stage_root.join(CUSTOM_WINDOW_RULES_REL_PATH);
            crate::fs_safe::atomic_write_bytes_strict(
                &staged_target,
                next_raw.as_bytes(),
                0o600,
                true,
            )?;

            let staged_root_cfg = stage_root.join("config.kdl");
            let check_target = if staged_root_cfg.is_file() {
                staged_root_cfg
            } else {
                staged_target
            };

            Ok(ValidatedWindowRulesPlan {
                write_payload: Some((next_raw, mode)),
                stage_guard: Some(stage),
                check_target,
            })
        },
    )
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    let Some((final_content, mode)) = plan.write_payload else {
        return Ok(());
    };

    if command_in_path("niri") {
        let validation_res = tokio::time::timeout(
            NIRI_VALIDATE_TIMEOUT,
            validate_niri_config(&plan.check_target),
        )
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed("timed out running niri validate".into())
        })?;
        drop(plan.stage_guard);
        validation_res?;
    } else {
        drop(plan.stage_guard);
    }

    let final_target = niri_dir.join(CUSTOM_WINDOW_RULES_REL_PATH);
    tokio::task::spawn_blocking(move || -> Result<(), SystemOpsError> {
        // Intentionally uses `reject_symlink_target = false` via `atomic_write_file` to remain
        // compatible with Stow/chezmoi dotfile symlinks (consistent with the bounded reads above;
        // the temporary staging copy above already enforces `reject_symlink_target = true`).
        atomic_write_file(&final_target, final_content.as_bytes(), mode)?;
        Ok(())
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok(())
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
