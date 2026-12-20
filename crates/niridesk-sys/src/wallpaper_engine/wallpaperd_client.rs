//! Native `niridesk-wallpaperd` NDJSON IPC client & daemon session manager.
//!
//! - **What this file owns**:
//!   - Public protocol type re-exports from `niridesk-wallpaperd` (`WallpaperdClient`,
//!     `WallpaperdSubscriber`, `WallpaperdEvent`, `WallpaperdFitMode`, `WallpaperdLayer`,
//!     `WallpaperdLoadRequest`, `WallpaperdSetFitModeRequest`).
//!   - `WallpaperdSession` & `ActiveWallpaperdState`: socket path management, binary resolution
//!     (and test override), auto-spawn with detached `setsid()` + zombie reaper thread + `Ping`
//!     readiness wait, background event subscriber task (`VideoEof` notify + bounded recent-event
//!     ring buffer), `Load` / `SetFitMode` / `SetAudio` / `SetSpeed` / `SetLayer` / `SetPaused` /
//!     `Shutdown` dispatch, and clean self-owned teardown.
//! - **Explicitly does NOT own**: Legacy `mpvpaper` or `linux-wallpaperengine` backends
//!   (`external_backends.rs`), `wallpaper.json` persistence (`state.rs`), or top-level
//!   smart-pause/mute/playlist coordination (`controller.rs`).
//! - **Fault-isolation & safety boundaries**:
//!   - Never sends `SIGSTOP` to `niridesk-wallpaperd` (`SetPaused` performs clean 0% GPU/CPU freeze).
//!   - Always subscribes BEFORE sending `Load` so fast `VideoEof`/`MediaLoaded` events cannot race past.
//!   - Only terminates/unlinks `niridesk-wallpaperd` on shell exit when `spawned_by_self` is `true`
//!     (externally managed daemons stay alive across shell restarts).

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use niridesk_wallpaperd::{
    DEFAULT_CROSSFADE_MS as WALLPAPERD_DEFAULT_CROSSFADE_MS,
    LoadRequest as WallpaperdLoadRequest, SetFitModeRequest as WallpaperdSetFitModeRequest,
    WallpaperEvent as WallpaperdEvent, WallpaperFitMode as WallpaperdFitMode,
    WallpaperLayer as WallpaperdLayer, WallpaperdClient, WallpaperdSubscriber,
    default_socket_path as default_wallpaperd_socket_path, normalize_output_target,
};
use tokio::sync::Notify;

use super::scanner::WallpaperItem;
use super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    resolve_effective_fit_mode,
};
use super::{
    WallpaperError, clamp_playback_speed, is_process_alive, remove_stale_non_symlink_socket,
    resolve_suite_binary, runtime_renderer_pid_path, write_runtime_renderer_pid,
};

const MAX_WALLPAPERD_RECENT_EVENTS: usize = 64;

pub(crate) fn to_wallpaperd_fit_mode(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

pub(crate) fn to_wallpaperd_layer(prefs: &WallpaperEnginePrefs) -> WallpaperdLayer {
    WallpaperdLayer::parse_lossy(&prefs.layer)
}

pub(crate) struct ActiveWallpaperdState {
    pub(crate) pid: u32,
    pub(crate) item_key: String,
    pub(crate) video_path: PathBuf,
    pub(crate) output_name: Option<String>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) layer: WallpaperdLayer,
    pub(crate) backdrop_fallback: Option<PathBuf>,
    pub(crate) last_eof_advance_attempt: Option<Instant>,
    pub(crate) paused: bool,
}

/// Encapsulated `niridesk-wallpaperd` client connection, event subscriber, and child lifecycle state.
pub(crate) struct WallpaperdSession {
    socket: PathBuf,
    binary_override: Option<Option<PathBuf>>,
    pub(crate) spawned_by_self: bool,
    pub(crate) spawned_pid: Option<u32>,
    pub(crate) active: Option<ActiveWallpaperdState>,
    pending_eof: Arc<Mutex<Option<String>>>,
    eof_notify: Arc<Notify>,
    latest_color_field: Arc<Mutex<Option<WallpaperdEvent>>>,
    color_field_notify: Arc<Notify>,
    recent_events: Arc<Mutex<VecDeque<WallpaperdEvent>>>,
    sub_task: Option<tokio::task::JoinHandle<()>>,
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

    #[cfg(test)]
    pub(crate) fn set_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.binary_override = override_bin;
    }

    pub(crate) fn resolve_binary(&self) -> Option<PathBuf> {
        match &self.binary_override {
            Some(overridden) => overridden.clone(),
            None => resolve_suite_binary("niridesk-wallpaperd"),
        }
    }

    pub(crate) async fn is_available(&self) -> bool {
        let alive = self
            .client()
            .with_timeout(Duration::from_millis(200))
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

    pub(crate) async fn ensure_running(
        &mut self,
        target_layer: WallpaperdLayer,
        hwdec: &str,
        crossfade_ms: u64,
    ) -> Result<u32, WallpaperError> {
        let probe_client = self.client().with_timeout(Duration::from_millis(350));
        if let Ok((pid, _ver)) = probe_client.ping().await {
            return Ok(pid);
        }

        let Some(bin) = self.resolve_binary() else {
            return Err(WallpaperError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "niridesk-wallpaperd binary not found in sibling dir or $PATH",
            )));
        };

        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--socket")
            .arg(&self.socket)
            .arg("--layer")
            .arg(target_layer.as_str())
            .arg("--hwdec")
            .arg(hwdec)
            .arg("--crossfade-ms")
            .arg(crossfade_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid()` is async-signal-safe and detaches `niridesk-wallpaperd` into its own
        // session so clean IPC `Shutdown` controls its lifecycle without terminal signal hazards.
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }

        let mut child = cmd.spawn()?;
        let spawned_pid = child.id();
        let exited_early = Arc::new(AtomicBool::new(false));
        let exited_flag = Arc::clone(&exited_early);
        let _ = std::thread::Builder::new()
            .name("niridesk-wallpaperd-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
                exited_flag.store(true, Ordering::SeqCst);
            });

        let deadline = Instant::now() + Duration::from_millis(2500);
        let ready_client = self.client().with_timeout(Duration::from_millis(200));
        while Instant::now() < deadline {
            if let Ok((pid, _ver)) = ready_client.ping().await {
                self.spawned_by_self = true;
                self.spawned_pid = Some(pid);
                write_runtime_renderer_pid(pid);
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst) && spawned_pid > 1 {
            // SAFETY: Terminate unresponsive self-spawned `niridesk-wallpaperd` cleanly.
            unsafe {
                let _ = libc::kill(spawned_pid as i32, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "niridesk-wallpaperd did not answer Ping at {}",
                self.socket.display()
            ),
        )))
    }

    pub(crate) async fn ensure_subscriber(&mut self) {
        if self
            .sub_task
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let client = self.client().with_timeout(Duration::from_secs(2));
        let Ok(mut subscriber) = client.subscribe().await else {
            return;
        };

        let pending_eof = Arc::clone(&self.pending_eof);
        let eof_notify = Arc::clone(&self.eof_notify);
        let latest_color_field = Arc::clone(&self.latest_color_field);
        let color_field_notify = Arc::clone(&self.color_field_notify);
        let recent_events = Arc::clone(&self.recent_events);

        self.sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                let is_shutdown = matches!(event, WallpaperdEvent::ShuttingDown);
                if let WallpaperdEvent::VideoEof { ref path, .. } = event {
                    if let Ok(mut slot) = pending_eof.lock() {
                        *slot = Some(path.clone());
                    }
                    eof_notify.notify_one();
                } else if matches!(event, WallpaperdEvent::ColorFieldUpdated { .. }) {
                    if let Ok(mut slot) = latest_color_field.lock() {
                        *slot = Some(event.clone());
                    }
                    color_field_notify.notify_one();
                }
                if let Ok(mut q) = recent_events.lock() {
                    if q.len() >= MAX_WALLPAPERD_RECENT_EVENTS {
                        q.pop_front();
                    }
                    q.push_back(event);
                }
                if is_shutdown {
                    break;
                }
            }
        }));
    }

    /// Ensure daemon & subscriber are live and dispatch a `Load` request.
    ///
    /// Returns the uncommitted [`ActiveWallpaperdState`] so the caller can tear down any legacy
    /// child renderer only AFTER `Load` succeeds before recording `wallpaperd` as active.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_load(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        engine_prefs: &WallpaperEnginePrefs,
        audio: &WallpaperAudioConfig,
        effective_muted: bool,
        finite_playback: bool,
        target_paused: bool,
        preview: Option<PathBuf>,
    ) -> Result<ActiveWallpaperdState, WallpaperError> {
        let target_layer = to_wallpaperd_layer(engine_prefs);
        let hwdec = {
            let raw = engine_prefs.hwdec.trim();
            if raw.is_empty() {
                "vaapi".to_string()
            } else {
                engine_prefs.sanitized_hwdec().to_string()
            }
        };
        let crossfade_ms = if effective_display
            .transition
            .trim()
            .eq_ignore_ascii_case("none")
        {
            0
        } else {
            WALLPAPERD_DEFAULT_CROSSFADE_MS
        };

        let pid = self
            .ensure_running(target_layer, &hwdec, crossfade_ms)
            .await?;

        // Subscribe BEFORE `Load` so zero fast `VideoEof` or `MediaLoaded` events can race past.
        self.ensure_subscriber().await;
        if let Ok(mut slot) = self.pending_eof.lock() {
            *slot = None;
        }

        let target_output = normalize_output_target(output_name);
        let speed = clamp_playback_speed(engine_prefs.speed);
        let effective_mode = resolve_effective_fit_mode(
            effective_display.fit_mode(),
            item.dimensions,
            output_dims,
        );

        let load_req = WallpaperdLoadRequest {
            path: item.media_path.to_string_lossy().into_owned(),
            output: target_output.clone(),
            fit_mode: Some(to_wallpaperd_fit_mode(effective_display.fit_mode())),
            align_x: Some(effective_display.clamped_align_x()),
            align_y: Some(effective_display.clamped_align_y()),
            zoom: Some(effective_display.clamped_zoom()),
            bg_color: Some(effective_display.sanitized_bg_hex()),
            blur_backdrop: Some(effective_display.blur_backdrop),
            finite_playback: Some(finite_playback),
            paused: Some(target_paused),
            volume: Some(audio.volume.min(100)),
            muted: Some(effective_muted),
            speed: Some(speed),
            hwdec: Some(hwdec),
            crossfade_ms: Some(crossfade_ms),
            layer: Some(target_layer),
            fallback_image: preview.as_ref().map(|p| p.to_string_lossy().into_owned()),
        };

        self.client().load(load_req).await.map_err(|err| {
            WallpaperError::Io(std::io::Error::other(format!(
                "niridesk-wallpaperd Load failed: {err}"
            )))
        })?;

        Ok(ActiveWallpaperdState {
            pid,
            item_key: item.canonical_key.clone(),
            video_path: item.media_path.clone(),
            output_name: target_output,
            effective_mode,
            layer: target_layer,
            backdrop_fallback: preview,
            last_eof_advance_attempt: None,
            paused: target_paused,
        })
    }

    pub(crate) fn set_active(&mut self, state: ActiveWallpaperdState) {
        self.active = Some(state);
    }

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
        let speed = clamp_playback_speed(engine_prefs.speed);
        let target_layer = to_wallpaperd_layer(engine_prefs);
        let client = self.client();

        let fit_ok = client
            .set_fit_mode(WallpaperdSetFitModeRequest {
                fit_mode: to_wallpaperd_fit_mode(display.fit_mode()),
                align_x: Some(display.clamped_align_x()),
                align_y: Some(display.clamped_align_y()),
                zoom: Some(display.clamped_zoom()),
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
                Some(volume.min(100)),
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
        let Some((was_paused, output_name)) =
            self.active.as_ref().map(|w| (w.paused, w.output_name.clone()))
        else {
            return;
        };
        if was_paused == should_pause {
            return;
        }
        let client = self.client().with_timeout(Duration::from_millis(600));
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
        let Some(output_name) = self.active.as_ref().map(|w| w.output_name.clone()) else {
            return;
        };
        let client = self.client().with_timeout(Duration::from_millis(600));
        let _ = client
            .set_audio(Some(mute_now), Some(volume.min(100)), output_name)
            .await;
    }

    pub(crate) async fn shutdown(&mut self, include_external_active: bool) {
        if let Some(task) = self.sub_task.take() {
            task.abort();
        }
        if let Ok(mut slot) = self.pending_eof.lock() {
            *slot = None;
        }
        let spawned_by_self = self.spawned_by_self;
        let spawned_pid = self.spawned_pid;
        let active = self.active.take();
        let should_send_shutdown =
            spawned_by_self || (include_external_active && active.is_some());

        if should_send_shutdown {
            let client = self.client().with_timeout(Duration::from_millis(450));
            let _ = client.shutdown().await;

            if spawned_by_self {
                if let Some(pid) = spawned_pid
                    && pid > 1
                    && pid != std::process::id()
                {
                    let deadline = Instant::now() + Duration::from_millis(350);
                    while Instant::now() < deadline && is_process_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    if is_process_alive(pid) {
                        // Never SIGSTOP `niridesk-wallpaperd`; SIGTERM triggers clean teardown.
                        // SAFETY: `pid` is our own self-spawned `niridesk-wallpaperd` process (`> 1`, != self).
                        unsafe {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                        let term_deadline = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < term_deadline && is_process_alive(pid) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                    if !is_process_alive(pid) {
                        remove_stale_non_symlink_socket(&self.socket);
                    }
                }
                let _ = fs::remove_file(runtime_renderer_pid_path());
            }
        }

        if spawned_by_self {
            self.spawned_by_self = false;
            self.spawned_pid = None;
        }
    }
}
