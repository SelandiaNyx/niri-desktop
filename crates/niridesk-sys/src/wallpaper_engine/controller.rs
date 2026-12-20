//! Stateful wallpaper backend controller orchestrating native `niridesk-wallpaperd` NDJSON IPC
//! (primary), automatic `mpvpaper` fallback with JSON IPC hot-swap, `linux-wallpaperengine`
//! scene/web launches, pause/resume on fullscreen/gaming/lock, smart PipeWire mute sync, and
//! playlist rotation execution.
//!
//! - **What this file owns**:
//!   - `WallpaperBackendController`, `WallpaperRenderAction`, and `WallpaperPauseState`.
//!   - Per-output wallpaper dispatch (`apply_wallpaper`, `apply_wallpaper_for_output`), coordinating
//!     fallback across `niridesk-wallpaperd` -> `mpvpaper` -> static preview (`NativeGtkCrossfade`
//!     / `FallbackPreview`).
//!   - Smart pause/resume (`sync_smart_pause`, `set_manual_paused`, `set_screen_locked`), smart
//!     PipeWire mute synchronization (`sync_smart_mute`), live display propagation
//!     (`apply_display_live`, `probe_and_apply_auto_mpv_fit`), stale PID reaping, and playlist
//!     scheduler delegation (`configure_playlist*`, `select_next_wallpaper`, `poll_playlist_due`).
//! - **Explicitly does NOT own**: `niridesk-wallpaperd` wire/spawn mechanics (`wallpaperd_client.rs`),
//!   `mpvpaper`/`linux-wallpaperengine` CLI/IPC internals (`external_backends.rs`), `wallpaper.json`
//!   schema (`state.rs`), library scanning (`scanner.rs`), or occlusion/mute math (`policies.rs`).
//! - **Fault-isolation & safety boundaries**: Never hardcodes display connector names (like `DP-6`);
//!   spawns replacement renderers BEFORE stopping the previous renderer so failed launches never
//!   leave the desktop blank; delegates `SIGSTOP` rules strictly to `external_backends.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::PerfMode;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::audio::{AudioController, AudioSnapshot};

use super::external_backends::{
    self, ActiveExternalKind, ManagedExternalRenderer, MpvpaperLiveUpdate, SceneRespawnPlan,
    apply_display_live_mpvpaper, apply_pause_to_renderer, hotswap_mpvpaper_renderer,
    poll_managed_renderer_exited, poll_mpvpaper_eof, prepare_mpvpaper_launch,
    prepare_scene_engine_launch, prepare_scene_engine_respawn, stop_legacy_child_renderer,
    sync_mute_to_renderer,
};
use super::policies::{
    PlaylistInterval, PlaylistOrder, PlaylistScheduler, PlaylistTrigger, WallpaperLibraryFilter,
    is_wallpaper_sink_input, should_auto_mute_wallpaper,
};
use super::scanner::{WallpaperItem, WallpaperKind};
use super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    WallpaperSelectionEntry, WallpaperStateFile,
};
use super::stage_client::{
    StageEvent, StageRailState, StageRequest, StageRole, StageSession, is_stage_supported_image,
    to_stage_display_prefs,
};
use super::wallpaperd_client::{
    WallpaperdClient, WallpaperdEvent, WallpaperdSession,
};
use super::{
    WallpaperError, clamp_playback_speed, command_in_path, reap_stale_managed_renderer_pid,
    write_runtime_renderer_pid,
};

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
    /// Live video rendered by legacy fallback `mpvpaper` process (with optional static backdrop underneath).
    ExternalMpvpaper {
        pid: u32,
        video_path: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Live 3D/2D scene rendered by optional `linux-wallpaperengine` process.
    ExternalSceneEngine {
        pid: u32,
        project_dir: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    },
    /// Clean fallback to preview image when no live video backend is installed or a preview is missing.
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

/// Stateful controller managing wallpaper state, native `niridesk-wallpaperd` NDJSON IPC
/// (with automatic `mpvpaper` fallback), native pause/resume on fullscreen/gaming/lock,
/// smart audio mute, and playlist rotation.
pub struct WallpaperBackendController {
    state_path: PathBuf,
    pub(crate) state: WallpaperStateFile,
    pub(crate) stage: StageSession,
    pub(crate) wallpaperd: WallpaperdSession,
    pub(crate) active_renderer: Option<ManagedExternalRenderer>,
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
            active_renderer: None,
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

    /// Return the configured `niridesk-stage` NDJSON IPC socket path.
    pub fn stage_socket_path(&self) -> &Path {
        self.stage.socket_path()
    }

    /// Override the `niridesk-stage` NDJSON IPC socket path (defaults to `$XDG_RUNTIME_DIR/niridesk-stage.sock`).
    pub fn set_stage_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.stage.set_socket_path(socket_path);
    }

    /// Enable or disable `niridesk-stage` delegation (disabled in `--ephemeral` & isolated tests).
    pub fn set_stage_enabled(&mut self, enabled: bool) {
        self.stage.set_enabled(enabled);
    }

    /// Return `true` when `niridesk-stage` delegation is enabled.
    pub fn is_stage_enabled(&self) -> bool {
        self.stage.is_enabled()
    }

    /// Return `true` when the active static wallpaper is rendered by `niridesk-stage`.
    pub fn is_using_stage(&self) -> bool {
        self.stage.is_active()
    }

    /// Return `true` when this controller itself auto-started the running `niridesk-stage` process.
    pub fn stage_spawned_by_self(&self) -> bool {
        self.stage.spawned_by_self()
    }

    /// Return a shared [`Notify`] woken immediately whenever `niridesk-stage` pushes
    /// `StageEvent::ColorFieldUpdated`.
    pub fn stage_color_field_notifier(&self) -> Arc<Notify> {
        self.stage.color_field_notifier()
    }

    /// Take the latest `StageEvent::ColorFieldUpdated` pushed by `niridesk-stage`.
    pub fn take_latest_stage_color_field(&self) -> Option<StageEvent> {
        self.stage.take_latest_color_field()
    }

    /// Update `niridesk-stage` window-adjacency hint (cached for future auto-spawns and sent
    /// immediately when `niridesk-stage` is currently active).
    pub async fn set_stage_window_adjacent(&mut self, adjacent: bool) {
        self.stage.set_window_adjacent(adjacent).await;
    }

    /// Forward a `StageRequest::SetTheme` or `StageRequest::SetRailEdge` message to
    /// `niridesk-stage` if currently active (best-effort no-op otherwise).
    pub async fn set_stage_theme(&mut self, req: &StageRequest) {
        if let Err(err) = self.stage.set_theme(req).await {
            tracing::debug!(?err, "failed to sync theme/edge to niridesk-stage");
        }
    }

    /// Override the role passed when auto-spawning `niridesk-stage` (`Full` by default).
    pub fn set_stage_desired_role(&mut self, role: StageRole) {
        self.stage.set_desired_role(role);
    }

    /// Return the configured role used when auto-spawning `niridesk-stage`.
    pub fn stage_desired_role(&self) -> StageRole {
        self.stage.desired_role()
    }

    /// Ensure `niridesk-stage --role full` is running and subscribed so it can host the optical rail.
    pub async fn ensure_stage_rail_started(&mut self, edge: &str) -> Result<u32, WallpaperError> {
        self.stage.ensure_rail_running(edge).await
    }

    /// Return `true` when `niridesk-stage` currently owns the optical Spatial Rail surface.
    pub fn is_stage_rail_active(&self) -> bool {
        self.stage.is_rail_active()
    }

    /// Return a shared [`Notify`] woken immediately on `StageEvent::{RailAction, NeedTrayIcon}`.
    pub fn stage_rail_event_notifier(&self) -> Arc<Notify> {
        self.stage.rail_event_notifier()
    }

    /// Drain buffered `StageEvent::{RailAction, NeedTrayIcon}` events pushed by `niridesk-stage`.
    pub fn drain_stage_rail_events(&self) -> Vec<StageEvent> {
        self.stage.drain_rail_events()
    }

    /// Synchronize metadata-only `StageRailState` (zero pixels) to `niridesk-stage`.
    pub async fn sync_stage_rail_state(&self, state: &StageRailState) -> Result<(), WallpaperError> {
        self.stage.sync_rail_state(state).await
    }

    /// Upload a HiDPI straight-RGBA8 SNI tray icon to `niridesk-stage` after `NeedTrayIcon`.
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

    /// Detect unexpected `niridesk-stage` exit while hosting the optical rail so `niridesk-shell`
    /// can immediately restore its GTK4 `SpatialRailSurface` fallback.
    pub fn poll_stage_rail_exited(&mut self) -> bool {
        self.stage.poll_rail_exited()
    }

    #[cfg(test)]
    pub(crate) fn set_stage_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.stage.set_binary_override(override_bin);
    }

    /// Return the configured `niridesk-wallpaperd` NDJSON IPC socket path.
    pub fn wallpaperd_socket_path(&self) -> &Path {
        self.wallpaperd.socket_path()
    }

    /// Override the `niridesk-wallpaperd` NDJSON IPC socket path (defaults to `$XDG_RUNTIME_DIR/niridesk-wallpaperd.sock`).
    pub fn set_wallpaperd_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.wallpaperd.set_socket_path(socket_path);
    }

    /// Return an ergonomic async [`WallpaperdClient`] pointing at this controller's socket path.
    pub fn wallpaperd_client(&self) -> WallpaperdClient {
        self.wallpaperd.client()
    }

    /// Return a shared [`Notify`] woken immediately whenever `niridesk-wallpaperd` pushes
    /// `WallpaperdEvent::VideoEof` on exact `MPV_END_FILE_REASON_EOF`.
    pub fn wallpaperd_eof_notifier(&self) -> Arc<Notify> {
        self.wallpaperd.eof_notifier()
    }

    /// Return a shared [`Notify`] woken immediately whenever `niridesk-wallpaperd` emits
    /// `WallpaperdEvent::ColorFieldUpdated` (static load or video first rendered frame).
    pub fn wallpaperd_color_field_notifier(&self) -> Arc<Notify> {
        self.wallpaperd.color_field_notifier()
    }

    /// Take the latest `WallpaperdEvent::ColorFieldUpdated` pushed by `niridesk-wallpaperd`.
    pub fn take_latest_color_field(&self) -> Option<WallpaperdEvent> {
        self.wallpaperd.take_latest_color_field()
    }

    /// Drain buffered events pushed by `niridesk-wallpaperd` (`VideoEof`, `MediaLoaded`, `PausedChanged`, etc.).
    pub fn drain_wallpaperd_events(&mut self) -> Vec<WallpaperdEvent> {
        self.wallpaperd.drain_events()
    }

    /// Return `true` when the active live video wallpaper is driven by native `niridesk-wallpaperd`.
    pub fn is_using_wallpaperd(&self) -> bool {
        self.wallpaperd.is_active()
    }

    /// Return `true` when this controller itself auto-started the running `niridesk-wallpaperd` process.
    pub fn wallpaperd_spawned_by_self(&self) -> bool {
        self.wallpaperd.spawned_by_self()
    }

    #[cfg(test)]
    pub(crate) fn set_wallpaperd_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.wallpaperd.set_binary_override(override_bin);
    }

    pub fn active_renderer_pid(&self) -> Option<u32> {
        self.wallpaperd
            .active_pid()
            .or_else(|| self.stage.active_pid())
            .or_else(|| self.active_renderer.as_ref().map(|r| r.pid))
    }

    pub fn is_renderer_paused(&self) -> bool {
        self.wallpaperd.is_paused()
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.sigstopped || r.paused_via_ipc)
    }

    pub fn has_external_renderer(&self) -> bool {
        self.stage.is_active() || self.wallpaperd.is_active() || self.active_renderer.is_some()
    }

    pub fn is_playing_video_renderer(&self) -> bool {
        self.wallpaperd.is_active()
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.kind == ActiveExternalKind::Mpvpaper)
    }

    /// Record that a playlist step just occurred at `now_ms`, resetting the timer baseline.
    pub fn note_playlist_step(&mut self, now_ms: u64) {
        self.scheduler.note_step(now_ms);
    }

    /// Reap any stale managed `niridesk-stage`, `niridesk-wallpaperd`, `mpvpaper`, or
    /// `linux-wallpaperengine` process left behind by a previous crashed shell instance
    /// (verified via `/proc/<pid>/cmdline`).
    pub fn reap_stale_managed_renderer() {
        super::stage_client::reap_stale_stage_pid();
        reap_stale_managed_renderer_pid();
    }

    /// Check whether the active external renderer exited unexpectedly; returns its fallback image.
    pub fn poll_external_renderer_exited(&mut self) -> Option<Option<PathBuf>> {
        self.poll_external_renderer_exited_with_status()
            .map(|(fallback, _)| fallback)
    }

    /// Check whether the active external renderer exited; returns `(backdrop_fallback, clean_video_eof)`
    /// where `clean_video_eof` is `true` when legacy `mpvpaper` exited cleanly (`rc == 0`) in finite playback mode.
    pub fn poll_external_renderer_exited_with_status(&mut self) -> Option<(Option<PathBuf>, bool)> {
        if let Some(image_fallback) = self.stage.poll_exited() {
            return Some((Some(image_fallback), false));
        }
        if let Some(fallback) = self.wallpaperd.poll_exited() {
            return Some((fallback, false));
        }
        poll_managed_renderer_exited(&mut self.active_renderer)
    }

    pub fn is_effectively_paused(&self) -> bool {
        self.state.paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty()
            || self.is_renderer_paused()
    }

    /// Check whether the active finite video reached exact EOF (`WallpaperdEvent::VideoEof` on
    /// `niridesk-wallpaperd`, or `eof-reached` over mpv IPC for legacy `mpvpaper`).
    /// Returns `true` once the active video has finished playing (with a retry cooldown if advance fails).
    pub async fn poll_video_playback_finished(&mut self) -> bool {
        if !self.state.playlist.is_finite_playback() || self.is_effectively_paused() {
            return false;
        }
        if self.wallpaperd.is_active() {
            return self.wallpaperd.poll_video_finished();
        }
        poll_mpvpaper_eof(&mut self.active_renderer).await
    }

    /// Build terminal installation hint command for an optional dynamic wallpaper backend
    /// (never runs `sudo` or `pacman -Sy`, and never tells users to install `linux-wallpaperengine-git`).
    pub fn backend_install_hint(backend_bin: &str) -> &'static str {
        external_backends::backend_install_hint(backend_bin)
    }

    /// Build the exact `mpvpaper` CLI arguments isolated from user `mpv.conf` with clean fill scaling.
    pub fn build_mpvpaper_args(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        external_backends::build_mpvpaper_args(
            output_name,
            video_path,
            prefs,
            audio,
            muted_now,
            ipc_socket,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring `display.mode` (`auto` / `cover` / `contain` / `stretch` / `center`).
    pub fn build_mpvpaper_args_with_display(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display_mode: &str,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        external_backends::build_mpvpaper_args_with_display(
            output_name,
            video_path,
            prefs,
            audio,
            display_mode,
            muted_now,
            ipc_socket,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring full `WallpaperDisplayPrefs` (fit mode, alignment,
    /// zoom, solid background color to avoid mpv's default checkerboard tiles) and output resolution.
    #[allow(clippy::too_many_arguments)]
    pub fn build_mpvpaper_args_with_prefs(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display: &WallpaperDisplayPrefs,
        media_dims: Option<(u32, u32)>,
        output_dims: Option<(u32, u32)>,
        muted_now: bool,
        ipc_socket: Option<&Path>,
    ) -> Vec<String> {
        external_backends::build_mpvpaper_args_with_prefs(
            output_name,
            video_path,
            prefs,
            audio,
            display,
            media_dims,
            output_dims,
            muted_now,
            ipc_socket,
        )
    }

    /// Build `mpvpaper` CLI arguments honoring full `WallpaperDisplayPrefs` and finite video playback
    /// (`loop-file=no keep-open=yes` when `finite_playback` is `true` for "switch after playback ends").
    #[allow(clippy::too_many_arguments)]
    pub fn build_mpvpaper_args_with_playback(
        output_name: Option<&str>,
        video_path: &Path,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        display: &WallpaperDisplayPrefs,
        media_dims: Option<(u32, u32)>,
        output_dims: Option<(u32, u32)>,
        muted_now: bool,
        ipc_socket: Option<&Path>,
        finite_playback: bool,
    ) -> Vec<String> {
        external_backends::build_mpvpaper_args_with_playback(
            output_name,
            video_path,
            prefs,
            audio,
            display,
            media_dims,
            output_dims,
            muted_now,
            ipc_socket,
            finite_playback,
        )
    }

    /// Build the exact `linux-wallpaperengine` CLI arguments for a Scene/Web project.
    pub fn build_scene_engine_args(
        output_name: Option<&str>,
        project_dir: &Path,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        muted_now: bool,
    ) -> Vec<String> {
        external_backends::build_scene_engine_args(
            output_name,
            project_dir,
            assets_dir,
            prefs,
            audio,
            muted_now,
        )
    }

    /// Build `linux-wallpaperengine` CLI arguments honoring `prefs.layer`, `--scaling`, and `--clamp border`.
    pub fn build_scene_engine_args_with_scaling(
        output_name: Option<&str>,
        project_dir: &Path,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_mode: WallpaperFitMode,
        muted_now: bool,
    ) -> Vec<String> {
        external_backends::build_scene_engine_args_with_scaling(
            output_name,
            project_dir,
            assets_dir,
            prefs,
            audio,
            effective_mode,
            muted_now,
        )
    }

    /// Build complete verified `linux-wallpaperengine` CLI arguments using exact upstream syntax.
    #[allow(clippy::too_many_arguments)]
    pub fn build_scene_engine_args_full(
        output_name: Option<&str>,
        project_dir: &Path,
        kind: WallpaperKind,
        assets_dir: Option<&Path>,
        prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_mode: WallpaperFitMode,
        muted_now: bool,
        scene_props: &[(String, String)],
    ) -> Vec<String> {
        external_backends::build_scene_engine_args_full(
            output_name,
            project_dir,
            kind,
            assets_dir,
            prefs,
            audio,
            effective_mode,
            muted_now,
            scene_props,
        )
    }

    /// Terminate any active live/stage wallpaper renderer (`niridesk-stage` wallpaper slot,
    /// `niridesk-wallpaperd`, `mpvpaper`, or `linux-wallpaperengine`) cleanly so a replacement
    /// renderer can take over (keeping `niridesk-stage --role full` rail alive via `ClearWallpaper`).
    pub async fn stop_external_renderer(&mut self) {
        stop_legacy_child_renderer(&mut self.active_renderer).await;
        self.wallpaperd.shutdown(true).await;
        self.stage.clear_wallpaper_or_shutdown(true).await;
    }

    /// Graceful teardown intended for `niridesk-shell` daemon exit: stops any managed legacy child
    /// renderer, aborts event subscribers, and sends `Shutdown` to self-spawned `niridesk-wallpaperd`
    /// / `niridesk-stage` daemons (leaving zero orphan sockets).
    pub async fn shutdown_on_exit(&mut self) {
        stop_legacy_child_renderer(&mut self.active_renderer).await;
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
        stop_legacy_child_renderer(&mut self.active_renderer).await;
        self.wallpaperd.set_active(active_state);
        self.stage.clear_wallpaper_or_shutdown(false).await;
        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());

        Ok(WallpaperRenderAction::NativeWallpaperd {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Activate `item` (delegating static images to GTK4 crossfade, live videos primarily to
    /// `niridesk-wallpaperd` with automatic `mpvpaper` fallback, and Steam Workshop scenes cleanly
    /// to their static preview image when `linux-wallpaperengine` is not installed).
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
        assets_dir: Option<&Path>,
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
                            // Load new renderer FIRST, tear down prior video renderer AFTER `Ok`.
                            stop_legacy_child_renderer(&mut self.active_renderer).await;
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
                self.apply_scene_wallpaper(
                    item,
                    output_name,
                    output_dims,
                    assets_dir,
                    &effective_display,
                    preview,
                )
                .await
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
                        "niridesk-wallpaperd failed; attempting automatic mpvpaper fallback"
                    );
                }
            }
        }

        // Automatic fallback to legacy `mpvpaper` ONLY when `niridesk-wallpaperd` is absent/unavailable.
        if !command_in_path("mpvpaper") {
            self.stop_external_renderer().await;
            self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
            return Ok(WallpaperRenderAction::FallbackPreview {
                preview_path: preview,
                missing_backend: "niridesk-wallpaperd".to_string(),
                status_zh: "未找到 niridesk-wallpaperd 或 mpvpaper，已自动回退至高清静态预览图"
                    .to_string(),
                status_en: "Neither niridesk-wallpaperd nor mpvpaper is available; displaying static preview backdrop"
                    .to_string(),
                install_hint_command: String::new(),
            });
        }

        if !item.media_path.is_file() {
            return Err(WallpaperError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("video wallpaper not found: {}", item.media_path.display()),
            )));
        }

        if let Some(action) = self
            .try_hotswap_mpvpaper_video(
                item,
                output_name,
                output_dims,
                effective_display,
                preview.clone(),
            )
            .await
        {
            self.stage.clear_wallpaper_or_shutdown(false).await;
            return Ok(action);
        }

        let launched = prepare_mpvpaper_launch(
            item,
            output_name,
            output_dims,
            effective_display,
            &self.state.engine,
            &self.state.audio,
            self.effective_muted,
            self.state.playlist.is_finite_playback(),
        )?;
        self.stop_external_renderer().await;
        let pid = launched.child.id().unwrap_or(0);
        write_runtime_renderer_pid(pid);

        self.active_renderer = Some(ManagedExternalRenderer::new_mpvpaper(
            launched.child,
            pid,
            item.canonical_key.clone(),
            launched.initial_video_dims,
            launched.effective_mode,
            output_name.map(ToOwned::to_owned),
            launched.ipc_sock,
            preview.clone(),
        ));
        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());

        Ok(WallpaperRenderAction::ExternalMpvpaper {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    async fn apply_scene_wallpaper(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        assets_dir: Option<&Path>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        if !command_in_path("linux-wallpaperengine") {
            self.stop_external_renderer().await;
            self.record_selection(item.canonical_key.clone(), "preview", preview.as_deref());
            if let Some(preview_img) = preview.filter(|p| p.is_file()) {
                return Ok(WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: preview_img,
                });
            }
            return Ok(WallpaperRenderAction::FallbackPreview {
                preview_path: None,
                missing_backend: String::new(),
                status_zh: "工坊场景壁纸未包含静态预览图，已回退默认背景".to_string(),
                status_en: "Workshop scene wallpaper has no static preview image".to_string(),
                install_hint_command: String::new(),
            });
        }

        let scene_props = self.state.scene_properties_for(&item.canonical_key);
        let launched = prepare_scene_engine_launch(
            item,
            output_name,
            output_dims,
            assets_dir,
            self.state.assets.as_deref(),
            effective_display,
            &self.state.engine,
            &self.state.audio,
            self.effective_muted,
            &scene_props,
        )?;
        self.stop_external_renderer().await;
        let pid = launched.child.id().unwrap_or(0);
        write_runtime_renderer_pid(pid);
        let project_dir = launched.project_dir;

        self.active_renderer = Some(ManagedExternalRenderer::new_scene_engine(
            launched.child,
            pid,
            item.canonical_key.clone(),
            item.kind,
            launched.args,
            launched.scene_aspect_dims,
            launched.effective_mode,
            launched.resolved_output,
            project_dir.clone(),
            launched.resolved_assets,
            preview.clone(),
        ));
        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());

        Ok(WallpaperRenderAction::ExternalSceneEngine {
            pid,
            project_dir,
            backdrop_fallback: preview,
        })
    }

    /// Hot-swap a new video onto an already-running `mpvpaper` instance on the same output via
    /// JSON IPC (`loadfile ... replace` + live `set_property` updates), avoiding GPU teardown/flash.
    pub(crate) async fn try_hotswap_mpvpaper_video(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Option<WallpaperRenderAction> {
        let pid = hotswap_mpvpaper_renderer(
            &mut self.active_renderer,
            item,
            output_name,
            output_dims,
            effective_display,
            self.state.audio.volume,
            self.effective_muted,
            self.state.engine.speed,
            self.state.playlist.is_finite_playback(),
            self.state.paused,
            preview.clone(),
        )
        .await?;

        self.record_selection(item.canonical_key.clone(), "live", preview.as_deref());
        Some(WallpaperRenderAction::ExternalMpvpaper {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Push updated display scaling, alignment, zoom, background color, audio, speed, layer,
    /// finite-playback mode, and scene overrides to the live renderer (`niridesk-wallpaperd`
    /// updates instantaneously over NDJSON IPC; `mpvpaper` updates via JSON IPC;
    /// `linux-wallpaperengine` restarts whenever its effective CLI arguments change).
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

        let Some((kind, item_key, cached_dims, sock_opt, out_name_opt)) =
            self.active_renderer.as_ref().map(|r| {
                (
                    r.kind,
                    r.item_key.clone(),
                    r.media_dims,
                    r.mpv_ipc_socket.clone(),
                    r.output_name.clone(),
                )
            })
        else {
            return false;
        };

        let display = self
            .state
            .effective_display_for_output(Some(&item_key), out_name_opt.as_deref());
        match kind {
            ActiveExternalKind::Mpvpaper => {
                let Some(sock) = sock_opt else {
                    return false;
                };
                let effective_mute = self.state.audio.muted
                    || (self.state.engine.auto_mute && self.smart_auto_muted);
                self.effective_muted = effective_mute;
                apply_display_live_mpvpaper(
                    &mut self.active_renderer,
                    MpvpaperLiveUpdate {
                        sock: &sock,
                        cached_dims,
                        display: &display,
                        output_dims,
                        finite_playback: self.state.playlist.is_finite_playback(),
                        volume: self.state.audio.volume,
                        effective_mute,
                        speed: clamp_playback_speed(self.state.engine.speed),
                        paused: self.state.paused,
                    },
                )
                .await
            }
            ActiveExternalKind::LinuxWallpaperEngine => {
                let scene_props = self.state.scene_properties_for(&item_key);
                match prepare_scene_engine_respawn(
                    self.active_renderer.as_ref(),
                    item_key,
                    &display,
                    &self.state.engine,
                    &self.state.audio,
                    self.effective_muted,
                    &scene_props,
                    output_dims,
                ) {
                    SceneRespawnPlan::Unchanged => true,
                    SceneRespawnPlan::Unavailable => false,
                    SceneRespawnPlan::Ready(plan) => {
                        self.stop_external_renderer().await;
                        let pid = plan.child.id().unwrap_or(0);
                        write_runtime_renderer_pid(pid);
                        self.active_renderer = Some(ManagedExternalRenderer::new_scene_engine(
                            plan.child,
                            pid,
                            plan.item_key,
                            plan.scene_kind,
                            plan.args,
                            plan.cached_dims,
                            plan.effective_mode,
                            plan.output_name,
                            plan.project_dir,
                            plan.assets_dir,
                            plan.backdrop_fallback,
                        ));
                        true
                    }
                }
            }
        }
    }

    /// After a video starts in `Auto` mode, query its decoded `(width, height)` once over mpv IPC
    /// and apply the exact aspect-matched fit mode (`Cover` vs `Contain`).
    pub async fn probe_and_apply_auto_mpv_fit(&mut self, output_dims: Option<(u32, u32)>) {
        let needs_probe = self.active_renderer.as_ref().is_some_and(|r| {
            r.kind == ActiveExternalKind::Mpvpaper
                && !r.auto_probed_via_ipc
                && r.spawned_at.elapsed() >= Duration::from_millis(350)
        });
        if !needs_probe {
            return;
        }
        let (item_key, out_name) = self
            .active_renderer
            .as_ref()
            .map(|r| (r.item_key.clone(), r.output_name.clone()))
            .unwrap_or_default();
        if self
            .state
            .effective_display_for_output(Some(&item_key), out_name.as_deref())
            .fit_mode()
            != WallpaperFitMode::Auto
        {
            if let Some(ref mut r) = self.active_renderer {
                r.auto_probed_via_ipc = true;
            }
            return;
        }
        let _ = self.apply_display_live(output_dims).await;
    }

    /// Toggle or explicitly set manual wallpaper pause (uses native `SetPaused` on `niridesk-wallpaperd`).
    pub async fn set_manual_paused(&mut self, manual_paused: bool) -> WallpaperPauseState {
        self.state.manual_paused = manual_paused;
        self.apply_effective_pause_state().await
    }

    /// Update screen-lock pause state (`"lock"` reason) so `niridesk-wallpaperd` immediately
    /// freezes at ~0% CPU/GPU while the session lockscreen is active and resumes upon unlock.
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
    ///
    /// IMPORTANT: Only pauses when `output_occluded` is true (a fullscreen/maximized window covers
    /// the wallpaper and Overview is closed). Switching manually to `PerfMode::Gaming` while viewing
    /// an empty workspace or half-screen desktop window NEVER freezes the visible dynamic wallpaper.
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

        if let Some(ref mut renderer) = self.active_renderer {
            apply_pause_to_renderer(renderer, should_pause, self.state.manual_paused).await;
        }

        WallpaperPauseState {
            paused: should_pause,
            manual_paused: self.state.manual_paused,
            auto_pause_reasons: self.state.auto_pause_reasons.clone(),
            renderer_pid: self.active_renderer_pid(),
        }
    }

    /// Re-evaluate smart audio mute against active PipeWire `SinkInput`s and `PerfMode::Gaming`.
    /// Automatically mutes/unmutes wallpaper audio streams and returns the new `effective_muted` state.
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

        if let Some(ref renderer) = self.active_renderer {
            sync_mute_to_renderer(renderer, mute_now).await;
        }

        for stream in &snapshot.sink_inputs {
            if is_wallpaper_sink_input(stream, wp_pid) && stream.muted != mute_now {
                let _ = audio.set_sink_input_mute(stream.index, mute_now).await;
            }
        }

        mute_now
    }

    /// Configure playlist rotation settings (timer mode) and persist `wallpaper.json`.
    pub fn configure_playlist(
        &mut self,
        enabled: bool,
        interval: PlaylistInterval,
        order: PlaylistOrder,
    ) -> Result<(), WallpaperError> {
        self.configure_playlist_with_trigger(enabled, PlaylistTrigger::Timer, interval, order)
    }

    /// Configure playlist rotation settings including trigger mode (`Timer` vs `Finished`) and persist `wallpaper.json`.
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

    /// Select the next wallpaper according to `PlaylistOrder` (`Sequential` or `Shuffle`) and `filter`.
    pub fn select_next_wallpaper<'a>(
        &mut self,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        self.scheduler
            .select_next_wallpaper(&self.state, library, filter)
    }

    /// Check whether the playlist timer has elapsed at `now_ms`; if due, returns the next `WallpaperItem`.
    ///
    /// In `PlaylistTrigger::Finished` mode, actively playing video wallpapers (`mpvpaper` / `niridesk-wallpaperd`)
    /// are NEVER cut off by the timer (they advance via `poll_video_playback_finished` on EOF). Non-video items
    /// (static images and infinite 3D scenes) gracefully fall back to the configured `minutes` interval
    /// so rotation does not permanently stall when landing on a non-video item.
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
