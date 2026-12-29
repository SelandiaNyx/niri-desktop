//! One serial worker for language.json. An explicit CLI change is committed
//! and read back before its RPC can succeed. Studio reloads are read-only,
//! independent of appearance.json, and never replace its undo receipt.
//! Filesystem and GLib zoneinfo work stay entirely off the GTK thread.

use std::{io, path::Path};

use niridesk_design::tr;
use niridesk_ipc::{DaemonEvent, DaemonResponse, ErrorCode, UiLocale};
use niridesk_sys::{LanguageConfigFile, LanguageDocument};

use super::{Reply, document::LIMIT};
use crate::daemon::ShellCoordinator;
use crate::daemon::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use crate::state::ClockZone;

pub(in crate::daemon) enum LanguageTask {
    Reload,
    Locale(UiLocale),
    Clock {
        sync_with_system: bool,
        timezone: Option<String>,
    },
}

impl LanguageTask {
    fn target(&self) -> io::Result<Option<&str>> {
        match self {
            Self::Clock {
                sync_with_system: false,
                timezone,
            } => timezone
                .as_deref()
                .map(Some)
                .ok_or(io::ErrorKind::InvalidInput.into()),
            _ => Ok(None),
        }
    }

    pub(super) fn execute(
        &self,
        root: &Path,
        previous: UiLocale,
        clock: Option<&str>,
    ) -> io::Result<LanguageConfigFile> {
        let current = LanguageDocument::open_in(root)?;
        let saved = match self {
            Self::Reload => current,
            Self::Locale(locale) => current.set_locale(previous, *locale)?,
            Self::Clock { .. } => current.set_clock(clock, self.target()?)?,
        };
        Ok(saved.values().clone())
    }

    fn prepare(
        &self,
        preview: bool,
        previous: UiLocale,
        clock: Option<&str>,
    ) -> io::Result<(UiLocale, ClockZone)> {
        if preview {
            // The test/preview daemon never opens user state or sends edits
            // to the real session. Only its own clock projection may change.
            if !matches!(self, Self::Clock { .. }) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let zone = match self.target()? {
                Some(tz) => ClockZone::custom(tz).ok_or(io::ErrorKind::InvalidInput)?,
                None => ClockZone::system(),
            };
            return Ok((previous, zone));
        }
        let values = self.execute(&niridesk_sys::state_root_dir(), previous, clock)?;
        let locale = UiLocale::from_code(&values.ui_language);
        // Missing custom tzdata must not block an unrelated locale change.
        // Match startup's safe fallback without rewriting the preferred zone.
        let zone = values
            .effective_clock_timezone()
            .and_then(ClockZone::custom)
            .unwrap_or_else(ClockZone::system);
        Ok((locale, zone))
    }
}

impl ShellCoordinator {
    pub(in crate::daemon) fn queue_language(&mut self, action: LanguageTask, reply: Reply) {
        let locale_request = matches!(action, LanguageTask::Locale(_));
        let ephemeral = self.model.ephemeral;
        let previous = self.model.snapshot.locale;
        let clock = self.model.snapshot.clock_timezone.clone();
        let token = self.preferences.clock.advance();
        self.preferences.barrier();
        let accepted = self.model.store.port.submit(
            LIMIT * 2,
            move |_| action.prepare(ephemeral, previous, clock.as_deref()),
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if ephemeral != guard.model.ephemeral {
                    reply.rejected();
                    return;
                }
                let (locale, zone) = match result {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        let (code, message) = match error.kind() {
                            io::ErrorKind::InvalidInput => (ErrorCode::InvalidArgument, tr(previous, "时区无效。", "Invalid time zone.")),
                            io::ErrorKind::AlreadyExists => (ErrorCode::SubsystemUnavailable, tr(previous, "语言或时钟设置已变更。", "Language or clock settings changed.")),
                            _ => (ErrorCode::SubsystemUnavailable, tr(previous, "无法核实语言与时钟设置。", "Could not verify language and clock settings.")),
                        };
                        if reply.0.is_none() {
                            guard.storage_warning(
                                "未能确认语言与时钟设置。请重新载入后再试。",
                                "Could not verify language and clock settings. Reload and try again.",
                            );
                        }
                        reply.finish(DaemonResponse::Error { code, message: message.into() });
                        return;
                    }
                };
                if !guard.preferences.accept_clock(token) {
                    reply.rejected();
                    return;
                }
                let locale_changed = guard.model.snapshot.locale != locale;
                if locale_changed {
                    // The committed projection is authoritative. Seed the
                    // theme's previous value before applying it, so its
                    // legacy persistence branch sees an empty locale edit.
                    let old = std::mem::replace(
                        &mut guard.model.user_state.language.ui_language,
                        locale.as_code().to_owned(),
                    );
                    if guard.apply_theme_and_settings_live(ThemeUpdateParams {
                        locale: Some(locale), ..ThemeUpdateParams::default()
                    }).is_err() {
                        guard.model.user_state.language.ui_language = old;
                        reply.finish(DaemonResponse::Error {
                            code: ErrorCode::SubsystemUnavailable,
                            message: tr(previous, "界面语言刷新失败。", "Could not refresh the interface language.").into(),
                        });
                        return;
                    }
                }
                guard.preferences.system_clock.advance();
                guard.model.snapshot.clock_sync_system_tz = zone.selected.is_none();
                guard.model.snapshot.clock_timezone = zone.selected.clone();
                zone.install();
                let clock_response = guard.refresh_clock_zone();
                // The CLI's human formatter consumes exactly "locale=<tag>".
                // Keep the legacy response grammar on both mutation routes.
                let response = if locale_request {
                    DaemonResponse::Ack { message: format!("locale={}", locale.as_code()) }
                } else { clock_response };
                drop(guard);
                if locale_changed { schedule_deferred_theme_housekeeping(coord); }
                reply.finish(response);
            },
        );
        if !accepted {
            self.storage_warning(
                "存储繁忙，未能更新语言与时钟。请稍后重试。",
                "Storage is busy. Language and clock settings were not updated. Try again later.",
            );
        }
    }

    pub(in crate::daemon) fn refresh_clock_zone(&mut self) -> DaemonResponse {
        self.rail.refresh_clock();
        self.sync_stage_rail_if_changed();
        if self.is_notif_drawer_open() {
            self.notif_drawer.sync_from_model(&self.model);
        } else {
            self.notif_drawer_dirty = true;
        }
        let _ = self.event_tx.send(DaemonEvent::StateUpdated(Box::new(
            self.model.snapshot.clone(),
        )));
        DaemonResponse::Ack {
            message: format!(
                "clock_sync_system_tz={} clock_timezone={}",
                self.model.snapshot.clock_sync_system_tz,
                self.model
                    .snapshot
                    .clock_timezone
                    .as_deref()
                    .unwrap_or("system")
            ),
        }
    }
}
