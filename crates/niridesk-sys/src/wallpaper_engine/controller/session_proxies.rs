//! Session proxy accessors and lifecycle polling helpers on [`WallpaperBackendController`].
//!
//! - **What this file owns**: thin delegation methods for `StageSession` and `WallpaperdSession`,
//!   active PID lookup, exit polling, pause check (honoring `screen_locked`), and shutdown.
//! - **Explicitly does NOT touch**: per-output dispatch (`dispatch.rs`) or policy evaluation
//!   (`policies_sync.rs`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::Notify;

use super::super::WallpaperError;
use super::super::stage_client::{StageEvent, StageRailState, StageRequest, StageRole};
use super::super::wallpaperd_client::{WallpaperdClient, WallpaperdEvent};
use super::WallpaperBackendController;

impl WallpaperBackendController {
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

    /// Use the same process handle as the rail handshake. Reopening by
    /// path alone loses continuity if the original PID is recycled.
    pub async fn stage_has_default_backdrop(&self, pid: u32) -> bool {
        self.stage.is_rail_active()
            && self
                .stage
                .client()
                .with_timeout(std::time::Duration::from_millis(350))
                .confirms_default_backdrop(pid)
                .await
                .unwrap_or(false)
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

    /// Bind to the current full Stage only. A missing session never spawns
    /// a renderer or promotes the wallpaper-only role.
    pub fn rail_placement_probe(
        &self,
        placement: &crate::RailPlacement,
        focused: Option<&str>,
    ) -> Option<super::super::stage_client::RailPlacementProbe> {
        self.stage.rail_placement_probe(placement, focused)
    }

    pub async fn send_stage_request(&self, req: &StageRequest) -> Result<(), WallpaperError> {
        self.stage.send_stage_request(req).await
    }

    pub async fn sync_stage_rail_state(
        &self,
        state: &StageRailState,
    ) -> Result<(), WallpaperError> {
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

    /// Last committed media type. Inspect current_output_layout() after
    /// hotplug to distinguish a removed video from a surviving image.
    pub fn is_playing_video_renderer(&self) -> bool {
        self.wallpaperd.has_video()
    }

    pub fn note_playlist_step(&mut self, now_ms: u64) {
        self.scheduler.note_step(now_ms);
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
        self.screen_locked
            || self.state.paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty()
            || self.is_renderer_paused()
    }

    /// Check whether the active finite video reached exact EOF (`WallpaperdEvent::VideoEof`).
    pub async fn poll_video_playback_finished(&mut self) -> bool {
        if self.suppress_rotation()
            || !self.state.playlist.is_finite_playback()
            || self.is_effectively_paused()
        {
            return false;
        }
        if self.wallpaperd.is_active() {
            return self.wallpaperd.poll_video_finished();
        }
        false
    }

    /// Terminate any active live/stage wallpaper renderer cleanly while keeping
    /// `niridesk-stage --role full` rail alive via `ClearWallpaper`.
    pub async fn stop_external_renderer(&mut self) {
        if self.stage.check_release().await.is_ok()
            && self.wallpaperd.check_handoff().await.is_ok()
            && self.wallpaperd.shutdown(true).await
        {
            self.stage.clear_wallpaper_or_shutdown(true).await;
        }
    }

    /// Graceful teardown on `niridesk-shell` daemon exit.
    pub async fn shutdown_on_exit(&mut self) {
        self.wallpaperd.shutdown(false).await;
        self.stage.shutdown(false).await;
    }
}
