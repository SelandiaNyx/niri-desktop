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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::instance::RendererInstance;
use niridesk_ipc::wallpaper::{
    SetFitModeRequest as WallpaperdSetFitModeRequest, WallpaperEvent as WallpaperdEvent,
    WallpaperdClient, default_socket_path as default_wallpaperd_socket_path,
};
use tokio::sync::Notify;

use super::super::state::{
    WallpaperDisplayPrefs, WallpaperEnginePrefs, resolve_effective_fit_mode,
};
use super::super::{clamp_playback_speed, is_process_alive, resolve_suite_binary};
use super::ActiveWallpaperdState;
use super::batch::ActiveWallpaperdBatch;
use super::controls::Control;
use super::sanitize::{
    MAX_WALLPAPERD_RECENT_EVENTS, WALLPAPERD_AVAIL_TIMEOUT, WALLPAPERD_CONTROL_TIMEOUT,
    clamp_unit_align, clamp_volume, clamp_zoom, validate_runtime_socket_path,
};
use super::to_wallpaperd_fit_mode;
use super::to_wallpaperd_layer;

/// Encapsulated `niridesk-wallpaperd` client connection, event subscriber, and child lifecycle state.
pub(crate) struct WallpaperdSession {
    pub(super) socket: PathBuf,
    pub(super) binary_override: Option<Option<PathBuf>>,
    pub(super) instance: Option<RendererInstance>,
    pub(super) managed: Option<niridesk_ipc::wallpaper::ManagedState>,
    pub(crate) active: Option<ActiveWallpaperdState>,
    pub(super) batch: Option<ActiveWallpaperdBatch>,
    pub(super) installation: Arc<()>,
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
            instance: None,
            managed: None,
            active: None,
            batch: None,
            installation: Arc::new(()),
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
        // An endpoint override may not redirect the current session.
        if self.instance.is_none() {
            self.socket = socket_path.into();
        }
    }

    #[cfg(test)]
    pub(super) fn set_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.binary_override = override_bin;
    }

    pub(crate) fn client(&self) -> WallpaperdClient {
        let client = WallpaperdClient::new(&self.socket);
        match &self.instance {
            Some(instance) => client.with_peer(instance.peer()),
            None => client,
        }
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
        self.active.is_some() || self.is_batch()
    }

    pub(crate) fn spawned_by_self(&self) -> bool {
        self.instance.as_ref().is_some_and(RendererInstance::owns)
    }

    // Reset the slots themselves. A task cancelled while publishing its
    // final event can only update the retired queue, never the next session.
    pub(super) fn reset_events(&mut self) {
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        self.latest_color_field = Arc::default();
        self.pending_eof = Arc::default();
        self.recent_events = Arc::default();
    }

    pub(crate) fn active_pid(&self) -> Option<u32> {
        self.active
            .as_ref()
            .map(|w| w.pid)
            .or_else(|| self.batch.as_ref().map(|w| w.pid))
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.active.as_ref().is_some_and(|w| w.paused)
            || self.batch.as_ref().is_some_and(|w| w.paused)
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
        let pid = self.active_pid()?;
        if self.instance.as_ref().map_or_else(
            || pid <= 1 || is_process_alive(pid),
            RendererInstance::alive,
        ) {
            return None;
        }
        let fallback = self
            .active
            .take()
            .and_then(|active| active.backdrop_fallback);
        self.batch = None;
        self.reset_events();
        self.instance = None;
        self.managed = None;
        Some(fallback)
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
        self.batch = None;
        self.installation = Arc::new(());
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
        if self.is_batch() || !self.can_control().await {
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
        let output_name = self.active.as_ref().and_then(|w| w.output_name.clone());
        if !self.has_video() || self.is_paused() == should_pause {
            return;
        }
        match self.control_scope().await {
            Control::Verified => {}
            Control::QuietOnly if should_pause => {}
            _ => return,
        }
        let client = self.client().with_timeout(WALLPAPERD_CONTROL_TIMEOUT);
        if client.set_paused(should_pause, output_name).await.is_ok() {
            if let Some(ref mut wd) = self.active {
                wd.paused = should_pause;
            }
            if let Some(batch) = &mut self.batch {
                batch.paused = should_pause;
            }
            if !should_pause && self.pending_eof.lock().is_ok_and(|slot| slot.is_some()) {
                self.eof_notify.notify_one();
            }
        }
    }

    pub(crate) async fn sync_audio(&self, mute_now: bool, volume: u8) {
        if !self.has_video() {
            return;
        }
        let volume = match self.control_scope().await {
            Control::Verified => Some(clamp_volume(volume)),
            Control::QuietOnly if mute_now => None,
            _ => return,
        };
        let output_name = self.active.as_ref().and_then(|w| w.output_name.clone());
        let client = self.client().with_timeout(WALLPAPERD_CONTROL_TIMEOUT);
        let _ = client.set_audio(Some(mute_now), volume, output_name).await;
    }
}

impl Drop for WallpaperdSession {
    fn drop(&mut self) {
        // Dropping a Tokio handle detaches its task. Explicitly stop a
        // subscription even when its external server stays alive.
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
    }
}
