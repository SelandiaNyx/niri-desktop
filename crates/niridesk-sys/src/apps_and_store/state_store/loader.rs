//! Strict bounded read-only JSON hydration and idempotent one-shot SQLite
//! `notification_history.json` migrator for `apps_and_store::state_store`.
//!
//! - **What this file owns**: `LEGACY_NOTIF_MIGRATION_KEY`, `read_json_or_default`,
//!   `load_user_desktop_state`, `load_user_desktop_state_from`, and
//!   `load_and_migrate_legacy_state`.
//! - **Explicitly does NOT own**: State schema definitions (`appearance.rs`, `wallpaper.rs`,
//!   `runtime_prefs.rs`, `mod.rs`) or SQLite WAL schema/lifecycle (`db.rs`).
//! - **Safety & degradation invariants**: All file reads go through
//!   `fs_safe::read_bytes_bounded_strict` (4 MiB per config JSON, 16 MiB for legacy notification
//!   history, symlink-safe strict mode); missing or corrupt JSON degrades cleanly to typed defaults
//!   without creating, truncating, or deleting host files. Notification migration is gated by
//!   `LEGACY_NOTIF_MIGRATION_KEY` in SQLite metadata so repeated invocations remain idempotent.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

use crate::db::{NewNotification, StateStore, state_root_dir};

use super::super::{AppsStoreError, GpuLaunchMode};
use super::UserDesktopState;

pub(super) const LEGACY_NOTIF_MIGRATION_KEY: &str = "migrated_legacy_notification_history_v1";

#[derive(Deserialize)]
struct LegacyGpuPrefItem {
    #[serde(default)]
    mode: String,
}

#[derive(Deserialize)]
struct LegacyNotificationItem {
    #[serde(default)]
    id: Option<u32>,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    urgency: u8,
    #[serde(default)]
    timestamp: f64,
}

fn read_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(path, 4 * 1024 * 1024, true) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Safely load all existing user JSON settings from `~/.local/state/niridesk/` (read-only;
/// never modifies, truncates, or deletes user files).
pub fn load_user_desktop_state() -> UserDesktopState {
    load_user_desktop_state_from(&state_root_dir())
}

/// Safely load all user desktop state JSON files from an explicit `state_dir`.
pub fn load_user_desktop_state_from(state_dir: &Path) -> UserDesktopState {
    let language = read_json_or_default(&state_dir.join("language.json"));
    let appearance = read_json_or_default(&state_dir.join("appearance.json"));
    let wallpaper = read_json_or_default(&state_dir.join("wallpaper.json"));
    let performance = read_json_or_default(&state_dir.join("performance.json"));
    let power = read_json_or_default(&state_dir.join("power.json"));
    let night_light = read_json_or_default(&state_dir.join("night-light.json"));

    let raw_gpu: HashMap<String, LegacyGpuPrefItem> =
        read_json_or_default(&state_dir.join("gpu_app_prefs.json"));
    let gpu_app_prefs = raw_gpu
        .into_iter()
        .map(|(k, v)| (k, GpuLaunchMode::from_legacy_str(&v.mode)))
        .collect();

    UserDesktopState {
        language,
        appearance,
        wallpaper,
        performance,
        power,
        night_light,
        gpu_app_prefs,
    }
}

/// Idempotently migrate legacy `notification_history.json` into the SQLite WAL `notifications` table
/// while loading the user's `zh_CN`, `wallpaper.json`, `performance.json`, and `power.json` state.
/// Returns `(UserDesktopState, imported_notification_count)`.
pub fn load_and_migrate_legacy_state(
    state_dir: &Path,
    store: &StateStore,
) -> Result<(UserDesktopState, usize), AppsStoreError> {
    let desktop_state = load_user_desktop_state_from(state_dir);

    // Check migration sentinel first so subsequent boots never re-scan or duplicate legacy alerts.
    if store.get_meta(LEGACY_NOTIF_MIGRATION_KEY)?.is_some() {
        return Ok((desktop_state, 0));
    }

    let notif_path = state_dir.join("notification_history.json");
    let mut imported = 0_usize;
    if let Ok(bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&notif_path, 16 * 1024 * 1024, true)
        && let Ok(items) = serde_json::from_slice::<Vec<LegacyNotificationItem>>(&bytes)
    {
        for item in items.into_iter().rev() {
            let ts_ms = if item.timestamp > 0.0 {
                (item.timestamp * 1000.0) as i64
            } else {
                0
            };
            store.insert_notification(&NewNotification {
                external_id: item.id,
                app_name: item.app_name,
                app_icon: item.icon,
                summary: item.summary,
                body: item.body,
                category: item.category,
                urgency: item.urgency,
                actions: Vec::new(),
                timestamp_ms: ts_ms,
                read: true,
            })?;
            imported += 1;
        }
    }

    store.set_meta(LEGACY_NOTIF_MIGRATION_KEY, &imported.to_string())?;
    Ok((desktop_state, imported))
}
