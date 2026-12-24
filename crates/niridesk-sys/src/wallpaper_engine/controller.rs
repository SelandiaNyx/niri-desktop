//! Stateful wallpaper backend controller orchestrating native `niridesk-stage` (static GPU
//! backdrops) and native `niridesk-wallpaperd` NDJSON IPC (live video with EGL/GLES 3.2 crossfade),
//! pause/resume on fullscreen/gaming/lock, smart PipeWire mute sync, and playlist rotation.
//!
//! - **What this file owns**:
//!   - `WallpaperBackendController`, `WallpaperRenderAction`, and `WallpaperPauseState`.
//!   - Per-output wallpaper dispatch (`apply_wallpaper`, `apply_wallpaper_for_output`), strictly
//!     using zero-AUR native backends (`niridesk-stage` / `niridesk-wallpaperd` / GTK4 crossfade),
//!     with Workshop Scene/Web items degrading cleanly to high-res static previews.
//!   - Smart pause/resume (`sync_smart_pause`, `set_manual_paused`, `set_screen_locked`), smart
//!     PipeWire mute synchronization (`sync_smart_mute`), live display propagation
//!     (`apply_display_live`), stale PID reaping, read-only DRM connector discovery
//!     (`first_connected_drm_output_in`), and playlist scheduler delegation.
//! - **Explicitly does NOT own**: `niridesk-wallpaperd` wire/spawn mechanics (`wallpaperd_client.rs`),
//!   `wallpaper.json` schema (`state.rs`), library scanning (`scanner.rs`), or occlusion/mute math
//!   (`policies.rs`).
//! - **Fault-isolation & safety boundaries**: Never hardcodes display connector names; zero AUR
//!   subprocess fallbacks (`mpvpaper` / `linux-wallpaperengine` retired in Wave C-1).

#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::audio::{AudioController, AudioSnapshot};

use super::policies::{
    PlaylistInterval, PlaylistOrder, PlaylistScheduler, PlaylistTrigger, WallpaperLibraryFilter,
    is_wallpaper_sink_input, should_auto_mute_wallpaper,
};
use super::scanner::{WallpaperItem, WallpaperKind};
use super::stage_client::{
    StageEvent, StageRailState, StageRequest, StageRole, StageSession, is_stage_supported_image,
    to_stage_display_prefs,
};
use super::state::{
    WallpaperDisplayPrefs, WallpaperSelectionEntry, WallpaperStateFile,
};
use super::wallpaperd_client::{WallpaperdClient, WallpaperdEvent, WallpaperdSession};
use super::{WallpaperError, reap_stale_managed_renderer_pid};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperRenderAction {
    /// Static image handled natively by `niridesk-shell` GTK4 GPU crossfade surface (`0` child procs).
    NativeGtkCrossfade { image_path: PathBuf },
    /// Static `.png`/`.jpg`/`.jpeg`/`.webp` image rendered by zero-GTK `niridesk-stage`
    /// (allowing `niridesk-shell` to reclaim GTK4's 4K wallpaper DMA-BUF).
    NativeStage { pid: u32, image_path: PathBuf },
    /// Live video rendered natively by `niridesk-wallpaperd` (libmpv + EGL/GLES 3.2 GPU crossfade).
    NativeWallpaperd {
        pid: u32,
        video_path: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Clean fallback to preview image when `niridesk-wallpaperd` is absent or a preview is missing.
    FallbackPreview {
        preview_path: Option<PathBuf>,
        missing_backend: String,
        status_zh: String,
        status_en: String,
        install_hint_command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallpaperPauseState {
    pub paused: bool,
    pub manual_paused: bool,
    pub auto_pause_reasons: Vec<String>,
    pub renderer_pid: Option<u32>,
}

/// Probe `/sys/class/drm/card*-*/status` for the first connected output connector name
/// (e.g. `eDP-1`, `DP-1`, `HDMI-A-1`) without hardcoding any connector.
#[cfg(test)]
pub(crate) fn first_connected_drm_output_in(drm_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(drm_dir).ok()?;
    let mut candidates: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix("card")?;
            let (card_digits, connector) = rest.split_once('-')?;
            if card_digits.is_empty()
                || !card_digits.chars().all(|c| c.is_ascii_digit())
                || connector.is_empty()
            {
                return None;
            }
            Some((connector.to_string(), entry.path().join("status")))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for (connector, status_path) in candidates {
        if let Ok(status) = fs::read_to_string(&status_path)
            && status.trim().eq_ignore_ascii_case("connected")
        {
            return Some(connector);
        }
    }
    None
}

/// Stateful controller managing wallpaper state, native `niridesk-stage` & `niridesk-wallpaperd`
/// NDJSON IPC, smart pause/resume on fullscreen/gaming/lock, smart audio mute, and playlist rotation.
pub struct WallpaperBackendController {
    state_path: PathBuf,
    pub(crate) state: WallpaperStateFile,
    pub(crate) stage: StageSession,
    pub(crate) wallpaperd: WallpaperdSession,
    screen_locked: bool,
    effective_muted: bool,
    smart_auto_muted: bool,
    pub(crate) scheduler: PlaylistScheduler,
}

impl WallpaperBackendController {
    pub fn new(state_path: impl Into<PathBuf>, state: WallpaperStateFile) -> Self {
        let effective_muted = state.audio.muted;
        Self {
            state_path: state_path.into(),
            state,
            stage: StageSession::new(),
            wallpaperd: WallpaperdSession::new(),
            screen_locked: false,
            effective_muted,
            smart_auto_muted: false,
            scheduler: PlaylistScheduler::new(),
        }
    }

    pub fn from_default_state() -> Self {
        let path = WallpaperStateFile::default_path();
        let state = WallpaperStateFile::load_from(&path).unwrap_or_default();
        Self::new(path, state)
    }

    pub fn state(&self) -> &WallpaperStateFile {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut WallpaperStateFile {
        &mut self.state
    }

    pub fn save_state(&self) -> Result<(), WallpaperError> {
        self.state.save_to(&self.state_path)
    }

    fn record_selection(&mut self, path: String, mode: &str, preview: Option<&Path>) {
        self.state.selection = Some(WallpaperSelectionEntry {
            path,
            mode: mode.to_string(),
            fallback: preview.map(|p| p.to_string_lossy().into_owned()),
        });
        let _ = self.save_state();
    }

    pub fn stage_socket_path(&self) -> &Path {
        self.stage.socket_path()
    }

    pub fn set_stage_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.stage.set_socket_path(socket_path);
    }

    pub fn set_stage_enabled(&mut self, enabled: bool) {
        self.stage.set_enabled(enabled);
    }

    pub fn is_stage_enabled(&self) -> bool {
        self.stage.is_enabled()
    }

    pub fn is_using_stage(&self) -> bool {
        self.stage.is_active()
    }

    pub fn stage_spawned_by_self(&self) -> bool {
        self.stage.spawned_by_self()
    }

    pub fn stage_color_field_notifier(&self) -> Arc<Notify> {
        self.stage.color_field_notifier()
    }

    pub fn take_latest_stage_color_field(&self) -> Option<StageEvent> {
        self.stage.take_latest_color_field()
    }

    pub async fn set_stage_window_adjacent(&mut self, adjacent: bool) {
        self.stage.set_window_adjacent(adjacent).await;
    }

    pub async fn set_stage_theme(&mut self, req: &StageRequest) {
        if let Err(err) = self.stage.set_theme(req).await {
            tracing::debug!(?err, "failed to sync theme/edge to niridesk-stage");
        }
    }

    pub fn set_stage_desired_role(&mut self, role: StageRole) {
        self.stage.set_desired_role(role);
    }

    pub fn stage_desired_role(&self) -> StageRole {
        self.stage.desired_role()
    }

    pub async fn ensure_stage_rail_started(&mut self, edge: &str) -> Result<u32, WallpaperError> {
        self.stage.ensure_rail_running(edge).await
    }

    pub fn is_stage_rail_active(&self) -> bool {
        self.stage.is_rail_active()
    }

    pub fn stage_rail_event_notifier(&self) -> Arc<Notify> {
        self.stage.rail_event_notifier()
    }

    pub fn drain_stage_rail_events(&self) -> Vec<StageEvent> {
        self.stage.drain_rail_events()
    }

    pub async fn send_stage_request(&self, req: &StageRequest) -> Result<(), WallpaperError> {
        self.stage.send_stage_request(req).await
    }

    pub async fn sync_stage_rail_state(&self, state: &StageRailState) -> Result<(), WallpaperError> {
        self.stage.sync_rail_state(state).await
    }

    pub async fn upload_stage_tray_icon(
        &self,
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    ) -> Result<(), WallpaperError> {
        self.stage
            .upload_tray_icon(icon_hash, width, height, rgba_b64)
            .await
    }

    pub fn poll_stage_rail_exited(&mut self) -> bool {
        self.stage.poll_rail_exited()
    }

    #[cfg(test)]
    pub(crate) fn set_stage_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.stage.set_binary_override(override_bin);
    }

    pub fn wallpaperd_socket_path(&self) -> &Path {
        self.wallpaperd.socket_path()
    }

    pub fn set_wallpaperd_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.wallpaperd.set_socket_path(socket_path);
    }

    pub fn wallpaperd_client(&self) -> WallpaperdClient {
        self.wallpaperd.client()
    }

    pub fn wallpaperd_eof_notifier(&self) -> Arc<Notify> {
        self.wallpaperd.eof_notifier()
    }

    pub fn wallpaperd_color_field_notifier(&self) -> Arc<Notify> {
        self.wallpaperd.color_field_notifier()
    }

    pub fn take_latest_color_field(&self) -> Option<WallpaperdEvent> {
        self.wallpaperd.take_latest_color_field()
    }

    pub fn drain_wallpaperd_events(&mut self) -> Vec<WallpaperdEvent> {
        self.wallpaperd.drain_events()
    }

    pub fn is_using_wallpaperd(&self) -> bool {
        self.wallpaperd.is_active()
    }

    pub fn wallpaperd_spawned_by_self(&self) -> bool {
        self.wallpaperd.spawned_by_self()
    }

    pub fn active_renderer_pid(&self) -> Option<u32> {
        self.wallpaperd
            .active_pid()
            .or_else(|| self.stage.active_pid())
    }

    pub fn is_renderer_paused(&self) -> bool {
        self.wallpaperd.is_paused()
    }

    pub fn has_external_renderer(&self) -> bool {
        self.stage.is_active() || self.wallpaperd.is_active()
    }

    pub fn is_playing_video_renderer(&self) -> bool {
        self.wallpaperd.is_active()
    }

    pub fn note_playlist_step(&mut self, now_ms: u64) {
        self.scheduler.note_step(now_ms);
    }

    /// Reap any stale managed `niridesk-stage` or `niridesk-wallpaperd` process left behind
    /// by a previous crashed shell instance (verified via `/proc/<pid>/cmdline`).
    pub fn reap_stale_managed_renderer() {
        super::stage_client::reap_stale_stage_pid();
        reap_stale_managed_renderer_pid();
    }

    pub fn poll_external_renderer_exited(&mut self) -> Option<Option<PathBuf>> {
        self.poll_external_renderer_exited_with_status()
            .map(|(fallback, _)| fallback)
    }

    pub fn poll_external_renderer_exited_with_status(&mut self) -> Option<(Option<PathBuf>, bool)> {
        if let Some(image_fallback) = self.stage.poll_exited() {
            return Some((Some(image_fallback), false));
        }
        if let Some(fallback) = self.wallpaperd.poll_exited() {
            return Some((fallback, false));
        }
        None
    }

    pub fn is_effectively_paused(&self) -> bool {
        self.state.paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty()
            || self.is_renderer_paused()
    }

    /// Check whether the active finite video reached exact EOF (`WallpaperdEvent::VideoEof`).
    pub async fn poll_video_playback_finished(&mut self) -> bool {
        if !self.state.playlist.is_finite_playback() || self.is_effectively_paused() {
            return false;
        }
        if self.wallpaperd.is_active() {
            return self.wallpaperd.poll_video_finished();
        }
        false
    }

    /// Zero-AUR native backend policy: never directs users to install external AUR packages.
    pub fn backend_install_hint(_backend_bin: &str) -> &'static str {
        ""
    }

    /// Terminate any active live/stage wallpaper renderer cleanly while keeping
    /// `niridesk-stage --role full` rail alive via `ClearWallpaper`.
    pub async fn stop_external_renderer(&mut self) {
        self.wallpaperd.shutdown(true).await;
        self.stage.clear_wallpaper_or_shutdown(true).await;
    }

    /// Graceful teardown on `niridesk-shell` daemon exit.
    pub async fn shutdown_on_exit(&mut self) {
        self.wallpaperd.shutdown(false).await;
        self.stage.shutdown(false).await;
    }

    async fn apply_video_via_wallpaperd(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let target_paused = self.state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = target_paused;
        let finite_playback = self.state.playlist.is_finite_playback();
        let engine_prefs = self.state.engine.clone();
        let audio_prefs = self.state.audio.clone();

        let active_state = self
            .wallpaperd
            .send_load(
                item,
                output_name,
                output_dims,
                effective_display,
                &engine_prefs,
                &audio_prefs,
                self.effective_muted,
                finite_playback,
                target_paused,
                preview.clone(),
            )
            .await?;
        let pid = active_state.pid;

        // Tear down any prior renderer ONLY AFTER `niridesk-wallpaperd` Load succeeds (zero black flash).
        self.wallpaperd.set_active(active_state);
        self.stage.clear_wallpaper_or_shutdown(false).await;
        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());

        Ok(WallpaperRenderAction::NativeWallpaperd {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Activate `item` using native `niridesk-stage` / GTK4 crossfade for static images,
    /// native `niridesk-wallpaperd` for videos, and high-res static previews for Workshop scenes.
    pub async fn apply_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.apply_wallpaper_for_output(item, output_name, None, assets_dir)
            .await
    }

    /// Activate `item` with explicit output resolution `(width, height)` for accurate `auto` aspect adaptation.
    pub async fn apply_wallpaper_for_output(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        _assets_dir: Option<&Path>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let effective_display = self
            .state
            .effective_display_for_output(Some(&item.canonical_key), output_name);
        let preview = item.effective_preview_image().map(Path::to_path_buf);
        match item.kind {
            WallpaperKind::Image => {
                if self.stage.is_enabled()
                    && is_stage_supported_image(&item.media_path)
                    && item.media_path.is_file()
                    && self.stage.is_available().await
                {
                    let stage_display = to_stage_display_prefs(&effective_display);
                    match self
                        .stage
                        .send_load(
                            &item.canonical_key,
                            &item.media_path,
                            output_name,
                            stage_display,
                        )
                        .await
                    {
                        Ok(pid) => {
                            self.wallpaperd.shutdown(false).await;
                            self.record_selection(
                                item.media_path.to_string_lossy().into_owned(),
                                "preview",
                                preview.as_deref(),
                            );
                            return Ok(WallpaperRenderAction::NativeStage {
                                pid,
                                image_path: item.media_path.clone(),
                            });
                        }
                        Err(err) => {
                            tracing::warn!(
                                ?err,
                                path = %item.media_path.display(),
                                "niridesk-stage LoadWallpaper failed; falling back to GTK4 crossfade"
                            );
                        }
                    }
                }
                self.stop_external_renderer().await;
                self.record_selection(
                    item.media_path.to_string_lossy().into_owned(),
                    "preview",
                    preview.as_deref(),
                );
                Ok(WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: item.media_path.clone(),
                })
            }
            WallpaperKind::Video => {
                self.apply_video_wallpaper(
                    item,
                    output_name,
                    output_dims,
                    &effective_display,
                    preview,
                )
                .await
            }
            WallpaperKind::Scene | WallpaperKind::Web => {
                self.apply_scene_preview(item, preview).await
            }
        }
    }

    async fn apply_video_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        if self.wallpaperd.is_available().await {
            if !item.media_path.is_file() {
                return Err(WallpaperError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("video wallpaper not found: {}", item.media_path.display()),
                )));
            }
            match self
                .apply_video_via_wallpaperd(
                    item,
                    output_name,
                    output_dims,
                    effective_display,
                    preview.clone(),
                )
                .await
            {
                Ok(action) => return Ok(action),
                Err(err) => {
                    tracing::warn!(
                        ?err,
                        "niridesk-wallpaperd failed; falling back cleanly to static preview backdrop"
                    );
                }
            }
        }

        self.stop_external_renderer().await;
        self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
        Ok(WallpaperRenderAction::FallbackPreview {
            preview_path: preview,
            missing_backend: "niridesk-wallpaperd".to_string(),
            status_zh: "未检测到 niridesk-wallpaperd，已自动回退至高清静态预览图".to_string(),
            status_en: "niridesk-wallpaperd is unavailable; displaying static preview backdrop"
                .to_string(),
            install_hint_command: String::new(),
        })
    }

    async fn apply_scene_preview(
        &mut self,
        item: &WallpaperItem,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        self.stop_external_renderer().await;
        self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
        if let Some(preview_img) = preview.filter(|p| p.is_file()) {
            return Ok(WallpaperRenderAction::NativeGtkCrossfade {
                image_path: preview_img,
            });
        }
        Ok(WallpaperRenderAction::FallbackPreview {
            preview_path: None,
            missing_backend: String::new(),
            status_zh: "创意工坊场景未包含静态预览图，已回退默认背景".to_string(),
            status_en: "Workshop scene has no static preview image; using default backdrop"
                .to_string(),
            install_hint_command: String::new(),
        })
    }

    /// Push updated display scaling, alignment, zoom, background color, audio, speed, and
    /// finite-playback mode instantaneously over NDJSON IPC to `niridesk-wallpaperd` / `niridesk-stage`.
    pub async fn apply_display_live(&mut self, output_dims: Option<(u32, u32)>) -> bool {
        if let Some((item_key, output_name)) = self.wallpaperd.active_target() {
            let display = self
                .state
                .effective_display_for_output(Some(&item_key), output_name.as_deref());
            let finite_playback = self.state.playlist.is_finite_playback();
            let effective_mute = self.state.audio.muted
                || (self.state.engine.auto_mute && self.smart_auto_muted);
            self.effective_muted = effective_mute;
            let engine_prefs = self.state.engine.clone();
            let volume = self.state.audio.volume;
            return self
                .wallpaperd
                .apply_display_live(
                    output_name,
                    &display,
                    &engine_prefs,
                    volume,
                    effective_mute,
                    finite_playback,
                    output_dims,
                )
                .await;
        }

        if self.stage.is_active()
            && let Some((item_key, output_name)) = self.stage.active_target()
        {
            let display = self
                .state
                .effective_display_for_output(Some(&item_key), output_name.as_deref());
            return self
                .stage
                .set_display_prefs(to_stage_display_prefs(&display))
                .await
                .is_ok();
        }
        false
    }

    /// Toggle or explicitly set manual wallpaper pause (uses native `SetPaused` on `niridesk-wallpaperd`).
    pub async fn set_manual_paused(&mut self, manual_paused: bool) -> WallpaperPauseState {
        self.state.manual_paused = manual_paused;
        self.apply_effective_pause_state().await
    }

    /// Update screen-lock pause state (`"lock"` reason).
    pub async fn set_screen_locked(&mut self, locked: bool) -> WallpaperPauseState {
        self.screen_locked = locked;
        if locked {
            if !self.state.auto_pause_reasons.iter().any(|r| r == "lock") {
                self.state.auto_pause_reasons.push("lock".to_string());
            }
        } else {
            self.state.auto_pause_reasons.retain(|r| r != "lock");
        }
        self.apply_effective_pause_state().await
    }

    /// Re-evaluate smart fullscreen/maximized occlusion & `PerfMode::Gaming` auto-pause.
    pub async fn sync_smart_pause(
        &mut self,
        output_occluded: bool,
        perf_mode: PerfMode,
        gaming_pause_wallpaper: bool,
    ) -> WallpaperPauseState {
        let mut reasons = Vec::new();
        if output_occluded && self.state.engine.pause_fullscreen {
            reasons.push("fullscreen".to_string());
        }
        if output_occluded && perf_mode == PerfMode::Gaming && gaming_pause_wallpaper {
            reasons.push("gaming".to_string());
        }
        if self.screen_locked {
            reasons.push("lock".to_string());
        }
        self.state.auto_pause_reasons = reasons;
        self.apply_effective_pause_state().await
    }

    async fn apply_effective_pause_state(&mut self) -> WallpaperPauseState {
        let should_pause = self.state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = should_pause;

        self.wallpaperd.apply_pause_state(should_pause).await;

        WallpaperPauseState {
            paused: should_pause,
            manual_paused: self.state.manual_paused,
            auto_pause_reasons: self.state.auto_pause_reasons.clone(),
            renderer_pid: self.active_renderer_pid(),
        }
    }

    /// Re-evaluate smart audio mute against active PipeWire `SinkInput`s and `PerfMode::Gaming`.
    pub async fn sync_smart_mute(
        &mut self,
        audio: &AudioController,
        snapshot: &AudioSnapshot,
        perf_mode: PerfMode,
        gaming_mute_wallpaper: bool,
    ) -> bool {
        let wp_pid = self.active_renderer_pid();
        let auto_triggered = should_auto_mute_wallpaper(
            false,
            self.state.engine.auto_mute,
            perf_mode,
            gaming_mute_wallpaper,
            &snapshot.sink_inputs,
            wp_pid,
        );
        self.smart_auto_muted = auto_triggered;
        let mute_now = self.state.audio.muted || auto_triggered;
        self.effective_muted = mute_now;

        self.wallpaperd
            .sync_audio(mute_now, self.state.audio.volume)
            .await;

        for stream in &snapshot.sink_inputs {
            if is_wallpaper_sink_input(stream, wp_pid) && stream.muted != mute_now {
                let _ = audio.set_sink_input_mute(stream.index, mute_now).await;
            }
        }

        mute_now
    }

    pub fn configure_playlist(
        &mut self,
        enabled: bool,
        interval: PlaylistInterval,
        order: PlaylistOrder,
    ) -> Result<(), WallpaperError> {
        self.configure_playlist_with_trigger(enabled, PlaylistTrigger::Timer, interval, order)
    }

    pub fn configure_playlist_with_trigger(
        &mut self,
        enabled: bool,
        trigger: PlaylistTrigger,
        interval: PlaylistInterval,
        order: PlaylistOrder,
    ) -> Result<(), WallpaperError> {
        self.state.playlist.enabled = enabled;
        self.state.playlist.trigger = trigger.as_legacy_str().to_string();
        self.state.playlist.minutes = interval.minutes();
        self.state.playlist.order = order.as_legacy_str().to_string();
        self.save_state()
    }

    pub fn select_next_wallpaper<'a>(
        &mut self,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        self.scheduler
            .select_next_wallpaper(&self.state, library, filter)
    }

    pub fn poll_playlist_due<'a>(
        &mut self,
        now_ms: u64,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        let paused = self.is_effectively_paused();
        let playing_video = self.is_playing_video_renderer();
        self.scheduler
            .poll_playlist_due(&self.state, paused, playing_video, now_ms, library, filter)
    }
}
