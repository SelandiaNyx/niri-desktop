//! Full desktop reloads read selected JSON files on the existing storage
//! worker, after preceding preference writes. No desktop-wide migration or
//! GPU scanning. Validation must finish before changing GTK, clocks or audio.

use super::document::LIMIT;
use crate::daemon::ShellCoordinator;
use crate::daemon::theme_engine::schedule_deferred_theme_housekeeping;
use crate::daemon::theme_engine::types::sync_appearance_fonts_from_disk;
use crate::state::ClockZone;
use niridesk_ipc::{DaemonResponse, ErrorCode};
use niridesk_sys::apps_and_store::state_store::{MigratedAppearanceState, MigratedNightLightState};
use niridesk_sys::fs_safe::{effective_uid, transaction::Directory};
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, WallpaperDisplayPrefs, WallpaperStateFile,
};
use std::io::{self, ErrorKind};
use std::path::Path;
use tokio::sync::oneshot;

/// A full reload must not acknowledge the old state while its disk read is
/// pending. If a queue reservation fails, release the caller with an error.
#[derive(Default)]
pub(in crate::daemon) struct Reply(pub(in crate::daemon) Option<oneshot::Sender<DaemonResponse>>);

impl Reply {
    pub(in crate::daemon) fn finish(mut self, response: DaemonResponse) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(response);
        }
    }

    pub(in crate::daemon) fn rejected(self) {
        self.finish(DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable,
            message: "configuration request superseded".into(),
        });
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(DaemonResponse::Error {
                code: ErrorCode::SubsystemUnavailable,
                message: "configuration worker unavailable".into(),
            });
        }
    }
}

pub(in crate::daemon::theme_engine) struct Desktop {
    pub full_reload: bool,
    pub app: AppearanceConfigFile,
    pub projection: MigratedAppearanceState,
    pub language: Option<(LanguageConfigFile, ClockZone)>,
    pub night: Option<MigratedNightLightState>,
    pub wallpaper: Option<WallpaperDisplayPrefs>,
}

impl Desktop {
    /// The revision comes from a checked Studio readback. Comparing the
    /// exact document also rejects replacement with byte-identical content.
    /// Narrow reload never opens other domains or probes the current clock.
    pub(super) fn appearance(root: &Path, revision: Option<[u8; 32]>) -> io::Result<Self> {
        let doc = niridesk_sys::AppearanceDocument::open_in(root)?;
        if revision.is_some_and(|expected| expected != doc.revision()) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let app = doc.values().clone();
        let mut projection: MigratedAppearanceState =
            serde_json::from_value(serde_json::to_value(&app)?)?;
        sync_appearance_fonts_from_disk(&mut projection, &app);
        doc.check_current()?;
        Ok(Self {
            full_reload: false,
            app,
            projection,
            language: None,
            night: None,
            wallpaper: None,
        })
    }

    pub(super) fn load(root: &Path, wallpaper_path: Option<&str>) -> io::Result<Self> {
        let dir = Directory::open(root, effective_uid())?;
        let appearance = Self::appearance(root, None)?;
        // A damaged optional file must not reset that domain to defaults or
        // block a valid theme. Its current live projection remains untouched.
        let language = niridesk_sys::LanguageDocument::open_in(root)
            .ok()
            .map(|doc| doc.values().clone())
            .and_then(|language| {
                let zone = if language.clock_sync_system_tz {
                    ClockZone::system()
                } else {
                    ClockZone::custom(&language.clock_timezone)?
                };
                Some((language, zone))
            });
        let night = niridesk_sys::NightLightDocument::open_in(root)
            .ok()
            .map(|doc| doc.values());
        let wallpaper = WallpaperStateFile::load_from(&root.join("wallpaper.json"))
            .ok()
            .map(|state| {
                let key = state
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(wallpaper_path);
                state.effective_display_for(key)
            });
        dir.verify()?;
        Ok(Self {
            full_reload: true,
            language,
            night,
            wallpaper,
            ..appearance
        })
    }
}

impl ShellCoordinator {
    pub(in crate::daemon) fn queue_desktop_reload(&mut self, reply: Reply) -> Result<(), String> {
        let revision = self.preferences.barrier();
        let clock_revision = self.preferences.clock.advance();
        let night_revision = self.preferences.night.advance();
        let wallpaper = self.model.snapshot.wallpaper_path.clone();
        let wallpaper_epoch = self.wallpaper_color_gen;
        let queued = self.model.store.port.submit(
            // Appearance, language and night light are 256 KiB each.
            // Wallpaper state has its own 4 MiB cap.
            LIMIT * 3 + 4 * 1024 * 1024,
            move |_| Desktop::load(&niridesk_sys::state_root_dir(), wallpaper.as_deref()),
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if guard.model.ephemeral || !guard.preferences.reload.current(revision) {
                    reply.rejected();
                    return;
                }
                let mut partial = false;
                let mut loaded_clock = false;
                let mut loaded_night = false;
                let applied = result
                    .map_err(|_| "invalid appearance document".to_owned())
                    .and_then(|mut desktop| {
                        loaded_clock = desktop.language.is_some();
                        partial = desktop.language.is_none()
                            || desktop.night.is_none()
                            || desktop.wallpaper.is_none();
                        if !guard.preferences.night.current(night_revision) {
                            desktop.night = None;
                        }
                        loaded_night = desktop.night.is_some();
                        if guard.wallpaper_color_gen != wallpaper_epoch {
                            desktop.wallpaper = None;
                        }
                        guard.apply_prepared_theme(Default::default(), Some(desktop))
                    });
                if applied.is_err() {
                    guard.storage_warning(
                        "未能重载外观配置，已保留当前设置。",
                        "Could not reload appearance settings. Current settings were kept.",
                    );
                    reply.finish(DaemonResponse::Error {
                        code: ErrorCode::InvalidArgument,
                        message: "appearance reload failed".into(),
                    });
                    return;
                }
                if loaded_night {
                    guard.preferences.accept_night(night_revision);
                }
                if loaded_clock {
                    guard.preferences.accept_clock(clock_revision);
                }
                if partial {
                    guard.storage_warning(
                        "部分配置读取失败，相关设置保持不变。",
                        "Some preferences could not be read. Their current values were kept.",
                    );
                }
                let current = &guard.model.snapshot;
                let message = format!(
                    "theme={} dark={} edge={} locale={}",
                    current.active_theme_preset,
                    current.dark_mode,
                    current.rail_edge.as_slug(),
                    current.locale.as_code(),
                );
                drop(guard);
                schedule_deferred_theme_housekeeping(coord);
                super::super::solar_scheduler::reload_schedule(coord);
                reply.finish(DaemonResponse::Ack { message });
            },
        );
        if queued {
            Ok(())
        } else {
            self.storage_busy();
            Err("configuration worker unavailable".into())
        }
    }
}
