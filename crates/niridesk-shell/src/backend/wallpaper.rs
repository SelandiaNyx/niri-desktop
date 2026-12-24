//! Native mixed-media Wallpaper Engine backend worker for `niridesk-shell`.
//!
//! Coordinates `WallpaperBackendController` (`niridesk-stage` static / `niridesk-wallpaperd` video /
//! `linux-wallpaperengine` scene fallback / GTK static crossfade), background library scanning,
//! late-mounted volume retry after reboot, zero-latency `VideoEof` playlist advance, timed
//! playlist rotation, smart occlusion pause, smart audio mute, and local/Workshop item resolution.
//!
//! Explicitly does NOT own Niri IPC sockets (`telemetry_workers.rs`), PipeWire control
//! (`audio_brightness.rs`), D-Bus services (`dbus_bridge.rs`), or cross-app theme files
//! (`launchers.rs`).
//!
//! ## Fault-Isolation & Sync Invariants
//! - `niridesk-wallpaperd` EOF notifications and 30s playlist ticks both reload `wallpaper.json`
//!   if its mtime changed so edits saved in `niridesk-studio` take effect immediately.
//! - Uses [`WallpaperEnv`] borrowed from `TelemetryState` and `AudioBrightnessState` so display
//!   geometry, occlusion, performance mode, and audio state stay cleanly decoupled.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use niridesk_ipc::PerfMode;
use niridesk_sys::{
    AspectCategory, AudioController, AudioSnapshot, WallpaperBackendController, WallpaperItem,
    WallpaperKind, WallpaperLibraryFilter, WallpaperLibrarySnapshot, WallpaperRenderAction,
    WallpaperResolution, WallpaperSource, WallpaperStateFile, parse_workshop_project_dir,
    scan_wallpaper_library, sha256_hex,
};
use tokio::sync::{Notify, RwLock, mpsc, oneshot};

use crate::state::UiEvent;

use super::file_mtime_if_changed;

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

        let (item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                resolve_wallpaper_item_for_path(&sel.path, &lib, self.controller.state()),
                lib.assets_dir.clone(),
            )
        };
        if let Some(item) = item_opt {
            let eff_disp = self
                .controller
                .state()
                .effective_display_for_output(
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

    /// Forward `niridesk-wallpaperd` first-frame / static `ColorFieldUpdated` event to the GTK loop.
    pub(super) fn on_color_field_notified(&self) {
        if let Some(niridesk_sys::WallpaperdEvent::ColorFieldUpdated {
            path,
            seeds_hex,
            edge_luma_p95_permille,
            mean_luma_permille,
            scene_cut,
            ..
        }) = self.controller.take_latest_color_field()
            && !seeds_hex.is_empty()
        {
            let _ = self.ui_tx.send(UiEvent::WallpaperColorFieldReady {
                generation: None,
                path,
                seeds_hex,
                edge_luma_p95_permille: Some(edge_luma_p95_permille),
                mean_luma_permille: Some(mean_luma_permille),
                scene_cut,
            });
        }
    }

    /// Forward `niridesk-stage` `ColorFieldUpdated` event to the GTK loop's `ColorFieldDamper`.
    pub(super) fn on_stage_color_field_notified(&self) {
        if let Some(niridesk_sys::StageEvent::ColorFieldUpdated {
            path,
            seeds_hex,
            edge_luma_p95_permille,
            mean_luma_permille,
            scene_cut,
        }) = self.controller.take_latest_stage_color_field()
            && !seeds_hex.is_empty()
        {
            // Reorder `[top, right, bottom, left]` (Stage UBO) -> `[top, bottom, left, right]` (Shell).
            let reordered = [
                edge_luma_p95_permille[0],
                edge_luma_p95_permille[2],
                edge_luma_p95_permille[3],
                edge_luma_p95_permille[1],
            ];
            let _ = self.ui_tx.send(UiEvent::WallpaperColorFieldReady {
                generation: None,
                path,
                seeds_hex,
                edge_luma_p95_permille: Some(reordered),
                mean_luma_permille: Some(mean_luma_permille),
                scene_cut,
            });
        }
    }

    pub(super) async fn sync_stage_window_adjacent(&mut self, adjacent: bool) {
        if self.ephemeral {
            return;
        }
        self.controller.set_stage_window_adjacent(adjacent).await;
    }

    pub(super) async fn sync_stage_theme(&mut self, req: &niridesk_ipc::stage::StageRequest) {
        if self.ephemeral {
            return;
        }
        self.controller.set_stage_theme(req).await;
    }

    pub(super) async fn send_stage_request(&self, req: &niridesk_ipc::stage::StageRequest) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self.controller.send_stage_request(req).await {
            tracing::debug!(?err, "failed to send overlay/policy request to niridesk-stage");
        }
    }

    /// Launch (or attach to) `niridesk-stage --role full` at boot in non-ephemeral sessions so
    /// Stage takes over the optical Spatial Rail and `niridesk-shell` can unrealize its 5 GTK4
    /// rail islands. Failures degrade cleanly to GTK4's built-in `SpatialRailSurface`.
    pub(super) async fn start_stage_rail_if_enabled(&mut self, edge: &str) {
        if self.ephemeral || !self.controller.is_stage_enabled() {
            return;
        }
        match self.controller.ensure_stage_rail_started(edge).await {
            Ok(pid) => {
                tracing::info!(pid, edge, "niridesk-stage --role full attached for optical rail");
                let _ = self
                    .ui_tx
                    .send(UiEvent::StageRailStateChanged { active: true });
            }
            Err(err) => {
                tracing::info!(
                    ?err,
                    "niridesk-stage optical rail unavailable; keeping native GTK4 SpatialRailSurface"
                );
            }
        }
    }

    /// Forward buffered `StageEvent::{RailAction, NeedTrayIcon}` events onto the GTK main thread.
    pub(super) fn on_stage_rail_events_notified(&self) {
        for ev in self.controller.drain_stage_rail_events() {
            match ev {
                niridesk_sys::StageEvent::RailAction { action } => {
                    let _ = self.ui_tx.send(UiEvent::StageRailAction(action));
                }
                niridesk_sys::StageEvent::NeedTrayIcon {
                    item_id,
                    icon_hash,
                    target_px,
                } => {
                    let _ = self.ui_tx.send(UiEvent::StageNeedTrayIcon {
                        item_id,
                        icon_hash,
                        target_px,
                    });
                }
                _ => {}
            }
        }
    }

    pub(super) async fn sync_stage_rail_state(&self, state: &niridesk_ipc::stage::StageRailState) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self.controller.sync_stage_rail_state(state).await {
            tracing::debug!(?err, "failed to push SyncRailState to niridesk-stage");
        }
    }

    pub(super) async fn upload_stage_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) {
        if self.ephemeral {
            return;
        }
        if let Err(err) = self
            .controller
            .upload_stage_tray_icon(icon_hash, width, height, rgba_b64)
            .await
        {
            tracing::debug!(?err, icon_hash, "failed to upload HiDPI tray icon to niridesk-stage");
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
                let (item_opt, assets_dir) = {
                    let lib = self.library.read().await;
                    (
                        resolve_wallpaper_item_for_path(&sel.path, &lib, self.controller.state()),
                        lib.assets_dir.clone(),
                    )
                };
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
        let (item_opt, assets_dir) = {
            let lib = self.library.read().await;
            (
                resolve_wallpaper_item_for_path(path, &lib, self.controller.state()),
                lib.assets_dir.clone(),
            )
        };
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

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn sync_wp_controller_prefs_from_disk_if_changed(
    ctrl: &mut WallpaperBackendController,
    last_mtime: &mut Option<SystemTime>,
) {
    let disk_path = WallpaperStateFile::default_path();
    if !file_mtime_if_changed(&disk_path, last_mtime).await {
        return;
    }
    let Ok(fresh) = tokio::task::spawn_blocking(move || WallpaperStateFile::load_from(&disk_path))
        .await
        .unwrap_or_else(|_| {
            Err(niridesk_sys::WallpaperError::Io(std::io::Error::other(
                "join error",
            )))
        })
    else {
        return;
    };
    let st = ctrl.state_mut();
    st.roots = fresh.roots;
    st.assets = fresh.assets;
    st.display = fresh.display;
    st.engine = fresh.engine;
    st.audio = fresh.audio;
    st.playlist = fresh.playlist;
    st.favorites = fresh.favorites;
    st.rating_filter = fresh.rating_filter;
    st.manual_paused = fresh.manual_paused;
    st.outputs = fresh.outputs;
    if let Some(wp_props) = fresh.extra.get("wallpaper_properties") {
        st.extra
            .insert("wallpaper_properties".to_string(), wp_props.clone());
    } else {
        st.extra.remove("wallpaper_properties");
    }
    if let Some(scene_props) = fresh.extra.get("scene_properties") {
        st.extra
            .insert("scene_properties".to_string(), scene_props.clone());
    } else {
        st.extra.remove("scene_properties");
    }
}

pub(super) fn resolve_wallpaper_item_for_path(
    raw_path: &str,
    lib: &WallpaperLibrarySnapshot,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = lib.items.iter().find(|it| {
        it.canonical_key == trimmed
            || it.media_path == Path::new(trimmed)
            || it.id == trimmed
            || it.workshop_id.as_deref() == Some(trimmed)
    }) {
        return Some(found.clone());
    }

    let path = Path::new(trimmed);
    if path.is_dir() {
        let proj = path.join("project.json");
        if proj.is_file() {
            return parse_workshop_project_dir(path, &proj, state);
        }
    } else if path.is_file() {
        if let Some(parent) = path.parent() {
            let proj = parent.join("project.json");
            if proj.is_file()
                && let Some(item) = parse_workshop_project_dir(parent, &proj, state)
            {
                return Some(item);
            }
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let kind = if matches!(
            ext.as_str(),
            "mp4" | "webm" | "mkv" | "mov" | "m4v" | "avi"
        ) {
            WallpaperKind::Video
        } else {
            WallpaperKind::Image
        };
        let preview = (kind == WallpaperKind::Image).then(|| path.to_path_buf());
        return Some(WallpaperItem {
            id: sha256_hex(trimmed.as_bytes())[..16].to_string(),
            workshop_id: None,
            title: path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Wallpaper")
                .to_string(),
            kind,
            source: WallpaperSource::Local,
            canonical_key: trimmed.to_string(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: preview,
            tags: Vec::new(),
            resolution: WallpaperResolution::Unknown,
            dimensions: None,
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: state.is_favorite(trimmed),
            file_size_bytes: std::fs::metadata(path).map_or(0, |m| m.len()),
            modified_unix_secs: 0,
        });
    }
    None
}

pub(super) fn dispatch_wallpaper_render_action(
    action: WallpaperRenderAction,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    match action {
        WallpaperRenderAction::NativeGtkCrossfade { image_path } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: false,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::NativeStage { image_path, .. } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: true,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::NativeWallpaperd {
            backdrop_fallback, ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: backdrop_fallback,
                external_active: true,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::FallbackPreview {
            preview_path,
            status_zh,
            status_en,
            ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: preview_path,
                external_active: false,
                fallback_notice: Some((status_zh, status_en)),
            });
        }
    }
}
