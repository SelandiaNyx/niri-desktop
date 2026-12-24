//! Native mixed-media Wallpaper Engine backend worker for `niridesk-shell`.
//!
//! ## Submodules
//! - [`stage_bridge`]: `niridesk-stage` & `niridesk-wallpaperd` IPC forwarding and optical rail startup.
//! - [`helpers`]: mtime-guarded `wallpaper.json` reload, split in-memory/blocking-disk item
//!   resolution, and render-action dispatch.
//!
//! Explicitly does NOT own Niri IPC sockets (`telemetry_workers/`), PipeWire control
//! (`audio_brightness.rs`), D-Bus services (`dbus_bridge.rs`), or cross-app theme files
//! (`launchers.rs`).
//!
//! ## Fault-Isolation & Sync Invariants
//! - `niridesk-wallpaperd` EOF notifications and 30s playlist ticks both reload `wallpaper.json`
//!   if its mtime changed so edits saved in `niridesk-studio` take effect immediately.
//! - Disk fallback resolution releases the library `RwLock` before invoking
//!   `tokio::task::spawn_blocking` so filesystem I/O never blocks a Tokio worker thread.

mod helpers;
mod stage_bridge;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use niridesk_ipc::PerfMode;
use niridesk_sys::{
    AudioController, AudioSnapshot, WallpaperBackendController, WallpaperItem, WallpaperKind,
    WallpaperLibraryFilter, WallpaperLibrarySnapshot, WallpaperStateFile, scan_wallpaper_library,
};
use tokio::sync::{Notify, RwLock, mpsc, oneshot};

use crate::state::UiEvent;

pub(super) use self::helpers::dispatch_wallpaper_render_action;
#[cfg(test)]
pub(super) use self::helpers::resolve_wallpaper_item_for_path;
use self::helpers::{
    current_unix_ms, find_wallpaper_item_in_library, resolve_wallpaper_item_from_disk,
    sync_wp_controller_prefs_from_disk_if_changed,
};

/// Read-only compositor, audio, and performance context needed when applying or syncing wallpapers.
pub(super) struct WallpaperEnv<'a> {
    pub(super) primary_output: Option<String>,
    pub(super) primary_dims: Option<(u32, u32)>,
    pub(super) occluded: bool,
    pub(super) perf_mode: PerfMode,
    pub(super) gaming_pause_wallpaper: bool,
    pub(super) gaming_mute_wallpaper: bool,
    pub(super) audio: &'a AudioController,
    pub(super) audio_snap: &'a AudioSnapshot,
}

/// Stateful Tokio worker driving live/static wallpapers, playlists, and smart pause/mute.
pub(super) struct WallpaperWorker {
    controller: WallpaperBackendController,
    library: Arc<RwLock<WallpaperLibrarySnapshot>>,
    pub(super) eof_notify: Arc<Notify>,
    pub(super) color_field_notify: Arc<Notify>,
    pub(super) stage_color_field_notify: Arc<Notify>,
    pub(super) stage_rail_event_notify: Arc<Notify>,
    pub(super) boot_rx: oneshot::Receiver<()>,
    pub(super) boot_done: bool,
    boot_retry_left: u8,
    last_wp_mtime: Option<SystemTime>,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl WallpaperWorker {
    /// Spawn initial background wallpaper library scan (unless `ephemeral`) and initialize state.
    pub(super) fn start(ephemeral: bool, ui_tx: &mpsc::UnboundedSender<UiEvent>) -> Self {
        if !ephemeral {
            WallpaperBackendController::reap_stale_managed_renderer();
        }
        let mut controller = if ephemeral {
            WallpaperBackendController::new(PathBuf::from("/dev/null"), WallpaperStateFile::default())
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
            library,
            eof_notify,
            color_field_notify,
            stage_color_field_notify,
            stage_rail_event_notify,
            boot_rx,
            boot_done: ephemeral,
            boot_retry_left: if ephemeral { 0 } else { 2 },
            last_wp_mtime: None,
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
        if mem_hit.is_some() {
            return (mem_hit, assets_dir);
        }
        let raw_owned = raw_path.to_string();
        let state_clone = self.controller.state().clone();
        let disk_hit = tokio::task::spawn_blocking(move || {
            resolve_wallpaper_item_from_disk(&raw_owned, &state_clone)
        })
        .await
        .ok()
        .flatten();
        (disk_hit, assets_dir)
    }

    pub(super) async fn on_screen_locked_changed(&mut self, locked: bool) {
        let _ = self.controller.set_screen_locked(locked).await;
    }

    /// Apply persisted wallpaper selection once the initial background library scan completes.
    pub(super) async fn on_boot_scan_ready(&mut self, env: &WallpaperEnv<'_>) {
        self.boot_done = true;
        let Some(sel) = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .cloned()
        else {
            self.boot_retry_left = 0;
            return;
        };
        if sel.path.is_empty() {
            self.boot_retry_left = 0;
            return;
        }

        let (item_opt, assets_dir) = self.resolve_item_and_assets(&sel.path).await;
        if let Some(item) = item_opt {
            let eff_disp = self.controller.state().effective_display_for_output(
                Some(&item.canonical_key),
                env.primary_output.as_deref(),
            );
            let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
            if !self.ephemeral {
                match self
                    .controller
                    .apply_wallpaper_for_output(
                        &item,
                        env.primary_output.as_deref(),
                        env.primary_dims,
                        assets_dir.as_deref(),
                    )
                    .await
                {
                    Ok(act) => {
                        self.boot_retry_left = 0;
                        dispatch_wallpaper_render_action(act, &self.ui_tx);
                        if item.kind != WallpaperKind::Image {
                            let _ = self
                                .controller
                                .sync_smart_mute(
                                    env.audio,
                                    env.audio_snap,
                                    env.perf_mode,
                                    env.gaming_mute_wallpaper,
                                )
                                .await;
                        }
                    }
                    Err(err) if item.kind == WallpaperKind::Image => {
                        tracing::warn!(
                            ?err,
                            "boot static wallpaper apply failed; keeping GTK4 backdrop"
                        );
                        self.boot_retry_left = 0;
                        let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                            image_path: Some(item.media_path),
                            external_active: false,
                            fallback_notice: None,
                        });
                    }
                    Err(_) => {}
                }
            } else {
                self.boot_retry_left = 0;
                let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                    image_path: Some(item.media_path),
                    external_active: false,
                    fallback_notice: None,
                });
            }
        }
    }

    /// Instant zero-latency playlist advancement when `niridesk-wallpaperd` pushes `VideoEof`.
    pub(super) async fn on_eof_notified(&mut self, env: &WallpaperEnv<'_>) {
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        if self.controller.poll_video_playback_finished().await {
            self.advance_playlist_once(env).await;
        }
    }

    /// 1Hz health check: retries late-mounted volumes at boot, reaps exited renderers, applies
    /// live auto-fit once mpv reports decoded dimensions, and advances finished finite videos.
    pub(super) async fn on_health_tick(&mut self, env: &WallpaperEnv<'_>) {
        // Retry late-mounted volumes (e.g. `/mnt/games`) right after reboot if live selection failed initial scan.
        if self.boot_done && self.boot_retry_left > 0 && !self.controller.has_external_renderer() {
            self.boot_retry_left = self.boot_retry_left.saturating_sub(1);
            if let Some(sel) = self
                .controller
                .state()
                .effective_selection_for_output(env.primary_output.as_deref())
                .cloned()
                && sel.mode == "live"
                && !sel.path.is_empty()
            {
                let retry_state = self.controller.state().clone();
                if let Ok(scanned) =
                    tokio::task::spawn_blocking(move || scan_wallpaper_library(&retry_state, &[]))
                        .await
                {
                    *self.library.write().await = scanned;
                }
                let (item_opt, assets_dir) = self.resolve_item_and_assets(&sel.path).await;
                if let Some(item) = item_opt {
                    let eff_disp = self.controller.state().effective_display_for_output(
                        Some(&item.canonical_key),
                        env.primary_output.as_deref(),
                    );
                    let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                    if let Ok(act) = self
                        .controller
                        .apply_wallpaper_for_output(
                            &item,
                            env.primary_output.as_deref(),
                            env.primary_dims,
                            assets_dir.as_deref(),
                        )
                        .await
                    {
                        self.boot_retry_left = 0;
                        dispatch_wallpaper_render_action(act, &self.ui_tx);
                    }
                }
            } else {
                self.boot_retry_left = 0;
            }
        }

        let mut advance_on_video_finish = false;
        if let Some((fallback, clean_video_eof)) =
            self.controller.poll_external_renderer_exited_with_status()
        {
            if clean_video_eof && self.controller.state().playlist.is_finite_playback() {
                advance_on_video_finish = true;
            } else {
                let _ = self.ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                    image_path: fallback,
                    external_active: false,
                    fallback_notice: None,
                });
            }
        } else if self.controller.has_external_renderer() {
            let _ = self
                .controller
                .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
                .await;
            if self.controller.poll_video_playback_finished().await {
                advance_on_video_finish = true;
            }
        }

        if advance_on_video_finish {
            self.advance_playlist_once(env).await;
        }

        if self.controller.poll_stage_rail_exited() {
            tracing::warn!(
                "niridesk-stage --role full exited unexpectedly; falling back to GTK4 SpatialRailSurface"
            );
            let _ = self
                .ui_tx
                .send(UiEvent::StageRailStateChanged { active: false });
        }
    }

    /// 30s playlist scheduler tick: picks up Studio playlist edits and rotates due wallpapers.
    pub(super) async fn on_playlist_tick(&mut self, env: &WallpaperEnv<'_>) {
        let prev_finite = self.controller.state().playlist.is_finite_playback();
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        if self.controller.state().playlist.is_finite_playback() != prev_finite {
            let _ = self.controller.apply_display_live(env.primary_dims).await;
        }

        let now_ms = current_unix_ms();
        let (next_item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .poll_playlist_due(now_ms, &lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        if let Some(next_item) = next_item_opt {
            self.apply_item_and_sync(&next_item, assets_dir.as_deref(), env, false)
                .await;
        }
    }

    pub(super) async fn cycle_next(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let (next_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        if let Some(item) = next_opt {
            self.apply_item_and_sync(&item, assets_dir.as_deref(), env, true)
                .await;
        }
    }

    pub(super) async fn apply_path(&mut self, path: &str, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let (item_opt, assets_dir) = self.resolve_item_and_assets(path).await;
        if let Some(item) = item_opt {
            self.apply_item_and_sync(&item, assets_dir.as_deref(), env, true)
                .await;
        }
    }

    pub(super) async fn reload_display(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let sel_key = self
            .controller
            .state()
            .effective_selection_for_output(env.primary_output.as_deref())
            .map(|s| s.path.clone());
        let eff_disp = self
            .controller
            .state()
            .effective_display_for_output(sel_key.as_deref(), env.primary_output.as_deref());
        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
        let _ = self.controller.apply_display_live(env.primary_dims).await;
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
        let _ = self
            .controller
            .sync_smart_mute(
                env.audio,
                env.audio_snap,
                env.perf_mode,
                env.gaming_mute_wallpaper,
            )
            .await;
    }

    pub(super) async fn sync_on_outputs_changed(
        &mut self,
        dims_changed: bool,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral {
            return;
        }
        if dims_changed && self.controller.has_external_renderer() {
            let _ = self.controller.apply_display_live(env.primary_dims).await;
        }
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
    }

    pub(super) async fn sync_on_niri_live(
        &mut self,
        perf_transitioned: bool,
        env: &WallpaperEnv<'_>,
    ) {
        if self.ephemeral {
            return;
        }
        if perf_transitioned {
            let _ = self
                .controller
                .sync_smart_mute(
                    env.audio,
                    env.audio_snap,
                    env.perf_mode,
                    env.gaming_mute_wallpaper,
                )
                .await;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
    }

    pub(super) async fn sync_on_audio_snap(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        sync_wp_controller_prefs_from_disk_if_changed(
            &mut self.controller,
            &mut self.last_wp_mtime,
        )
        .await;
        let _ = self
            .controller
            .sync_smart_mute(
                env.audio,
                env.audio_snap,
                env.perf_mode,
                env.gaming_mute_wallpaper,
            )
            .await;
    }

    pub(super) async fn sync_on_perf_applied(&mut self, env: &WallpaperEnv<'_>) {
        if self.ephemeral {
            return;
        }
        let _ = self
            .controller
            .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
            .await;
        let _ = self
            .controller
            .sync_smart_mute(
                env.audio,
                env.audio_snap,
                env.perf_mode,
                env.gaming_mute_wallpaper,
            )
            .await;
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

    async fn advance_playlist_once(&mut self, env: &WallpaperEnv<'_>) -> bool {
        let (next_item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                self.controller
                    .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
                    .cloned(),
                lib.assets_dir.clone(),
            )
        };
        let Some(next_item) = next_item_opt else {
            return false;
        };
        self.apply_item_and_sync(&next_item, assets_dir.as_deref(), env, true)
            .await
    }

    async fn apply_item_and_sync(
        &mut self,
        item: &WallpaperItem,
        assets_dir: Option<&Path>,
        env: &WallpaperEnv<'_>,
        record_playlist_step: bool,
    ) -> bool {
        if record_playlist_step {
            self.controller.note_playlist_step(current_unix_ms());
        }
        let eff_disp = self.controller.state().effective_display_for_output(
            Some(&item.canonical_key),
            env.primary_output.as_deref(),
        );
        let _ = self.ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
        if let Ok(act) = self
            .controller
            .apply_wallpaper_for_output(
                item,
                env.primary_output.as_deref(),
                env.primary_dims,
                assets_dir,
            )
            .await
        {
            dispatch_wallpaper_render_action(act, &self.ui_tx);
            let _ = self
                .controller
                .sync_smart_pause(env.occluded, env.perf_mode, env.gaming_pause_wallpaper)
                .await;
            let _ = self
                .controller
                .sync_smart_mute(
                    env.audio,
                    env.audio_snap,
                    env.perf_mode,
                    env.gaming_mute_wallpaper,
                )
                .await;
            return true;
        }
        false
    }
}
