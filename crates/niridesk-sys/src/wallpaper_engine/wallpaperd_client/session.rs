//! [`WallpaperdSession`] state container, accessors, exit/EOF polling, and live control IPC.
//!
//! - **What this file owns**:
//!   - `WallpaperdSession` struct definition, constructor, socket/client/notifier accessors,
//!     binary resolution, availability probe, unexpected-exit reaping, `VideoEof` debounce
//!     polling, and bounded live IPC updates (`apply_display_live`, `apply_pause_state`,
//!     `sync_audio`).
//! - **Explicitly does NOT own**: Auto-spawn, background event subscription, `Load`, or
//!   shutdown teardown (`lifecycle.rs`), or path/float validation helpers (`sanitize.rs`).
//! - **Fault-isolation & invariants**:
//!   - Every control RPC uses an explicit bounded timeout (`WALLPAPERD_CONTROL_TIMEOUT`).
//!   - Non-finite align/zoom/speed floats and volume values are clamped defensively before send.
//!   - `poll_video_finished` suppresses duplicate advances while paused or within the 5s cooldown.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use niridesk_ipc::wallpaper::{
    SetFitModeRequest as WallpaperdSetFitModeRequest, WallpaperEvent as WallpaperdEvent,
    WallpaperdClient, default_socket_path as default_wallpaperd_socket_path,
};
use tokio::sync::Notify;

use super::ActiveWallpaperdState;
use super::sanitize::{
    MAX_WALLPAPERD_RECENT_EVENTS, WALLPAPERD_AVAIL_TIMEOUT, WALLPAPERD_CONTROL_TIMEOUT,
    clamp_unit_align, clamp_volume, clamp_zoom, validate_runtime_socket_path,
};
use super::to_wallpaperd_fit_mode;
use super::to_wallpaperd_layer;
use super::super::state::{
    WallpaperDisplayPrefs, WallpaperEnginePrefs, resolve_effective_fit_mode,
};
use super::super::{
    clamp_playback_speed, is_process_alive, resolve_suite_binary, runtime_renderer_pid_path,
};

/// Encapsulated `niridesk-wallpaperd` client connection, event subscriber, and child lifecycle state.
pub(crate) struct WallpaperdSession {
    pub(super) socket: PathBuf,
    pub(super) binary_override: Option<Option<PathBuf>>,
    pub(crate) spawned_by_self: bool,
    pub(crate) spawned_pid: Option<u32>,
    pub(crate) active: Option<ActiveWallpaperdState>,
    pub(super) pending_eof: Arc<Mutex<Option<String>>>,
    pub(super) eof_notify: Arc<Notify>,
    pub(super) latest_color_field: Arc<Mutex<Option<WallpaperdEvent>>>,
    pub(super) color_field_notify: Arc<Notify>,
    pub(super) recent_events: Arc<Mutex<VecDeque<WallpaperdEvent>>>,
    pub(super) sub_task: Option<tokio::task::JoinHandle<()>>,
}

impl WallpaperdSession {
    pub(crate) fn new() -> Self {
        Self {
            socket: default_wallpaperd_socket_path(),
            binary_override: None,
            spawned_by_self: false,
            spawned_pid: None,
            active: None,
            pending_eof: Arc::new(Mutex::new(None)),
            eof_notify: Arc::new(Notify::new()),
            latest_color_field: Arc::new(Mutex::new(None)),
            color_field_notify: Arc::new(Notify::new()),
            recent_events: Arc::new(Mutex::new(VecDeque::with_capacity(
                MAX_WALLPAPERD_RECENT_EVENTS,
            ))),
            sub_task: None,
        }
    }

    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn set_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.socket = socket_path.into();
    }

    #[cfg(test)]
    pub(super) fn set_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.binary_override = override_bin;
    }

    pub(crate) fn client(&self) -> WallpaperdClient {
        WallpaperdClient::new(&self.socket)
    }

    pub(crate) fn eof_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.eof_notify)
    }

    pub(crate) fn color_field_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.color_field_notify)
    }

    pub(crate) fn take_latest_color_field(&self) -> Option<WallpaperdEvent> {
        self.latest_color_field
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub(crate) fn drain_events(&mut self) -> Vec<WallpaperdEvent> {
        self.recent_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn spawned_by_self(&self) -> bool {
        self.spawned_by_self
    }

    pub(crate) fn active_pid(&self) -> Option<u32> {
        self.active.as_ref().map(|w| w.pid)
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.active.as_ref().is_some_and(|w| w.paused)
    }

    pub(crate) fn resolve_binary(&self) -> Option<PathBuf> {
        match &self.binary_override {
            Some(overridden) => overridden.clone(),
            None => resolve_suite_binary("niridesk-wallpaperd"),
        }
    }

    pub(crate) async fn is_available(&self) -> bool {
        let alive = validate_runtime_socket_path(&self.socket).is_ok()
            && self
                .client()
                .with_timeout(WALLPAPERD_AVAIL_TIMEOUT)
                .ping()
                .await
                .is_ok();
        alive || self.resolve_binary().is_some()
    }

    pub(crate) fn active_target(&self) -> Option<(String, Option<String>)> {
        self.active
            .as_ref()
            .map(|w| (w.item_key.clone(), w.output_name.clone()))
    }

    /// Reap an unexpected `niridesk-wallpaperd` exit and return its static backdrop fallback.
    pub(crate) fn poll_exited(&mut self) -> Option<Option<PathBuf>> {
        let wd = self.active.as_ref()?;
        if wd.pid <= 1 || is_process_alive(wd.pid) {
            return None;
        }
        let old = self.active.take()?;
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if self.spawned_pid == Some(old.pid) {
            self.spawned_by_self = false;
            self.spawned_pid = None;
            let _ = fs::remove_file(runtime_renderer_pid_path());
        }
        Some(old.backdrop_fallback)
    }

    /// Check whether `niridesk-wallpaperd` delivered `VideoEof` matching the currently active video.
    pub(crate) fn poll_video_finished(&mut self) -> bool {
        let Some(ref mut wd) = self.active else {
            return false;
        };
        if wd.paused {
            return false;
        }
        if let Some(last_attempt) = wd.last_eof_advance_attempt
            && last_attempt.elapsed() < Duration::from_secs(5)
        {
            return false;
        }
        let pending_path = self
            .pending_eof
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(eof_path) = pending_path {
            let matches_active = eof_path.is_empty()
                || Path::new(&eof_path) == wd.video_path
                || eof_path == wd.video_path.to_string_lossy();
            if matches_active {
                wd.last_eof_advance_attempt = Some(Instant::now());
                return true;
            }
        }
        false
    }

    pub(crate) fn set_active(&mut self, state: ActiveWallpaperdState) {
        self.active = Some(state);
    }

    // Explicit per-request parameters mirroring `wallpaperd` live display/audio/speed IPC payloads.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_display_live(
        &mut self,
        output_name: Option<String>,
        display: &WallpaperDisplayPrefs,
        engine_prefs: &WallpaperEnginePrefs,
        volume: u8,
        effective_mute: bool,
        finite_playback: bool,
        output_dims: Option<(u32, u32)>,
    ) -> bool {
        if validate_runtime_socket_path(&self.socket).is_err() {
            return false;
        }
        let speed = clamp_playback_speed(engine_prefs.speed);
        let target_layer = to_wallpaperd_layer(engine_prefs);
        let client = self.client().with_timeout(WALLPAPERD_CONTROL_TIMEOUT);

        let fit_ok = client
            .set_fit_mode(WallpaperdSetFitModeRequest {
                fit_mode: to_wallpaperd_fit_mode(display.fit_mode()),
                align_x: Some(clamp_unit_align(display.clamped_align_x())),
                align_y: Some(clamp_unit_align(display.clamped_align_y())),
                zoom: Some(clamp_zoom(display.clamped_zoom())),
                bg_color: Some(display.sanitized_bg_hex()),
                blur_backdrop: Some(display.blur_backdrop),
                finite_playback: Some(finite_playback),
                output: output_name.clone(),
            })
            .await
            .is_ok();
        let audio_ok = client
            .set_audio(
                Some(effective_mute),
                Some(clamp_volume(volume)),
                output_name.clone(),
            )
            .await
            .is_ok();
        let speed_ok = client.set_speed(speed, output_name.clone()).await.is_ok();
        let layer_ok = client.set_layer(target_layer, output_name).await.is_ok();

        let ok = fit_ok && audio_ok && speed_ok && layer_ok;
        if ok && let Some(ref mut wd) = self.active {
            wd.effective_mode = resolve_effective_fit_mode(display.fit_mode(), None, output_dims);
            wd.layer = target_layer;
            wd.last_eof_advance_attempt = None;
            if !finite_playback && let Ok(mut slot) = self.pending_eof.lock() {
                *slot = None;
            }
        }
        ok
    }

    pub(crate) async fn apply_pause_state(&mut self, should_pause: bool) {
        if validate_runtime_socket_path(&self.socket).is_err() {
            return;
        }
        let Some((was_paused, output_name)) =
            self.active.as_ref().map(|w| (w.paused, w.output_name.clone()))
        else {
            return;
        };
        if was_paused == should_pause {
            return;
        }
        let client = self.client().with_timeout(WALLPAPERD_CONTROL_TIMEOUT);
        if client.set_paused(should_pause, output_name).await.is_ok() {
            if let Some(ref mut wd) = self.active {
                wd.paused = should_pause;
            }
            if !should_pause && self.pending_eof.lock().is_ok_and(|slot| slot.is_some()) {
                self.eof_notify.notify_one();
            }
        }
    }

    pub(crate) async fn sync_audio(&self, mute_now: bool, volume: u8) {
        if validate_runtime_socket_path(&self.socket).is_err() {
            return;
        }
        let Some(output_name) = self.active.as_ref().map(|w| w.output_name.clone()) else {
            return;
        };
        let client = self.client().with_timeout(WALLPAPERD_CONTROL_TIMEOUT);
        let _ = client
            .set_audio(Some(mute_now), Some(clamp_volume(volume)), output_name)
            .await;
    }
}
