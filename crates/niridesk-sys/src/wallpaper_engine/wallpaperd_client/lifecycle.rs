//! FD-hygienic auto-spawn, event subscriber setup, subscribe-before-load, and ownership-aware
//! teardown for [`WallpaperdSession`].
//!
//! - **What this file owns**:
//!   - `ensure_running`: validates socket path, probes live daemon, or spawns detached
//!     `niridesk-wallpaperd` with `setsid()` + `CLOSE_RANGE_CLOEXEC`, reaper thread, and
//!     bounded `Ping` readiness polling.
//!   - `send_load`: validates media/fallback paths, subscribes BEFORE `Load`, and clamps all
//!     numeric fields.
//!   - Managed ownership, frame receipts and teardown live in managed/.
//! - Event forwarding is isolated in `subscriber.rs`.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

use niridesk_ipc::wallpaper::{
    IpcError, LoadRequest as WallpaperdLoadRequest, WallpaperLayer as WallpaperdLayer,
    normalize_output_target,
};

use super::super::instance::{RendererInstance, missing_socket};
use super::super::scanner::WallpaperItem;
use super::super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, resolve_effective_fit_mode,
};
use super::super::{WallpaperError, clamp_playback_speed};
use super::sanitize::{
    WALLPAPERD_PROBE_TIMEOUT, WALLPAPERD_READY_PING_TIMEOUT, WALLPAPERD_READY_TIMEOUT,
    clamp_crossfade_ms, clamp_unit_align, clamp_volume, clamp_zoom, sanitize_hwdec_pref,
    sanitize_hwdec_token, validate_ipc_path, validate_runtime_socket_path,
};
use super::session::WallpaperdSession;
use super::{
    ActiveWallpaperdState, WALLPAPERD_DEFAULT_CROSSFADE_MS, to_wallpaperd_fit_mode,
    to_wallpaperd_layer,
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

/// One sanitization path for mirrored and independently assigned sources.
pub(super) struct Playback<'a> {
    pub(super) engine_prefs: &'a WallpaperEnginePrefs,
    pub(super) audio: &'a WallpaperAudioConfig,
    pub(super) effective_muted: bool,
    pub(super) finite_playback: bool,
    pub(super) target_paused: bool,
}

impl Playback<'_> {
    pub(super) fn load(
        &self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<&Path>,
    ) -> Result<WallpaperdLoadRequest, WallpaperError> {
        let Self {
            engine_prefs,
            audio,
            effective_muted,
            finite_playback,
            target_paused,
        } = *self;
        let media_path_str = validate_ipc_path(&item.media_path, "media")?;
        let fallback_image = match preview {
            Some(p) => Some(validate_ipc_path(p, "fallback_image")?),
            None => None,
        };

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

        let target_output = normalize_output_target(output_name);
        let speed = clamp_playback_speed(engine_prefs.speed);

        Ok(WallpaperdLoadRequest {
            path: media_path_str,
            output: target_output,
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
        })
    }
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
        match probe_client.ping_peer().await {
            Ok((peer, _)) => {
                let pid = peer.pid();
                self.instance
                    .get_or_insert_with(|| RendererInstance::attached(peer));
                return Ok(pid);
            }
            Err(IpcError::Io(err)) if self.instance.is_none() && missing_socket(&err) => {}
            Err(_) => return Err(WallpaperError::RendererBusy),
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
            .arg("--managed-by-shell")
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

        // A managed daemon must be able to pin an accepted client. Find
        // unsupported SO_PEERPIDFD kernels before creating a desktop role.
        let (probe, _peer) = tokio::net::UnixStream::pair()?;
        niridesk_ipc::renderer::RendererPeer::accepted(&probe)
            .map_err(|_| WallpaperError::RendererBusy)?;
        let instance = RendererInstance::launch(&mut cmd)?;
        let deadline = Instant::now() + WALLPAPERD_READY_TIMEOUT;
        let client = self
            .client()
            .with_peer(instance.peer())
            .with_timeout(WALLPAPERD_READY_PING_TIMEOUT);
        while instance.alive() && Instant::now() < deadline {
            if let Ok(Ok((pid, _))) = timeout_at(deadline, client.ping()).await {
                self.instance = Some(instance);
                return Ok(pid);
            }
            tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_millis(40)))
                .await;
        }
        Err(WallpaperError::RendererBusy)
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
        validate_runtime_socket_path(&self.socket)?;
        let load_req = Playback {
            engine_prefs,
            audio,
            effective_muted,
            finite_playback,
            target_paused,
        }
        .load(item, output_name, effective_display, preview.as_deref())?;
        let target_output = load_req.output.clone();
        let target_layer = to_wallpaperd_layer(engine_prefs);
        let hwdec = sanitize_hwdec_pref(engine_prefs);
        let crossfade_ms = load_req.crossfade_ms.unwrap_or_default();
        let effective_mode =
            resolve_effective_fit_mode(effective_display.fit_mode(), item.dimensions, output_dims);
        let (state, binding) = self
            .present_video(target_layer, &hwdec, crossfade_ms, load_req, None)
            .await?;
        Ok(ActiveWallpaperdState {
            pid: state.daemon_pid,
            binding: Some(binding),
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
}
