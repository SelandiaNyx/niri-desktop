//! Smart pause/resume, PipeWire smart mute, and playlist scheduler delegation on
//! [`WallpaperBackendController`].
//!
//! - **What this file owns**: `set_manual_paused`, `set_screen_locked`, `sync_smart_pause`,
//!   `apply_effective_pause_state`, `sync_smart_mute`, `configure_playlist*`,
//!   `select_next_wallpaper`, and `poll_playlist_due`.
//! - **Invariant**: `self.screen_locked` always forces pause regardless of `manual_paused` or
//!   occlusion state.

use niridesk_ipc::PerfMode;

use super::super::WallpaperError;
use super::super::policies::{
    PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter,
    should_auto_mute_wallpaper,
};
use super::super::scanner::WallpaperItem;
use super::{WallpaperBackendController, WallpaperPauseState};
use crate::audio::{AudioController, AudioSnapshot};

impl WallpaperBackendController {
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
        self.update_auto_pause(output_occluded, perf_mode, gaming_pause_wallpaper);
        self.apply_effective_pause_state().await
    }

    fn update_auto_pause(
        &mut self,
        output_occluded: bool,
        perf_mode: PerfMode,
        gaming_pause_wallpaper: bool,
    ) {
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
    }

    async fn apply_effective_pause_state(&mut self) -> WallpaperPauseState {
        let should_pause = self.screen_locked
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = should_pause;

        self.wallpaperd.apply_pause_state(should_pause).await;

        WallpaperPauseState {
            paused: should_pause,
            manual_paused: self.state.manual_paused,
            auto_pause_reasons: self.state.auto_pause_reasons.clone(),
            renderer_pid: self.active_renderer_pid(),
        }
    }

    /// Compute the initial controls before preparing a replacement. Do
    /// not briefly play unmuted or unpaused while the first frame loads,
    /// and do not send new settings to the previous renderer on failure.
    pub fn prepare_policy(
        &mut self,
        output_occluded: bool,
        snapshot: &AudioSnapshot,
        perf_mode: PerfMode,
        gaming_pause: bool,
        gaming_mute: bool,
    ) {
        self.update_auto_pause(output_occluded, perf_mode, gaming_pause);
        self.update_auto_mute(snapshot, perf_mode, gaming_mute);
    }

    fn update_auto_mute(
        &mut self,
        snapshot: &AudioSnapshot,
        perf_mode: PerfMode,
        gaming_mute_wallpaper: bool,
    ) {
        self.smart_auto_muted = should_auto_mute_wallpaper(
            false,
            self.state.engine.auto_mute,
            perf_mode,
            gaming_mute_wallpaper,
            &snapshot.sink_inputs,
            self.active_renderer_pid(),
        );
    }

    /// Re-evaluate smart audio mute against active PipeWire `SinkInput`s and `PerfMode::Gaming`.
    pub async fn sync_smart_mute(
        &mut self,
        _audio: &AudioController,
        snapshot: &AudioSnapshot,
        perf_mode: PerfMode,
        gaming_mute_wallpaper: bool,
    ) -> bool {
        self.update_auto_mute(snapshot, perf_mode, gaming_mute_wallpaper);
        let mute_now = self.effective_muted_for_live_display();
        self.effective_muted = mute_now;

        self.wallpaperd
            .sync_audio(mute_now, self.state.audio.clamped_volume())
            .await;

        // Only the renderer's scoped IPC above can mutate its audio. A
        // Pulse client can choose its application label and process fields,
        // so matching those fields must never authorize changing a stream.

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
        let mut playlist = self.state.playlist.clone();
        playlist.enabled = enabled;
        playlist.trigger = trigger.as_legacy_str().to_string();
        playlist.minutes = interval.minutes();
        playlist.order = order.as_legacy_str().to_string();
        self.persist_playlist(playlist)
    }

    pub fn select_next_wallpaper<'a>(
        &mut self,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        if self.suppress_rotation() {
            return None;
        }
        self.scheduler
            .select_next_wallpaper(&self.state, library, filter)
    }

    pub fn poll_playlist_due<'a>(
        &mut self,
        now_ms: u64,
        library: &'a [WallpaperItem],
        filter: &WallpaperLibraryFilter,
    ) -> Option<&'a WallpaperItem> {
        // A single global timer or EOF cannot replace independent sources.
        // Leave the deck untouched until the caller returns to global mode.
        if self.suppress_rotation() {
            return None;
        }
        let paused = self.is_effectively_paused();
        let playing_video = self.is_playing_video_renderer();
        self.scheduler.poll_playlist_due(
            &self.state,
            paused,
            playing_video,
            now_ms,
            library,
            filter,
        )
    }
}
