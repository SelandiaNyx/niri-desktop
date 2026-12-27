//! Locale and clock/system timezone persistence (`language.json`) plus `timedate1`
//! switching and live shell IPC broadcasts.
//!
//! - **Owns**: `StudioRuntime` methods for persisting and broadcasting `UiLocale`,
//!   clock timezone preferences, and applying OS system timezone changes via Polkit.
//! - **Does NOT own**: Theme or `appearance.json` persistence (`theme_sync.rs`), shell
//!   dock/rail/stage settings (`shell_prefs.rs`), or timezone list enumeration (`hydrate.rs`).
//! - **Safety & Concurrency**: Returns localized preview errors or skips writes/IPC in
//!   `read_only_mode`, serializes `language.json` writes under `theme_write_lock`, bounds
//!   IPC timeouts to `500ms`, and avoids `.unwrap()`/`.expect()` in production paths.

use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::{LanguageConfigFile, read_system_timezone, set_system_timezone};

use crate::runtime::init_and_ipc::StudioRuntime;
use crate::runtime::theme_config::ActiveThemeConfig;

/// Trim an optional clock timezone string, collapsing empty/blank values to `None`.
pub(super) fn normalize_clock_timezone(timezone: Option<&str>) -> Option<String> {
    timezone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Build `DaemonRequest::SetClockTimezone` with trimmed timezone (`None` when blank or synced).
pub(super) fn build_clock_timezone_request(
    sync_with_system: bool,
    timezone: Option<&str>,
) -> DaemonRequest {
    DaemonRequest::SetClockTimezone {
        sync_with_system,
        timezone: if sync_with_system {
            None
        } else {
            normalize_clock_timezone(timezone)
        },
    }
}

impl StudioRuntime {
    /// Persist `UiLocale` to `language.json` and send `DaemonRequest::SetLocale` serialized under
    /// `theme_write_lock` (avoiding concurrent dual-spawn writes against `appearance.json`).
    pub fn persist_and_broadcast_locale(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let locale = cfg.locale;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.ui_language = locale.as_code().to_string();
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving ui_language");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetLocale { locale }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetLocale IPC failed");
            }
        });
    }

    /// Persist status-bar/calendar/lockscreen clock timezone settings to `language.json` and
    /// immediately push `DaemonRequest::SetClockTimezone` to `niridesk-shell`.
    pub fn persist_and_broadcast_clock_timezone(
        &self,
        sync_with_system: bool,
        timezone: Option<String>,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            let normalized_tz = normalize_clock_timezone(timezone.as_deref());
            lang_cfg.clock_sync_system_tz = sync_with_system;
            if let Some(ref tz) = normalized_tz {
                lang_cfg.clock_timezone = tz.clone();
            }
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving clock timezone");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    build_clock_timezone_request(sync_with_system, normalized_tz.as_deref()),
                ),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetClockTimezone IPC failed");
            }
        });
    }

    /// Switch the OS system timezone via `org.freedesktop.timedate1` (interactive Polkit prompt)
    /// and notify `niridesk-shell` to refresh its clock if synced with system timezone.
    pub fn apply_system_timezone_async<F>(
        &self,
        target_tz: String,
        clock_sync_system_tz: bool,
        clock_tz: Option<String>,
        on_done: F,
    ) where
        F: FnOnce(Result<String, String>) + 'static,
    {
        if self.read_only_mode {
            let loc = self.theme_state.borrow().locale;
            let msg = match loc {
                UiLocale::ZhCn => "预览模式：已跳过系统时区变更。",
                UiLocale::EnUs => "Preview mode: skipped system timezone change.",
            };
            on_done(Err(msg.to_string()));
            return;
        }
        let sock = self.socket_path.clone();
        self.spawn_on_main(
            async move {
                set_system_timezone(&target_tz)
                    .await
                    .map_err(|e| e.to_string())?;
                let live_tz = read_system_timezone();
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(
                        &sock,
                        build_clock_timezone_request(clock_sync_system_tz, clock_tz.as_deref()),
                    ),
                )
                .await;
                Ok(live_tz)
            },
            on_done,
        );
    }
}
