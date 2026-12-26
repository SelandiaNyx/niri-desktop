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
    is_wallpaper_sink_input, should_auto_mute_wallpaper,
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
            .sync_audio(mute_now, self.state.audio.clamped_volume())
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
