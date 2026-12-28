//! FD-hygienic auto-spawn, event subscriber loop, subscribe-before-load, and ownership-aware
//! teardown for [`WallpaperdSession`].
//!
//! - **What this file owns**:
//!   - `ensure_running`: validates socket path, probes live daemon, or spawns detached
//!     `niridesk-wallpaperd` with `setsid()` + `CLOSE_RANGE_CLOEXEC`, reaper thread, and
//!     bounded `Ping` readiness polling.
//!   - `ensure_subscriber`: maintains one bounded NDJSON event reader task (`VideoEof`,
//!     `ColorFieldUpdated`, `ShuttingDown`, and capped ring buffer).
//!   - `send_load`: validates media/fallback paths, subscribes BEFORE `Load`, and clamps all
//!     numeric fields.
//!   - `shutdown`: ownership-aware graceful IPC `Shutdown` with `SIGTERM` fallback (never
//!     `SIGSTOP`) and safe non-symlink socket cleanup.
//! - **Explicitly does NOT own**: State accessors/polling (`session.rs`) or pure validation
//!   helpers (`sanitize.rs`).
//! - **Safety & invariants**: Never sends `SIGSTOP`; always guards `libc::kill` via
//!   `safe_child_pid_t` (`> 1`, `!= self`, fits in `pid_t`); never unlinks symlinks.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use niridesk_ipc::wallpaper::{
    LoadRequest as WallpaperdLoadRequest, WallpaperLayer as WallpaperdLayer,
    normalize_output_target,
};

use super::sanitize::{
    WALLPAPERD_LOAD_TIMEOUT, WALLPAPERD_PROBE_TIMEOUT, WALLPAPERD_READY_PING_TIMEOUT,
    WALLPAPERD_READY_TIMEOUT, WALLPAPERD_SHUTDOWN_TIMEOUT, clamp_crossfade_ms, clamp_unit_align,
    clamp_volume, clamp_zoom, safe_child_pid_t, sanitize_hwdec_pref, sanitize_hwdec_token,
    validate_ipc_path, validate_runtime_socket_path,
};
use super::session::WallpaperdSession;
use super::{
    ActiveWallpaperdState, WALLPAPERD_DEFAULT_CROSSFADE_MS, to_wallpaperd_fit_mode,
    to_wallpaperd_layer,
};
use super::super::scanner::WallpaperItem;
use super::super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, resolve_effective_fit_mode,
};
use super::super::{
    WallpaperError, clamp_playback_speed, is_process_alive, remove_stale_non_symlink_socket,
    runtime_renderer_pid_path, write_runtime_renderer_pid,
};

const HAZARDOUS_DAEMON_ENV_VARS: &[&str] = &["LD_PRELOAD", "LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

/// Strictly validate a resolved daemon executable path before spawning without `env_clear()`.
fn validate_daemon_exec_path(path: &Path) -> Result<(), WallpaperError> {
    let raw = path.as_os_str();
    let bytes = raw.as_bytes();
    if bytes.is_empty()
        || !path.is_absolute()
        || bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        || raw
            .to_str()
            .is_some_and(|s| s.chars().any(char::is_control))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(WallpaperError::InvalidConfig(format!(
            "invalid niridesk-wallpaperd executable path: {}",
            path.display()
        )));
    }
    let meta = fs::metadata(path).map_err(WallpaperError::Io)?;
    if !meta.is_file() || (meta.permissions().mode() & 0o111) == 0 {
        return Err(WallpaperError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "niridesk-wallpaperd executable is not an executable regular file: {}",
                path.display()
            ),
        )));
    }
    Ok(())
}

impl WallpaperdSession {
    pub(crate) async fn ensure_running(
        &mut self,
        target_layer: WallpaperdLayer,
        hwdec: &str,
        crossfade_ms: u64,
    ) -> Result<u32, WallpaperError> {
        validate_runtime_socket_path(&self.socket)?;

        let probe_client = self.client().with_timeout(WALLPAPERD_PROBE_TIMEOUT);
        if let Ok((pid, _ver)) = probe_client.ping().await {
            return Ok(pid);
        }

        let Some(bin) = self.resolve_binary() else {
            return Err(WallpaperError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "niridesk-wallpaperd binary not found in sibling dir or $PATH",
            )));
        };
        validate_daemon_exec_path(&bin)?;

        let clamped_fade = clamp_crossfade_ms(crossfade_ms);
        let safe_hwdec = sanitize_hwdec_token(hwdec);

        // Do NOT blind-`env_clear()`: `niridesk-wallpaperd` needs Mesa/Vulkan/DRM/Wayland/DBus/
        // XDG/locale env vars for EGL/GLES rendering. Strip hazardous linker/shell vars instead.
        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--socket")
            .arg(&self.socket)
            .arg("--layer")
            .arg(target_layer.as_str())
            .arg("--hwdec")
            .arg(safe_hwdec)
            .arg("--crossfade-ms")
            .arg(clamped_fade.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for var in HAZARDOUS_DAEMON_ENV_VARS {
            cmd.env_remove(var);
        }
        // SAFETY: `setsid()`, `close_range()`, and `fcntl()` are async-signal-safe. Setting
        // `CLOSE_RANGE_CLOEXEC` keeps Rust std's internal exec-error pipe alive if `execvp` fails,
        // while closing inherited parent FDs `>= 3` the instant `execvp` succeeds.
        unsafe {
            use std::os::unix::process::CommandExt;
            const CLOSE_RANGE_CLOEXEC_FLAG: libc::c_int = 1 << 2;
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                if libc::close_range(3, u32::MAX, CLOSE_RANGE_CLOEXEC_FLAG) != 0 {
                    for fd in 3..1024 {
                        let flags = libc::fcntl(fd, libc::F_GETFD);
                        if flags >= 0 {
                            let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                        }
                    }
                }
                Ok(())
            });
        }

        let child = cmd.spawn()?;
        let spawned_pid = child.id();
        let exited_early = Arc::new(AtomicBool::new(false));
        let child_slot = Arc::new(Mutex::new(Some(child)));
        let reap_slot = Arc::clone(&child_slot);
        let exited_flag = Arc::clone(&exited_early);
        let reap_fn = move || {
            if let Ok(mut guard) = reap_slot.lock()
                && let Some(mut c) = guard.take()
            {
                let _ = c.wait();
            }
            exited_flag.store(true, Ordering::SeqCst);
        };
        if std::thread::Builder::new()
            .name("niridesk-wallpaperd-reap".to_string())
            .spawn(reap_fn)
            .is_err()
        {
            // Fall back to Tokio blocking pool if OS thread creation fails; never panic.
            let fallback_slot = Arc::clone(&child_slot);
            let fallback_flag = Arc::clone(&exited_early);
            tokio::task::spawn_blocking(move || {
                if let Ok(mut guard) = fallback_slot.lock()
                    && let Some(mut c) = guard.take()
                {
                    let _ = c.wait();
                }
                fallback_flag.store(true, Ordering::SeqCst);
            });
        }

        let deadline = Instant::now() + WALLPAPERD_READY_TIMEOUT;
        let ready_client = self.client().with_timeout(WALLPAPERD_READY_PING_TIMEOUT);
        while Instant::now() < deadline {
            if let Ok((pid, _ver)) = ready_client.ping().await {
                if pid == spawned_pid {
                    self.spawned_by_self = true;
                    self.spawned_pid = Some(spawned_pid);
                    write_runtime_renderer_pid(spawned_pid);
                    return Ok(spawned_pid);
                }
                // A racing external/spoofed daemon answered the socket: terminate our own child
                // without adopting the unverified PID as `spawned_pid`.
                tracing::warn!(
                    expected_pid = spawned_pid,
                    answered_pid = pid,
                    "wallpaperd socket answered by unexpected PID; terminating own child"
                );
                if !exited_early.load(Ordering::SeqCst)
                    && let Some(pid_t) = safe_child_pid_t(spawned_pid)
                {
                    // SAFETY: `pid_t` is our own self-spawned child (`> 1`, `!= self`, fits in `pid_t`).
                    unsafe {
                        let _ = libc::kill(pid_t, libc::SIGTERM);
                    }
                }
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst)
            && let Some(pid_t) = safe_child_pid_t(spawned_pid)
        {
            // Never SIGSTOP `niridesk-wallpaperd`; SIGTERM triggers clean teardown.
            // SAFETY: `pid_t` is our own self-spawned child (`> 1`, `!= self`, fits in `pid_t`).
            unsafe {
                let _ = libc::kill(pid_t, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "niridesk-wallpaperd did not answer Ping at {}",
                self.socket.display()
            ),
        )))
    }

    /// Ensure daemon & subscriber are live and dispatch a `Load` request.
    ///
    /// Returns the uncommitted [`ActiveWallpaperdState`] so the caller can tear down any legacy
    /// child renderer only AFTER `Load` succeeds before recording `wallpaperd` as active.
    // Explicit per-load parameters mirroring `wallpaperd` `Load` request fields without wrapper struct churn.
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
        let media_path_str = validate_ipc_path(&item.media_path, "media")?;
        let fallback_image = match preview.as_deref() {
            Some(p) => Some(validate_ipc_path(p, "fallback_image")?),
            None => None,
        };
        validate_runtime_socket_path(&self.socket)?;

        let target_layer = to_wallpaperd_layer(engine_prefs);
        let hwdec = sanitize_hwdec_pref(engine_prefs);
        let crossfade_ms = if effective_display
            .transition
            .trim()
            .eq_ignore_ascii_case("none")
        {
            0
        } else {
            clamp_crossfade_ms(WALLPAPERD_DEFAULT_CROSSFADE_MS)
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
            path: media_path_str,
            output: target_output.clone(),
            fit_mode: Some(to_wallpaperd_fit_mode(effective_display.fit_mode())),
            align_x: Some(clamp_unit_align(effective_display.clamped_align_x())),
            align_y: Some(clamp_unit_align(effective_display.clamped_align_y())),
            zoom: Some(clamp_zoom(effective_display.clamped_zoom())),
            bg_color: Some(effective_display.sanitized_bg_hex()),
            blur_backdrop: Some(effective_display.blur_backdrop),
            finite_playback: Some(finite_playback),
            paused: Some(target_paused),
            volume: Some(clamp_volume(audio.volume)),
            muted: Some(effective_muted),
            speed: Some(speed),
            hwdec: Some(hwdec),
            crossfade_ms: Some(crossfade_ms),
            layer: Some(target_layer),
            fallback_image,
        };

        self.client()
            .with_timeout(WALLPAPERD_LOAD_TIMEOUT)
            .load(load_req)
            .await
            .map_err(|err| {
                WallpaperError::Io(io::Error::other(format!(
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

        let socket_ok = validate_runtime_socket_path(&self.socket).is_ok();
        if should_send_shutdown && socket_ok {
            let client = self.client().with_timeout(WALLPAPERD_SHUTDOWN_TIMEOUT);
            let _ = client.shutdown().await;
        }

        if spawned_by_self {
            if let Some(pid) = spawned_pid
                && let Some(pid_t) = safe_child_pid_t(pid)
            {
                let deadline = Instant::now() + Duration::from_millis(350);
                while Instant::now() < deadline && is_process_alive(pid) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                if is_process_alive(pid) {
                    // Never SIGSTOP `niridesk-wallpaperd`; SIGTERM triggers clean teardown.
                    // SAFETY: `pid_t` is our own self-spawned child (`> 1`, `!= self`, fits in `pid_t`).
                    unsafe {
                        let _ = libc::kill(pid_t, libc::SIGTERM);
                    }
                    let term_deadline = Instant::now() + Duration::from_millis(200);
                    while Instant::now() < term_deadline && is_process_alive(pid) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
                if socket_ok && !is_process_alive(pid) {
                    remove_stale_non_symlink_socket(&self.socket);
                }
            }
            let _ = fs::remove_file(runtime_renderer_pid_path());
            self.spawned_by_self = false;
            self.spawned_pid = None;
        }
    }
}
