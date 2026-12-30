//! Native mixed-media Wallpaper Engine backend worker for `niridesk-shell`.
//!
//! ## Submodules
//! - [`lifecycle`]: boot scan application and 1Hz health checks/late-mount retries.
//! - [`playlist_and_sync`]: playlist rotation, selection commands, and smart pause/mute sync.
//! - [`stage_bridge`]: `niridesk-stage` & `niridesk-wallpaperd` IPC forwarding and optical rail startup.
//! - [`helpers`]: mtime-guarded `wallpaper.json` reload (`fs_safe` bounded reads), split
//!   in-memory/blocking-disk item resolution, and render-action dispatch.
//!
//! Explicitly does NOT own Niri IPC sockets (`telemetry_workers/`), PipeWire control
//! (`audio_brightness.rs`), D-Bus services (`dbus_bridge/`), or cross-app theme files
//! (`launchers/`).
//!
//! ## Fault-Isolation & Sync Invariants
//! - Passive file notifications can only tighten audio and pause limits.
//!   New playback and playlist settings require a confirmed request.
//! - Disk fallback resolution releases the library `RwLock` before invoking
//!   `tokio::task::spawn_blocking` so filesystem I/O never blocks a Tokio worker thread.

mod helpers;
mod lifecycle;
mod playlist_and_sync;
mod prepare;
mod requests;
mod review;
mod stage_bridge;
mod topology;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use niridesk_ipc::PerfMode;
use niridesk_sys::{
    AudioController, AudioSnapshot, WallpaperBackendController, WallpaperItem,
    WallpaperLibrarySnapshot, WallpaperStateFile, scan_wallpaper_library,
};
use tokio::sync::{Notify, RwLock, mpsc, oneshot};

use crate::state::UiEvent;

#[cfg(test)]
pub(super) use self::helpers::{dispatch_wallpaper_render_action, resolve_wallpaper_item_for_path};
use self::helpers::{find_wallpaper_item_in_library, resolve_wallpaper_item_from_disk};

/// Read-only compositor, audio, and performance context needed when applying or syncing wallpapers.
pub(super) struct WallpaperEnv<'a> {
    pub(super) connected: Vec<String>,
    pub(super) primary_output: Option<String>,
    pub(super) primary_dims: Option<(u32, u32)>,
    pub(super) occluded: bool,
    pub(super) perf_mode: PerfMode,
    pub(super) gaming_pause_wallpaper: bool,
    pub(super) gaming_mute_wallpaper: bool,
    pub(super) audio: &'a AudioController,
    pub(super) audio_snap: &'a AudioSnapshot,
}

impl WallpaperEnv<'_> {
    /// Stage uses a connector as a layout hint. The player interprets that
    /// same field as an exclusive target, even though it creates a surface
    /// for every output. A global video choice must prepare *all* of them.
    fn global_target(&self, kind: niridesk_sys::WallpaperKind) -> Option<&str> {
        match kind {
            niridesk_sys::WallpaperKind::Video => None,
            _ => self.primary_output.as_deref(),
        }
    }
}

/// Stateful Tokio worker driving live/static wallpapers, playlists, and smart pause/mute.
pub(super) struct WallpaperWorker {
    controller: WallpaperBackendController,
    image_budget: Arc<tokio::sync::Semaphore>,
    library: Arc<RwLock<WallpaperLibrarySnapshot>>,
    pub(super) eof_notify: Arc<Notify>,
    pub(super) color_field_notify: Arc<Notify>,
    pub(super) stage_color_field_notify: Arc<Notify>,
    pub(super) stage_rail_event_notify: Arc<Notify>,
    pub(super) boot_rx: oneshot::Receiver<()>,
    pub(super) boot_done: bool,
    boot_retry_left: u8,
    last_wp_mtime: Option<SystemTime>,
    topology: topology::Recovery,
    layout_revision: Option<[u8; 32]>,
    presented: Option<niridesk_sys::wallpaper_engine::WallpaperSelectionEntry>,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl WallpaperWorker {
    /// Spawn initial background wallpaper library scan (unless `ephemeral`) and initialize state.
    pub(super) fn start(ephemeral: bool, ui_tx: &mpsc::UnboundedSender<UiEvent>) -> Self {
        // Old runtime PID files cannot establish ownership. The controller
        // verifies a live endpoint before attaching to a surviving renderer.
        let mut controller = if ephemeral {
            WallpaperBackendController::new(
                PathBuf::from("/dev/null"),
                WallpaperStateFile::default(),
            )
        } else {
            WallpaperBackendController::from_default_state()
        };
        if ephemeral {
            // Never spawn, connect to, or shut down a host `niridesk-stage` daemon in tests.
            controller.set_stage_enabled(false);
        }
        let eof_notify = controller.wallpaperd_eof_notifier();
        let color_field_notify = controller.wallpaperd_color_field_notifier();
        let stage_color_field_notify = controller.stage_color_field_notifier();
        let stage_rail_event_notify = controller.stage_rail_event_notifier();
        let library = Arc::new(RwLock::new(WallpaperLibrarySnapshot::default()));
        let (boot_tx, boot_rx) = oneshot::channel::<()>();

        if !ephemeral {
            let init_state = controller.state().clone();
            let lib_slot = Arc::clone(&library);
            tokio::spawn(async move {
                if let Ok(scanned) =
                    tokio::task::spawn_blocking(move || scan_wallpaper_library(&init_state, &[]))
                        .await
                {
                    *lib_slot.write().await = scanned;
                    let _ = boot_tx.send(());
                }
            });
        } else {
            drop(boot_tx);
        }

        Self {
            controller,
            image_budget: Arc::new(tokio::sync::Semaphore::new(1)),
            library,
            eof_notify,
            color_field_notify,
            stage_color_field_notify,
            stage_rail_event_notify,
            boot_rx,
            boot_done: ephemeral,
            boot_retry_left: if ephemeral { 0 } else { 2 },
            last_wp_mtime: None,
            topology: topology::Recovery::default(),
            layout_revision: None,
            presented: None,
            ephemeral,
            ui_tx: ui_tx.clone(),
        }
    }

    /// Resolve a wallpaper item and its assets directory without holding the library `RwLock`
    /// across blocking filesystem fallback I/O.
    async fn resolve_item_and_assets(
        &self,
        raw_path: &str,
    ) -> (Option<WallpaperItem>, Option<PathBuf>) {
        let (mem_hit, assets_dir) = {
            let lib = self.library.read().await;
            (
                find_wallpaper_item_in_library(raw_path, &lib),
                lib.assets_dir.clone(),
            )
        };
        // A catalog key is evidence about a file, never permission to
        // replace an explicit file with its containing project. An old
        // project entry must resolve to the same kind and media path.
        let key = if std::path::Path::new(raw_path).is_absolute() {
            raw_path.to_owned()
        } else if let Some(item) = &mem_hit {
            item.canonical_key.clone()
        } else {
            return (None, assets_dir);
        };
        let state = self.controller.state().clone();
        let Ok(permit) = self.image_budget.clone().try_acquire_owned() else {
            return (None, assets_dir);
        };
        let worker = tokio::task::spawn_blocking(move || {
            let _guard = permit;
            let item = resolve_wallpaper_item_from_disk(&key, &state)?;
            if let Some(expected) = mem_hit && (expected.kind != item.kind
                || expected.media_path.as_os_str() != item.media_path.as_os_str()) {
                return None;
            }
            Some(item)
        });
        let disk_hit = tokio::time::timeout(Duration::from_millis(900), worker)
            .await.ok().and_then(Result::ok).flatten();
        (disk_hit, assets_dir)
    }

    pub(super) async fn on_screen_locked_changed(&mut self, locked: bool) {
        let _ = self.controller.set_screen_locked(locked).await;
    }

    pub(super) async fn shutdown(&mut self) {
        if !self.ephemeral {
            let _ = tokio::time::timeout(
                Duration::from_millis(650),
                self.controller.shutdown_on_exit(),
            )
            .await;
        }
    }
}
