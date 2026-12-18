//! Stateful wallpaper backend controller managing native `selandia-wallpaperd` NDJSON IPC
//! (primary), automatic `mpvpaper` fallback with JSON IPC hot-swap, `linux-wallpaperengine`
//! scene/web launches, pause/resume on fullscreen/gaming/lock, smart PipeWire mute sync, and
//! playlist rotation execution.
//!
//! - **What this file owns**:
//!   - `WallpaperBackendController`, `WallpaperRenderAction`, and `WallpaperPauseState`.
//!   - `selandia-wallpaperd` daemon lifecycle (reap stale, auto-spawn, subscriber task, `Load`,
//!     `SetFitMode`, `SetAudio`, `SetSpeed`, `SetLayer`, `SetPaused`, `Shutdown`, EOF notify).
//!   - Legacy `mpvpaper` CLI builder & JSON IPC live property/EOF/hotswap handlers.
//!   - `linux-wallpaperengine` CLI builder, CEF `LD_PRELOAD` ordering for `Web` scenes, manual
//!     `SIGSTOP`/`SIGCONT` toggle, and dynamic `/sys/class/drm/card*-*/status` output detection.
//! - **Explicitly does NOT own**: `wallpaper.json` schema (`state.rs`), library scanning
//!   (`scanner.rs`), scene property parsing (`scene_props.rs`), or occlusion/mute math (`policies.rs`).
//! - **Fault-isolation & safety boundaries**: Never hardcodes display connector names (like `DP-6`);
//!   never sends `SIGSTOP` to `selandia-wallpaperd` or automatic `SIGSTOP` to `linux-wallpaperengine`;
//!   spawns replacement external renderers BEFORE stopping the previous renderer so failed launches
//!   never leave the desktop blank.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use selandia_ipc::PerfMode;
use selandia_wallpaperd::{
    DEFAULT_CROSSFADE_MS as WALLPAPERD_DEFAULT_CROSSFADE_MS, LoadRequest as WallpaperdLoadRequest,
    SetFitModeRequest as WallpaperdSetFitModeRequest, WallpaperEvent as WallpaperdEvent,
    WallpaperFitMode as WallpaperdFitMode, WallpaperLayer as WallpaperdLayer, WallpaperdClient,
    default_socket_path as default_wallpaperd_socket_path, normalize_output_target,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::Notify;

use crate::audio::{AudioController, AudioSnapshot};

use super::policies::{
    PlaylistInterval, PlaylistOrder, PlaylistScheduler, PlaylistTrigger, WallpaperLibraryFilter,
    is_wallpaper_sink_input, should_auto_mute_wallpaper,
};
use super::scanner::{WallpaperItem, WallpaperKind, WallpaperSource};
use super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    WallpaperSelectionEntry, WallpaperStateFile, resolve_effective_fit_mode,
};
use super::{WallpaperError, atomic_write_private, command_in_path, resolve_suite_binary};

const MAX_WALLPAPERD_RECENT_EVENTS: usize = 64;

fn to_wallpaperd_fit_mode(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

fn to_wallpaperd_layer(prefs: &WallpaperEnginePrefs) -> WallpaperdLayer {
    WallpaperdLayer::parse_lossy(&prefs.layer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperRenderAction {
    /// Static image handled natively by `selandia-shell` GTK4 GPU crossfade surface (`0` child procs).
    NativeGtkCrossfade { image_path: PathBuf },
    /// Live video rendered natively by `selandia-wallpaperd` (libmpv + EGL/GLES 3.2 GPU crossfade).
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveExternalKind {
    Mpvpaper,
    LinuxWallpaperEngine,
}

struct ActiveWallpaperdState {
    pid: u32,
    item_key: String,
    video_path: PathBuf,
    output_name: Option<String>,
    effective_mode: WallpaperFitMode,
    layer: WallpaperdLayer,
    backdrop_fallback: Option<PathBuf>,
    last_eof_advance_attempt: Option<Instant>,
    paused: bool,
}

struct ManagedExternalRenderer {
    kind: ActiveExternalKind,
    child: Child,
    pid: u32,
    item_key: String,
    scene_kind: WallpaperKind,
    scene_args_fingerprint: Vec<String>,
    media_dims: Option<(u32, u32)>,
    effective_mode: WallpaperFitMode,
    auto_probed_via_ipc: bool,
    output_name: Option<String>,
    project_dir: Option<PathBuf>,
    assets_dir: Option<PathBuf>,
    mpv_ipc_socket: Option<PathBuf>,
    backdrop_fallback: Option<PathBuf>,
    spawned_at: Instant,
    last_eof_advance_attempt: Option<Instant>,
    paused_via_ipc: bool,
    sigstopped: bool,
}

/// Stateful controller managing wallpaper state, native `selandia-wallpaperd` NDJSON IPC
/// (with automatic `mpvpaper` fallback), native pause/resume on fullscreen/gaming/lock,
/// smart audio mute, and playlist rotation.
pub struct WallpaperBackendController {
    state_path: PathBuf,
    state: WallpaperStateFile,
    wallpaperd_socket: PathBuf,
    wallpaperd_binary_override: Option<Option<PathBuf>>,
    wallpaperd_spawned_by_self: bool,
    wallpaperd_spawned_pid: Option<u32>,
    wallpaperd_active: Option<ActiveWallpaperdState>,
    wallpaperd_pending_eof: Arc<Mutex<Option<String>>>,
    wallpaperd_eof_notify: Arc<Notify>,
    wallpaperd_recent_events: Arc<Mutex<VecDeque<WallpaperdEvent>>>,
    wallpaperd_sub_task: Option<tokio::task::JoinHandle<()>>,
    active_renderer: Option<ManagedExternalRenderer>,
    screen_locked: bool,
    effective_muted: bool,
    smart_auto_muted: bool,
    scheduler: PlaylistScheduler,
}

impl WallpaperBackendController {
    pub fn new(state_path: impl Into<PathBuf>, state: WallpaperStateFile) -> Self {
        let effective_muted = state.audio.muted;
        Self {
            state_path: state_path.into(),
            state,
            wallpaperd_socket: default_wallpaperd_socket_path(),
            wallpaperd_binary_override: None,
            wallpaperd_spawned_by_self: false,
            wallpaperd_spawned_pid: None,
            wallpaperd_active: None,
            wallpaperd_pending_eof: Arc::new(Mutex::new(None)),
            wallpaperd_eof_notify: Arc::new(Notify::new()),
            wallpaperd_recent_events: Arc::new(Mutex::new(VecDeque::with_capacity(
                MAX_WALLPAPERD_RECENT_EVENTS,
            ))),
            wallpaperd_sub_task: None,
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

    /// Return the configured `selandia-wallpaperd` NDJSON IPC socket path.
    pub fn wallpaperd_socket_path(&self) -> &Path {
        &self.wallpaperd_socket
    }

    /// Override the `selandia-wallpaperd` NDJSON IPC socket path (defaults to `$XDG_RUNTIME_DIR/selandia-wallpaperd.sock`).
    pub fn set_wallpaperd_socket_path(&mut self, socket_path: impl Into<PathBuf>) {
        self.wallpaperd_socket = socket_path.into();
    }

    /// Return an ergonomic async [`WallpaperdClient`] pointing at this controller's socket path.
    pub fn wallpaperd_client(&self) -> WallpaperdClient {
        WallpaperdClient::new(&self.wallpaperd_socket)
    }

    /// Return a shared [`Notify`] woken immediately whenever `selandia-wallpaperd` pushes
    /// `WallpaperdEvent::VideoEof` on exact `MPV_END_FILE_REASON_EOF`.
    pub fn wallpaperd_eof_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.wallpaperd_eof_notify)
    }

    /// Drain buffered events pushed by `selandia-wallpaperd` (`VideoEof`, `MediaLoaded`, `PausedChanged`, etc.).
    pub fn drain_wallpaperd_events(&mut self) -> Vec<WallpaperdEvent> {
        self.wallpaperd_recent_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// Return `true` when the active live video wallpaper is driven by native `selandia-wallpaperd`.
    pub fn is_using_wallpaperd(&self) -> bool {
        self.wallpaperd_active.is_some()
    }

    /// Return `true` when this controller itself auto-started the running `selandia-wallpaperd` process.
    pub fn wallpaperd_spawned_by_self(&self) -> bool {
        self.wallpaperd_spawned_by_self
    }

    #[cfg(test)]
    pub(crate) fn set_wallpaperd_binary_override(&mut self, override_bin: Option<Option<PathBuf>>) {
        self.wallpaperd_binary_override = override_bin;
    }

    fn resolve_wallpaperd_binary(&self) -> Option<PathBuf> {
        match &self.wallpaperd_binary_override {
            Some(overridden) => overridden.clone(),
            None => resolve_suite_binary("selandia-wallpaperd"),
        }
    }

    pub fn active_renderer_pid(&self) -> Option<u32> {
        self.wallpaperd_active
            .as_ref()
            .map(|w| w.pid)
            .or_else(|| self.active_renderer.as_ref().map(|r| r.pid))
    }

    pub fn is_renderer_paused(&self) -> bool {
        self.wallpaperd_active.as_ref().is_some_and(|w| w.paused)
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.sigstopped || r.paused_via_ipc)
    }

    pub fn has_external_renderer(&self) -> bool {
        self.wallpaperd_active.is_some() || self.active_renderer.is_some()
    }

    pub fn is_playing_video_renderer(&self) -> bool {
        self.wallpaperd_active.is_some()
            || self
                .active_renderer
                .as_ref()
                .is_some_and(|r| r.kind == ActiveExternalKind::Mpvpaper)
    }

    /// Record that a playlist step just occurred at `now_ms`, resetting the timer baseline.
    pub fn note_playlist_step(&mut self, now_ms: u64) {
        self.scheduler.note_step(now_ms);
    }

    /// Reap any stale managed `selandia-wallpaperd`, `mpvpaper`, or `linux-wallpaperengine`
    /// process left behind by a previous crashed shell instance (verified via `/proc/<pid>/cmdline`).
    pub fn reap_stale_managed_renderer() {
        let pid_file = runtime_renderer_pid_path();
        let Ok(raw) = fs::read_to_string(&pid_file) else {
            return;
        };
        let _ = fs::remove_file(&pid_file);
        let Ok(pid) = raw.trim().parse::<u32>() else {
            return;
        };
        if pid <= 1 || pid == std::process::id() {
            return;
        }
        let Ok(cmdline_bytes) = fs::read(format!("/proc/{pid}/cmdline")) else {
            return;
        };
        let cmdline = String::from_utf8_lossy(&cmdline_bytes);
        if cmdline.contains("selandia-wallpaperd") {
            // Never SIGSTOP `selandia-wallpaperd`; SIGTERM triggers clean Wayland/EGL teardown & socket unlink.
            // SAFETY: Validated PID owns an orphaned managed `selandia-wallpaperd` process.
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        } else if cmdline.contains("mpvpaper") || cmdline.contains("linux-wallpaperengine") {
            // SAFETY: Validated PID owns an orphaned managed wallpaper renderer process.
            unsafe {
                let _ = libc::kill(pid as i32, libc::SIGCONT);
                let _ = libc::kill(pid as i32, libc::SIGTERM);
            }
        }
    }

    /// Check whether the active external renderer exited unexpectedly; returns its fallback image.
    pub fn poll_external_renderer_exited(&mut self) -> Option<Option<PathBuf>> {
        self.poll_external_renderer_exited_with_status()
            .map(|(fallback, _)| fallback)
    }

    /// Check whether the active external renderer exited; returns `(backdrop_fallback, clean_video_eof)`
    /// where `clean_video_eof` is `true` when legacy `mpvpaper` exited cleanly (`rc == 0`) in finite playback mode.
    pub fn poll_external_renderer_exited_with_status(&mut self) -> Option<(Option<PathBuf>, bool)> {
        if let Some(ref wd) = self.wallpaperd_active {
            let dead = wd.pid > 1 && !is_process_alive(wd.pid);
            if dead {
                let old = self.wallpaperd_active.take()?;
                if let Some(task) = self.wallpaperd_sub_task.take() {
                    task.abort();
                }
                if self.wallpaperd_spawned_pid == Some(old.pid) {
                    self.wallpaperd_spawned_by_self = false;
                    self.wallpaperd_spawned_pid = None;
                    let _ = fs::remove_file(runtime_renderer_pid_path());
                }
                return Some((old.backdrop_fallback, false));
            }
        }

        let status = self
            .active_renderer
            .as_mut()
            .and_then(|r| r.child.try_wait().ok().flatten())?;
        let old = self.active_renderer.take()?;
        let clean_video_eof = old.kind == ActiveExternalKind::Mpvpaper && status.success();
        if let Some(sock) = old.mpv_ipc_socket {
            let _ = fs::remove_file(sock);
        }
        let _ = fs::remove_file(runtime_renderer_pid_path());
        Some((old.backdrop_fallback, clean_video_eof))
    }

    pub fn is_effectively_paused(&self) -> bool {
        self.state.paused
            || self.state.manual_paused
            || !self.state.auto_pause_reasons.is_empty()
            || self.is_renderer_paused()
    }

    /// Check whether the active finite video reached exact EOF (`WallpaperdEvent::VideoEof` on
    /// `selandia-wallpaperd`, or `eof-reached` over mpv IPC for legacy `mpvpaper`).
    /// Returns `true` once the active video has finished playing (with a retry cooldown if advance fails).
    pub async fn poll_video_playback_finished(&mut self) -> bool {
        if !self.state.playlist.is_finite_playback() || self.is_effectively_paused() {
            return false;
        }

        if let Some(ref mut wd) = self.wallpaperd_active {
            if wd.paused {
                return false;
            }
            if let Some(last_attempt) = wd.last_eof_advance_attempt
                && last_attempt.elapsed() < Duration::from_secs(5)
            {
                return false;
            }
            let pending_path = self
                .wallpaperd_pending_eof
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
            return false;
        }

        let sock = {
            let Some(ref r) = self.active_renderer else {
                return false;
            };
            if r.kind != ActiveExternalKind::Mpvpaper
                || r.paused_via_ipc
                || r.sigstopped
                || r.spawned_at.elapsed() < Duration::from_millis(500)
            {
                return false;
            }
            if let Some(last_attempt) = r.last_eof_advance_attempt
                && last_attempt.elapsed() < Duration::from_secs(5)
            {
                return false;
            }
            let Some(ref sock) = r.mpv_ipc_socket else {
                return false;
            };
            sock.clone()
        };

        if query_mpv_ipc_property_bool(&sock, "eof-reached").await == Some(true) {
            if let Some(ref mut r) = self.active_renderer {
                r.last_eof_advance_attempt = Some(Instant::now());
            }
            return true;
        }
        false
    }

    /// Build terminal installation hint command for an optional dynamic wallpaper backend
    /// (never runs `sudo` or `pacman -Sy`, and never tells users to install `linux-wallpaperengine-git`).
    pub fn backend_install_hint(backend_bin: &str) -> &'static str {
        match backend_bin {
            "selandia-wallpaperd" | "linux-wallpaperengine" => "",
            "mpvpaper" => "paru -S --needed mpvpaper",
            _ => "sudo pacman -S --needed ffmpeg",
        }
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
        Self::build_mpvpaper_args_with_display(
            output_name,
            video_path,
            prefs,
            audio,
            "cover",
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
        let disp = WallpaperDisplayPrefs {
            mode: display_mode.to_string(),
            ..WallpaperDisplayPrefs::default()
        };
        Self::build_mpvpaper_args_with_prefs(
            output_name,
            video_path,
            prefs,
            audio,
            &disp,
            None,
            None,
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
        Self::build_mpvpaper_args_with_playback(
            output_name,
            video_path,
            prefs,
            audio,
            display,
            media_dims,
            output_dims,
            muted_now,
            ipc_socket,
            false,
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
        let hwdec = if prefs.hwdec.trim().is_empty() {
            "auto"
        } else {
            prefs.hwdec.trim()
        };
        let mute_flag = if muted_now { "yes" } else { "no" };
        let loop_flag = if finite_playback { "no" } else { "inf" };
        let keep_open_flag = if finite_playback { "yes" } else { "no" };
        let vol = audio.volume.min(100);
        let effective = resolve_effective_fit_mode(display.fit_mode(), media_dims, output_dims);
        let (panscan, keepaspect, unscaled) = mpv_scale_params(effective);
        let align_x = display.clamped_align_x();
        let align_y = display.clamped_align_y();
        let video_zoom = display.clamped_zoom().log2();
        let bg_hex = display.sanitized_bg_hex();

        let mut mpv_opts = format!(
            "no-config load-scripts=no terminal=no input-terminal=no loop-file={loop_flag} keep-open={keep_open_flag} no-osc hwdec={hwdec} ao=pulse volume={vol} mute={mute_flag} background=color background-color={bg_hex} panscan={panscan:.1} keepaspect={keepaspect} video-unscaled={unscaled} video-align-x={align_x:.3} video-align-y={align_y:.3} video-zoom={video_zoom:.4}"
        );
        if (prefs.speed - 1.0).abs() > 0.01 && (0.25..=4.0).contains(&prefs.speed) {
            mpv_opts.push_str(&format!(" speed={:.2}", prefs.speed));
        }
        if let Some(sock) = ipc_socket
            && let Some(opt) = format_mpv_ipc_server_opt(sock)
        {
            mpv_opts.push(' ');
            mpv_opts.push_str(&opt);
        }

        vec![
            "-l".to_string(),
            "background".to_string(),
            "-o".to_string(),
            mpv_opts,
            output_name.unwrap_or("ALL").to_string(),
            video_path.to_string_lossy().into_owned(),
        ]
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
        Self::build_scene_engine_args_with_scaling(
            output_name,
            project_dir,
            assets_dir,
            prefs,
            audio,
            WallpaperFitMode::Cover,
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
        Self::build_scene_engine_args_full(
            output_name,
            project_dir,
            WallpaperKind::Scene,
            assets_dir,
            prefs,
            audio,
            effective_mode,
            muted_now,
            &[],
        )
    }

    /// Build complete verified `linux-wallpaperengine` CLI arguments using exact upstream syntax:
    /// - `--layer bottom` (default) preserves Wayland `wl_pointer` events on exposed desktop areas
    ///   for X-Ray and parallax; `--layer background` pairs with Niri's `place-within-backdrop`.
    /// - `--disable-particles` (valid upstream flag, never `--no-particles`).
    /// - `--set-property key=value` for per-scene overrides (`xray=1`, combo variants, sliders, color).
    /// - `--screen-root <out> --bg <project_dir> --scaling <fill|fit|stretch> --clamp border`.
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
        let mut args = vec![
            "--layer".to_string(),
            prefs.sanitized_layer().to_string(),
            "--fps".to_string(),
            prefs.fps.clamp(10, 240).to_string(),
            "--hwdec".to_string(),
            prefs.sanitized_hwdec().to_string(),
        ];
        if let Some(assets) = assets_dir
            && assets.is_dir()
        {
            args.push("--assets-dir".to_string());
            args.push(assets.to_string_lossy().into_owned());
        }
        if !prefs.auto_mute {
            args.push("--noautomute".to_string());
        }
        if !prefs.mouse {
            args.push("--disable-mouse".to_string());
        }
        if !prefs.parallax {
            args.push("--disable-parallax".to_string());
        }
        if !prefs.particles {
            args.push("--disable-particles".to_string());
        }
        if prefs.pause_fullscreen {
            args.push("--fullscreen-pause-only-active".to_string());
        } else {
            args.push("--no-fullscreen-pause".to_string());
        }
        let silent = muted_now || audio.volume == 0;
        if silent {
            args.push("--silent".to_string());
            args.push("--no-audio-processing".to_string());
        } else {
            args.push("--volume".to_string());
            args.push(audio.volume.min(100).to_string());
        }
        if kind == WallpaperKind::Web {
            args.push("--ozone-platform=wayland".to_string());
            args.push("--autoplay-policy=no-user-gesture-required".to_string());
            if silent {
                args.push("--mute-audio".to_string());
            }
        }
        for (prop_key, prop_val) in scene_props {
            let k = prop_key.trim();
            if !k.is_empty() && !k.contains('=') && !k.contains('\0') && !prop_val.contains('\0') {
                args.push("--set-property".to_string());
                args.push(format!("{k}={prop_val}"));
            }
        }
        if let Some(screen) = output_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(detect_first_connected_drm_output)
        {
            args.push("--screen-root".to_string());
            args.push(screen);
        }
        args.push("--bg".to_string());
        args.push(project_dir.to_string_lossy().into_owned());
        args.push("--scaling".to_string());
        args.push(effective_mode.as_lwe_scaling().to_string());
        args.push("--clamp".to_string());
        args.push("border".to_string());
        args
    }

    async fn stop_legacy_child_renderer(&mut self) {
        let Some(mut renderer) = self.active_renderer.take() else {
            return;
        };
        if renderer.sigstopped && renderer.pid > 1 {
            // Resume before SIGTERM so the process can run its shutdown handler cleanly.
            // SAFETY: Sending `SIGCONT` to our own child PID (`> 1`).
            unsafe {
                let _ = libc::kill(renderer.pid as i32, libc::SIGCONT);
            }
        }
        if renderer.pid > 1 {
            // SAFETY: Sending `SIGTERM` to our own child PID (`> 1`).
            unsafe {
                let _ = libc::kill(renderer.pid as i32, libc::SIGTERM);
            }
        }
        let waited =
            tokio::time::timeout(Duration::from_millis(600), renderer.child.wait()).await;
        if waited.is_err() {
            let _ = renderer.child.kill().await;
        }
        if let Some(sock) = renderer.mpv_ipc_socket {
            let _ = fs::remove_file(sock);
        }
        let _ = fs::remove_file(runtime_renderer_pid_path());
    }

    async fn shutdown_wallpaperd_daemon(&mut self, include_external_active: bool) {
        if let Some(task) = self.wallpaperd_sub_task.take() {
            task.abort();
        }
        if let Ok(mut slot) = self.wallpaperd_pending_eof.lock() {
            *slot = None;
        }
        let spawned_by_self = self.wallpaperd_spawned_by_self;
        let spawned_pid = self.wallpaperd_spawned_pid;
        let active = self.wallpaperd_active.take();
        let should_send_shutdown =
            spawned_by_self || (include_external_active && active.is_some());

        if should_send_shutdown {
            let client = self
                .wallpaperd_client()
                .with_timeout(Duration::from_millis(450));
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
                        // Never SIGSTOP `selandia-wallpaperd`; SIGTERM triggers clean teardown.
                        // SAFETY: `pid` is our own self-spawned `selandia-wallpaperd` process (`> 1`, != self).
                        unsafe {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                        let term_deadline = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < term_deadline && is_process_alive(pid) {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                    if !is_process_alive(pid) {
                        remove_stale_non_symlink_socket(&self.wallpaperd_socket);
                    }
                }
                let _ = fs::remove_file(runtime_renderer_pid_path());
            }
        }

        if spawned_by_self {
            self.wallpaperd_spawned_by_self = false;
            self.wallpaperd_spawned_pid = None;
        }
    }

    /// Terminate any active live wallpaper renderer (`selandia-wallpaperd`, `mpvpaper`, or
    /// `linux-wallpaperengine`) cleanly so a static backdrop or replacement renderer can take over.
    pub async fn stop_external_renderer(&mut self) {
        self.stop_legacy_child_renderer().await;
        self.shutdown_wallpaperd_daemon(true).await;
    }

    /// Graceful teardown intended for `selandia-shell` daemon exit: stops any managed legacy child
    /// renderer, aborts the `selandia-wallpaperd` event subscriber, and sends `Shutdown` to
    /// `selandia-wallpaperd` if this controller spawned it (leaving zero orphan sockets).
    pub async fn shutdown_on_exit(&mut self) {
        self.stop_legacy_child_renderer().await;
        self.shutdown_wallpaperd_daemon(false).await;
    }

    async fn ensure_wallpaperd_running(
        &mut self,
        target_layer: WallpaperdLayer,
        hwdec: &str,
        crossfade_ms: u64,
    ) -> Result<u32, WallpaperError> {
        let probe_client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_millis(350));
        if let Ok((pid, _ver)) = probe_client.ping().await {
            return Ok(pid);
        }

        let Some(bin) = self.resolve_wallpaperd_binary() else {
            return Err(WallpaperError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "selandia-wallpaperd binary not found in sibling dir or $PATH",
            )));
        };

        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--socket")
            .arg(&self.wallpaperd_socket)
            .arg("--layer")
            .arg(target_layer.as_str())
            .arg("--hwdec")
            .arg(hwdec)
            .arg("--crossfade-ms")
            .arg(crossfade_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid()` is async-signal-safe and detaches `selandia-wallpaperd` into its own
        // session so clean IPC `Shutdown` controls its lifecycle without terminal signal hazards.
        unsafe {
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
            .name("selandia-wallpaperd-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
                exited_flag.store(true, Ordering::SeqCst);
            });

        let deadline = Instant::now() + Duration::from_millis(2500);
        let ready_client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_millis(200));
        while Instant::now() < deadline {
            if let Ok((pid, _ver)) = ready_client.ping().await {
                self.wallpaperd_spawned_by_self = true;
                self.wallpaperd_spawned_pid = Some(pid);
                write_runtime_renderer_pid(pid);
                return Ok(pid);
            }
            if exited_early.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        if !exited_early.load(Ordering::SeqCst) && spawned_pid > 1 {
            // SAFETY: Terminate unresponsive self-spawned `selandia-wallpaperd` cleanly.
            unsafe {
                let _ = libc::kill(spawned_pid as i32, libc::SIGTERM);
            }
        }
        Err(WallpaperError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "selandia-wallpaperd did not answer Ping at {}",
                self.wallpaperd_socket.display()
            ),
        )))
    }

    async fn ensure_wallpaperd_subscriber(&mut self) {
        if self
            .wallpaperd_sub_task
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let client = self
            .wallpaperd_client()
            .with_timeout(Duration::from_secs(2));
        let Ok(mut subscriber) = client.subscribe().await else {
            return;
        };

        let pending_eof = Arc::clone(&self.wallpaperd_pending_eof);
        let eof_notify = Arc::clone(&self.wallpaperd_eof_notify);
        let recent_events = Arc::clone(&self.wallpaperd_recent_events);

        self.wallpaperd_sub_task = Some(tokio::spawn(async move {
            while let Ok(Some(event)) = subscriber.next_event().await {
                let is_shutdown = matches!(event, WallpaperdEvent::ShuttingDown);
                if let WallpaperdEvent::VideoEof { ref path, .. } = event {
                    if let Ok(mut slot) = pending_eof.lock() {
                        *slot = Some(path.clone());
                    }
                    eof_notify.notify_one();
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

    async fn apply_video_via_wallpaperd(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Result<WallpaperRenderAction, WallpaperError> {
        let target_layer = to_wallpaperd_layer(&self.state.engine);
        let hwdec = {
            let raw = self.state.engine.hwdec.trim();
            if raw.is_empty() {
                "vaapi".to_string()
            } else {
                self.state.engine.sanitized_hwdec().to_string()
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
            .ensure_wallpaperd_running(target_layer, &hwdec, crossfade_ms)
            .await?;

        // Subscribe BEFORE `Load` so zero fast `VideoEof` or `MediaLoaded` events can race past.
        self.ensure_wallpaperd_subscriber().await;
        if let Ok(mut slot) = self.wallpaperd_pending_eof.lock() {
            *slot = None;
        }

        let target_output = normalize_output_target(output_name);
        let target_paused = self.state.manual_paused || !self.state.auto_pause_reasons.is_empty();
        self.state.paused = target_paused;
        let finite_playback = self.state.playlist.is_finite_playback();
        let speed = if self.state.engine.speed.is_finite() {
            self.state.engine.speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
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
            volume: Some(self.state.audio.volume.min(100)),
            muted: Some(self.effective_muted),
            speed: Some(speed),
            hwdec: Some(hwdec),
            crossfade_ms: Some(crossfade_ms),
            layer: Some(target_layer),
            fallback_image: preview.as_ref().map(|p| p.to_string_lossy().into_owned()),
        };

        self.wallpaperd_client()
            .load(load_req)
            .await
            .map_err(|err| {
                WallpaperError::Io(std::io::Error::other(format!(
                    "selandia-wallpaperd Load failed: {err}"
                )))
            })?;

        // Tear down any legacy `mpvpaper`/`linux-wallpaperengine` child AFTER `Load` succeeds.
        self.stop_legacy_child_renderer().await;

        self.wallpaperd_active = Some(ActiveWallpaperdState {
            pid,
            item_key: item.canonical_key.clone(),
            video_path: item.media_path.clone(),
            output_name: target_output,
            effective_mode,
            layer: target_layer,
            backdrop_fallback: preview.clone(),
            last_eof_advance_attempt: None,
            paused: target_paused,
        });
        self.state.selection = Some(WallpaperSelectionEntry {
            path: item.canonical_key.clone(),
            mode: "live".to_string(),
            fallback: preview
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        });
        let _ = self.save_state();

        Ok(WallpaperRenderAction::NativeWallpaperd {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Activate `item` (delegating static images to GTK4 crossfade, live videos primarily to
    /// `selandia-wallpaperd` with automatic `mpvpaper` fallback, and Steam Workshop scenes cleanly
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
                self.stop_external_renderer().await;
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.media_path.to_string_lossy().into_owned(),
                    mode: "preview".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();
                Ok(WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: item.media_path.clone(),
                })
            }
            WallpaperKind::Video => {
                let wallpaperd_alive = self
                    .wallpaperd_client()
                    .with_timeout(Duration::from_millis(200))
                    .ping()
                    .await
                    .is_ok();
                let has_wallpaperd =
                    wallpaperd_alive || self.resolve_wallpaperd_binary().is_some();

                if has_wallpaperd {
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
                            &effective_display,
                            preview.clone(),
                        )
                        .await
                    {
                        Ok(action) => return Ok(action),
                        Err(err) => {
                            tracing::warn!(
                                ?err,
                                "selandia-wallpaperd failed; attempting automatic mpvpaper fallback"
                            );
                        }
                    }
                }

                // Automatic fallback to legacy `mpvpaper` ONLY when `selandia-wallpaperd` is absent/unavailable.
                if !command_in_path("mpvpaper") {
                    self.stop_external_renderer().await;
                    self.state.selection = Some(WallpaperSelectionEntry {
                        path: item.canonical_key.clone(),
                        mode: "preview".to_string(),
                        fallback: preview
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned()),
                    });
                    let _ = self.save_state();
                    return Ok(WallpaperRenderAction::FallbackPreview {
                        preview_path: preview,
                        missing_backend: "selandia-wallpaperd".to_string(),
                        status_zh: "未找到 selandia-wallpaperd 或 mpvpaper，已自动回退至高清静态预览图"
                            .to_string(),
                        status_en: "Neither selandia-wallpaperd nor mpvpaper is available; displaying static preview backdrop"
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
                        &effective_display,
                        preview.clone(),
                    )
                    .await
                {
                    return Ok(action);
                }

                // Workshop preview.jpg is often square-cropped; probe real video dimensions via mpv IPC for `Auto`.
                let initial_video_dims = if item.source == WallpaperSource::Local {
                    item.dimensions
                } else {
                    None
                };
                let effective_mode = resolve_effective_fit_mode(
                    effective_display.fit_mode(),
                    initial_video_dims,
                    output_dims,
                );
                let ipc_sock = runtime_mpv_socket_path();
                let _ = fs::remove_file(&ipc_sock);
                let finite_playback = self.state.playlist.is_finite_playback();
                let args = Self::build_mpvpaper_args_with_playback(
                    output_name,
                    &item.media_path,
                    &self.state.engine,
                    &self.state.audio,
                    &effective_display,
                    initial_video_dims,
                    output_dims,
                    self.effective_muted,
                    Some(&ipc_sock),
                    finite_playback,
                );
                // Spawn replacement BEFORE stopping the active renderer so a spawn failure never blanks the desktop.
                let child = Command::new("mpvpaper")
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()?;
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);

                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::Mpvpaper,
                    child,
                    pid,
                    item_key: item.canonical_key.clone(),
                    scene_kind: WallpaperKind::Video,
                    scene_args_fingerprint: Vec::new(),
                    media_dims: initial_video_dims,
                    effective_mode,
                    auto_probed_via_ipc: false,
                    output_name: output_name.map(ToOwned::to_owned),
                    project_dir: None,
                    assets_dir: None,
                    mpv_ipc_socket: Some(ipc_sock),
                    backdrop_fallback: preview.clone(),
                    spawned_at: Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.canonical_key.clone(),
                    mode: "live".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();

                Ok(WallpaperRenderAction::ExternalMpvpaper {
                    pid,
                    video_path: item.media_path.clone(),
                    backdrop_fallback: preview,
                })
            }
            WallpaperKind::Scene | WallpaperKind::Web => {
                if !command_in_path("linux-wallpaperengine") {
                    self.stop_external_renderer().await;
                    self.state.selection = Some(WallpaperSelectionEntry {
                        path: item.canonical_key.clone(),
                        mode: "preview".to_string(),
                        fallback: preview
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned()),
                    });
                    let _ = self.save_state();
                    if let Some(preview_img) = preview.filter(|p| p.is_file()) {
                        return Ok(WallpaperRenderAction::NativeGtkCrossfade {
                            image_path: preview_img,
                        });
                    }
                    return Ok(WallpaperRenderAction::FallbackPreview {
                        preview_path: None,
                        missing_backend: String::new(),
                        status_zh: "工坊场景壁纸未包含静态预览图，已回退默认背景".to_string(),
                        status_en: "Workshop scene wallpaper has no static preview image"
                            .to_string(),
                        install_hint_command: String::new(),
                    });
                }

                let project_dir = item
                    .project_dir
                    .clone()
                    .unwrap_or_else(|| item.media_path.clone());
                if !project_dir.exists() {
                    return Err(WallpaperError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!(
                            "scene wallpaper directory not found: {}",
                            project_dir.display()
                        ),
                    )));
                }
                let resolved_assets = assets_dir.map(Path::to_path_buf).or_else(|| {
                    self.state
                        .assets
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                });
                // Workshop Scene/Web `preview.jpg` is almost always a square thumbnail (e.g. 512x512 /
                // 1024x1024) even for widescreen 3D scenes; only auto-fit as `Contain` when tags explicitly
                // indicate portrait/mobile framing, otherwise fill (`Cover`). Explicit user overrides always win.
                let scene_aspect_dims = if item.source == WallpaperSource::SteamWorkshop {
                    let tags_lower = item.tags.join(" ").to_ascii_lowercase();
                    if tags_lower.contains("portrait") || tags_lower.contains("mobile") {
                        Some((1080, 1920))
                    } else {
                        output_dims.or(Some((1920, 1080)))
                    }
                } else {
                    item.dimensions
                };
                let effective_mode = resolve_effective_fit_mode(
                    effective_display.fit_mode(),
                    scene_aspect_dims,
                    output_dims,
                );
                let resolved_output = output_name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(detect_first_connected_drm_output);
                let scene_props = self.state.scene_properties_for(&item.canonical_key);
                let args = Self::build_scene_engine_args_full(
                    resolved_output.as_deref(),
                    &project_dir,
                    item.kind,
                    resolved_assets.as_deref(),
                    &self.state.engine,
                    &self.state.audio,
                    effective_mode,
                    self.effective_muted,
                    &scene_props,
                );
                // Spawn replacement BEFORE stopping active renderer so failed spawns leave the desktop intact.
                let child = spawn_scene_engine_process(&args, item.kind)?;
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);

                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::LinuxWallpaperEngine,
                    child,
                    pid,
                    item_key: item.canonical_key.clone(),
                    scene_kind: item.kind,
                    scene_args_fingerprint: args,
                    media_dims: scene_aspect_dims,
                    effective_mode,
                    auto_probed_via_ipc: true,
                    output_name: resolved_output,
                    project_dir: Some(project_dir.clone()),
                    assets_dir: resolved_assets,
                    mpv_ipc_socket: None,
                    backdrop_fallback: preview.clone(),
                    spawned_at: Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                self.state.selection = Some(WallpaperSelectionEntry {
                    path: item.canonical_key.clone(),
                    mode: "live".to_string(),
                    fallback: preview
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                });
                let _ = self.save_state();

                Ok(WallpaperRenderAction::ExternalSceneEngine {
                    pid,
                    project_dir,
                    backdrop_fallback: preview,
                })
            }
        }
    }

    /// Hot-swap a new video onto an already-running `mpvpaper` instance on the same output via
    /// JSON IPC (`loadfile ... replace` + live `set_property` updates), avoiding GPU teardown/flash.
    /// Returns `None` if no matching live renderer exists or any IPC call fails so caller falls back
    /// cleanly to spawning a replacement `mpvpaper`.
    async fn try_hotswap_mpvpaper_video(
        &mut self,
        item: &WallpaperItem,
        output_name: Option<&str>,
        output_dims: Option<(u32, u32)>,
        effective_display: &WallpaperDisplayPrefs,
        preview: Option<PathBuf>,
    ) -> Option<WallpaperRenderAction> {
        let sock = {
            let r = self.active_renderer.as_mut()?;
            if r.kind != ActiveExternalKind::Mpvpaper
                || r.sigstopped
                || r.output_name.as_deref() != output_name
                || r.child.try_wait().ok().flatten().is_some()
            {
                return None;
            }
            let sock = r.mpv_ipc_socket.as_ref()?;
            if !sock.exists() {
                return None;
            }
            sock.clone()
        };

        let loadfile_cmd = serde_json::json!({
            "command": [
                "loadfile",
                item.media_path.to_string_lossy().as_ref(),
                "replace",
            ]
        })
        .to_string();
        if !send_mpv_ipc_command(&sock, &loadfile_cmd)
            .await
            .unwrap_or(false)
        {
            return None;
        }

        let initial_video_dims = if item.source == WallpaperSource::Local {
            item.dimensions
        } else {
            None
        };
        let finite_playback = self.state.playlist.is_finite_playback();
        let (props_ok, effective_mode) = send_mpv_display_properties(
            &sock,
            effective_display,
            initial_video_dims,
            output_dims,
            finite_playback,
        )
        .await;
        if !props_ok {
            return None;
        }

        if !send_mpv_audio_and_speed_properties(
            &sock,
            self.state.audio.volume,
            self.effective_muted,
            self.state.engine.speed,
        )
        .await
        {
            return None;
        }
        let target_paused = self.state.paused;
        let pause_cmd = format!(r#"{{"command":["set_property","pause",{target_paused}]}}"#);
        if !send_mpv_ipc_command(&sock, &pause_cmd)
            .await
            .unwrap_or(false)
        {
            return None;
        }

        let pid = {
            let r = self.active_renderer.as_mut()?;
            r.item_key = item.canonical_key.clone();
            r.media_dims = initial_video_dims;
            r.effective_mode = effective_mode;
            r.auto_probed_via_ipc = false;
            r.backdrop_fallback = preview.clone();
            r.spawned_at = Instant::now();
            r.last_eof_advance_attempt = None;
            r.paused_via_ipc = target_paused;
            r.pid
        };
        self.state.selection = Some(WallpaperSelectionEntry {
            path: item.canonical_key.clone(),
            mode: "live".to_string(),
            fallback: preview
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        });
        let _ = self.save_state();

        Some(WallpaperRenderAction::ExternalMpvpaper {
            pid,
            video_path: item.media_path.clone(),
            backdrop_fallback: preview,
        })
    }

    /// Push updated display scaling, alignment, zoom, background color, audio, speed, layer,
    /// finite-playback mode, and scene overrides to the live renderer (`selandia-wallpaperd`
    /// updates instantaneously over NDJSON IPC; `mpvpaper` updates via JSON IPC;
    /// `linux-wallpaperengine` restarts whenever its effective CLI arguments change).
    pub async fn apply_display_live(&mut self, output_dims: Option<(u32, u32)>) -> bool {
        if let Some((item_key, output_name)) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| (w.item_key.clone(), w.output_name.clone()))
        {
            let display = self
                .state
                .effective_display_for_output(Some(&item_key), output_name.as_deref());
            let finite_playback = self.state.playlist.is_finite_playback();
            let effective_mute = self.state.audio.muted
                || (self.state.engine.auto_mute && self.smart_auto_muted);
            self.effective_muted = effective_mute;
            let speed = if self.state.engine.speed.is_finite() {
                self.state.engine.speed.clamp(0.25, 4.0)
            } else {
                1.0
            };
            let target_layer = to_wallpaperd_layer(&self.state.engine);
            let client = self.wallpaperd_client();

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
                    Some(self.state.audio.volume.min(100)),
                    output_name.clone(),
                )
                .await
                .is_ok();
            let speed_ok = client
                .set_speed(speed, output_name.clone())
                .await
                .is_ok();
            let layer_ok = client
                .set_layer(target_layer, output_name)
                .await
                .is_ok();

            let ok = fit_ok && audio_ok && speed_ok && layer_ok;
            if ok && let Some(ref mut wd) = self.wallpaperd_active {
                wd.effective_mode =
                    resolve_effective_fit_mode(display.fit_mode(), None, output_dims);
                wd.layer = target_layer;
                wd.last_eof_advance_attempt = None;
                if !finite_playback
                    && let Ok(mut slot) = self.wallpaperd_pending_eof.lock()
                {
                    *slot = None;
                }
            }
            return ok;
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
                let mut dims = cached_dims;
                if dims.is_none()
                    && let Some(probed) = query_mpv_video_dimensions(&sock).await
                {
                    dims = Some(probed);
                }
                let finite_playback = self.state.playlist.is_finite_playback();
                let (display_ok, effective) = send_mpv_display_properties(
                    &sock,
                    &display,
                    dims,
                    output_dims,
                    finite_playback,
                )
                .await;
                let effective_mute = self.state.audio.muted
                    || (self.state.engine.auto_mute && self.smart_auto_muted);
                self.effective_muted = effective_mute;
                let audio_ok = send_mpv_audio_and_speed_properties(
                    &sock,
                    self.state.audio.volume,
                    effective_mute,
                    self.state.engine.speed,
                )
                .await;
                let ok = display_ok && audio_ok;
                // If user switched back to looping while video was parked at EOF, resume cleanly.
                if ok
                    && !finite_playback
                    && !self.state.paused
                    && query_mpv_ipc_property_bool(&sock, "eof-reached").await == Some(true)
                {
                    let _ =
                        send_mpv_ipc_command(&sock, r#"{"command":["seek",0,"absolute"]}"#).await;
                    let _ =
                        send_mpv_ipc_command(&sock, r#"{"command":["set_property","pause",false]}"#)
                            .await;
                }
                if ok && let Some(ref mut r) = self.active_renderer {
                    r.media_dims = dims;
                    r.effective_mode = effective;
                    r.last_eof_advance_attempt = None;
                    if dims.is_some() {
                        r.auto_probed_via_ipc = true;
                    }
                }
                ok
            }
            ActiveExternalKind::LinuxWallpaperEngine => {
                let effective =
                    resolve_effective_fit_mode(display.fit_mode(), cached_dims, output_dims);
                let Some((out_name, proj_dir, assets_dir, fallback, scene_kind, old_args)) =
                    self.active_renderer.as_ref().and_then(|r| {
                        Some((
                            r.output_name.clone(),
                            r.project_dir.clone()?,
                            r.assets_dir.clone(),
                            r.backdrop_fallback.clone(),
                            r.scene_kind,
                            r.scene_args_fingerprint.clone(),
                        ))
                    })
                else {
                    return false;
                };
                let scene_props = self.state.scene_properties_for(&item_key);
                let args = Self::build_scene_engine_args_full(
                    out_name.as_deref(),
                    &proj_dir,
                    scene_kind,
                    assets_dir.as_deref(),
                    &self.state.engine,
                    &self.state.audio,
                    effective,
                    self.effective_muted,
                    &scene_props,
                );
                if args == old_args {
                    return true;
                }
                if !command_in_path("linux-wallpaperengine") || !proj_dir.exists() {
                    return false;
                }
                // Spawn replacement BEFORE stopping active renderer so failed respawn preserves active wallpaper.
                let Ok(child) = spawn_scene_engine_process(&args, scene_kind) else {
                    return false;
                };
                self.stop_external_renderer().await;
                let pid = child.id().unwrap_or(0);
                write_runtime_renderer_pid(pid);
                self.active_renderer = Some(ManagedExternalRenderer {
                    kind: ActiveExternalKind::LinuxWallpaperEngine,
                    child,
                    pid,
                    item_key,
                    scene_kind,
                    scene_args_fingerprint: args,
                    media_dims: cached_dims,
                    effective_mode: effective,
                    auto_probed_via_ipc: true,
                    output_name: out_name,
                    project_dir: Some(proj_dir),
                    assets_dir,
                    mpv_ipc_socket: None,
                    backdrop_fallback: fallback,
                    spawned_at: Instant::now(),
                    last_eof_advance_attempt: None,
                    paused_via_ipc: false,
                    sigstopped: false,
                });
                true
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

    /// Toggle or explicitly set manual wallpaper pause (uses native `SetPaused` on `selandia-wallpaperd`).
    pub async fn set_manual_paused(&mut self, manual_paused: bool) -> WallpaperPauseState {
        self.state.manual_paused = manual_paused;
        self.apply_effective_pause_state().await
    }

    /// Update screen-lock pause state (`"lock"` reason) so `selandia-wallpaperd` immediately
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

        // Native `selandia-wallpaperd` zero-CPU/GPU freeze via `SetPaused` (NEVER `SIGSTOP`!).
        if let Some((was_paused, output_name)) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| (w.paused, w.output_name.clone()))
            && was_paused != should_pause
        {
            let client = self
                .wallpaperd_client()
                .with_timeout(Duration::from_millis(600));
            if client.set_paused(should_pause, output_name).await.is_ok() {
                if let Some(ref mut wd) = self.wallpaperd_active {
                    wd.paused = should_pause;
                }
                if !should_pause
                    && self
                        .wallpaperd_pending_eof
                        .lock()
                        .is_ok_and(|slot| slot.is_some())
                {
                    self.wallpaperd_eof_notify.notify_one();
                }
            }
        }

        if let Some(ref mut renderer) = self.active_renderer
            && renderer.pid > 1
        {
            // Give a freshly spawned renderer a brief grace window to decode & present its first
            // Wayland frame and bind its IPC socket before applying an automatic occlusion pause.
            let within_boot_grace = !self.state.manual_paused
                && renderer.spawned_at.elapsed() < Duration::from_millis(1200);
            match renderer.kind {
                ActiveExternalKind::Mpvpaper => {
                    if should_pause && !within_boot_grace {
                        if !renderer.paused_via_ipc
                            && let Some(ref sock) = renderer.mpv_ipc_socket
                            && send_mpv_ipc_command(
                                sock,
                                r#"{"command":["set_property","pause",true]}"#,
                            )
                            .await
                            .unwrap_or(false)
                        {
                            renderer.paused_via_ipc = true;
                        }
                    } else if !should_pause
                        && renderer.paused_via_ipc
                        && let Some(ref sock) = renderer.mpv_ipc_socket
                        && send_mpv_ipc_command(
                            sock,
                            r#"{"command":["set_property","pause",false]}"#,
                        )
                        .await
                        .unwrap_or(false)
                    {
                        renderer.paused_via_ipc = false;
                    }
                }
                ActiveExternalKind::LinuxWallpaperEngine => {
                    // `linux-wallpaperengine` handles fullscreen occlusion pause natively via
                    // `--fullscreen-pause-only-active` inside its own Wayland loop. Never send
                    // automatic `SIGSTOP` (which leaves its Wayland EGL client frozen in `Tl`
                    // state and unresponsive to configure/frame callbacks). Only use `SIGSTOP`
                    // when the user explicitly activates `manual_paused`.
                    if self.state.manual_paused {
                        if !renderer.sigstopped {
                            // SAFETY: `renderer.pid` is our live child renderer PID (`> 1`).
                            let rc = unsafe { libc::kill(renderer.pid as i32, libc::SIGSTOP) };
                            if rc == 0 {
                                renderer.sigstopped = true;
                            }
                        }
                    } else if renderer.sigstopped {
                        // SAFETY: `renderer.pid` is our live child renderer PID (`> 1`).
                        let rc = unsafe { libc::kill(renderer.pid as i32, libc::SIGCONT) };
                        if rc == 0 {
                            renderer.sigstopped = false;
                        }
                    }
                }
            }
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

        // 1. Update native `selandia-wallpaperd` audio mute over NDJSON IPC
        if let Some(output_name) = self
            .wallpaperd_active
            .as_ref()
            .map(|w| w.output_name.clone())
        {
            let client = self
                .wallpaperd_client()
                .with_timeout(Duration::from_millis(600));
            let _ = client
                .set_audio(
                    Some(mute_now),
                    Some(self.state.audio.volume.min(100)),
                    output_name,
                )
                .await;
        }

        // 2. Update mpv IPC mute state if legacy `mpvpaper` is running and not SIGSTOPped
        if let Some(ref renderer) = self.active_renderer
            && renderer.kind == ActiveExternalKind::Mpvpaper
            && !renderer.sigstopped
            && let Some(ref sock) = renderer.mpv_ipc_socket
        {
            let cmd = if mute_now {
                r#"{"command":["set_property","mute",true]}"#
            } else {
                r#"{"command":["set_property","mute",false]}"#
            };
            let _ = send_mpv_ipc_command(sock, cmd).await;
        }

        // 3. Sync PipeWire `SinkInput` mute on any wallpaper audio stream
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
    /// In `PlaylistTrigger::Finished` mode, actively playing video wallpapers (`mpvpaper` / `selandia-wallpaperd`)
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

fn is_process_alive(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` performs a side-effect-free existence check.
    let rc = unsafe { libc::kill(pid as i32, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn remove_stale_non_symlink_socket(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
    {
        let _ = fs::remove_file(path);
    }
}

fn format_mpv_ipc_server_opt(sock: &Path) -> Option<String> {
    let raw = sock.to_str()?;
    if raw.is_empty() || raw.bytes().any(|b| matches!(b, b'\n' | b'\r' | 0)) {
        return None;
    }
    if raw
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'\\'))
    {
        let escaped = raw.replace('\\', "\\\\").replace('"', "\\\"");
        Some(format!("input-ipc-server=\"{escaped}\""))
    } else {
        Some(format!("input-ipc-server={raw}"))
    }
}

fn secure_runtime_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return dir;
    }
    // SAFETY: `geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    let candidate = env::temp_dir().join(format!("selandia-runtime-{euid}"));
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if !meta.file_type().is_symlink()
            && meta.is_dir()
            && meta.uid() == euid
            && (meta.permissions().mode() & 0o077) == 0
        {
            return candidate;
        }
    } else if fs::DirBuilder::new().mode(0o700).create(&candidate).is_ok() {
        return candidate;
    }
    let fallback = env::temp_dir().join(format!("selandia-runtime-{euid}-{}", std::process::id()));
    let _ = fs::DirBuilder::new().mode(0o700).create(&fallback);
    fallback
}

fn runtime_mpv_socket_path() -> PathBuf {
    static SOCK_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SOCK_SEQ.fetch_add(1, Ordering::Relaxed);
    secure_runtime_dir().join(format!(
        "selandia-mpvpaper-{}-{seq}.sock",
        std::process::id()
    ))
}

fn runtime_renderer_pid_path() -> PathBuf {
    secure_runtime_dir().join("selandia-wallpaper-renderer.pid")
}

fn runtime_scene_engine_log_path() -> PathBuf {
    secure_runtime_dir().join("selandia-wallpaper-engine.log")
}

/// Probe `/sys/class/drm/card*-*/status` for the first connected output connector name
/// (e.g. `eDP-1`, `DP-1`, `HDMI-A-1`) so `linux-wallpaperengine` never falls back to a hardcoded connector.
fn first_connected_drm_output_in(drm_dir: &Path) -> Option<String> {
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

fn detect_first_connected_drm_output() -> Option<String> {
    first_connected_drm_output_in(Path::new("/sys/class/drm"))
}

/// Spawn `linux-wallpaperengine` with PulseAudio SDL driver (avoids blocking ALSA probing),
/// Arch CEF `LD_PRELOAD` ordering for `Web` wallpapers, and truncated diagnostic stderr log.
fn spawn_scene_engine_process(args: &[String], kind: WallpaperKind) -> std::io::Result<Child> {
    let mut cmd = Command::new("linux-wallpaperengine");
    cmd.args(args)
        .env("SDL_AUDIODRIVER", "pulseaudio")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);

    if kind == WallpaperKind::Web {
        const CEF_LIB: &str = "/opt/linux-wallpaperengine/libcef.so";
        if Path::new(CEF_LIB).is_file() {
            let existing = env::var("LD_PRELOAD").unwrap_or_default();
            let already_present = existing
                .split([':', ' ', '\t'])
                .any(|entry| entry == CEF_LIB);
            let next_preload = if already_present {
                existing
            } else if existing.trim().is_empty() {
                CEF_LIB.to_string()
            } else {
                format!("{CEF_LIB} {existing}")
            };
            cmd.env("LD_PRELOAD", next_preload);
        }
    }

    let log_path = runtime_scene_engine_log_path();
    let stderr_io = match fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&log_path)
    {
        Ok(file) => Stdio::from(file),
        Err(_) => Stdio::null(),
    };
    cmd.stderr(stderr_io);
    cmd.spawn()
}

fn write_runtime_renderer_pid(pid: u32) {
    if pid > 1 {
        let _ = atomic_write_private(&runtime_renderer_pid_path(), format!("{pid}\n").as_bytes());
    }
}

fn mpv_scale_params(mode: WallpaperFitMode) -> (f64, &'static str, &'static str) {
    match mode {
        WallpaperFitMode::Cover => (1.0, "yes", "no"),
        WallpaperFitMode::Contain | WallpaperFitMode::Auto => (0.0, "yes", "no"),
        WallpaperFitMode::Stretch => (0.0, "no", "no"),
        WallpaperFitMode::Center => (0.0, "yes", "downscale-big"),
    }
}

async fn send_mpv_display_properties(
    sock: &Path,
    display: &WallpaperDisplayPrefs,
    dims: Option<(u32, u32)>,
    output_dims: Option<(u32, u32)>,
    finite_playback: bool,
) -> (bool, WallpaperFitMode) {
    let effective = resolve_effective_fit_mode(display.fit_mode(), dims, output_dims);
    let (panscan, keepaspect, unscaled) = mpv_scale_params(effective);
    let align_x = display.clamped_align_x();
    let align_y = display.clamped_align_y();
    let video_zoom = display.clamped_zoom().log2();
    let bg_hex = display.sanitized_bg_hex();
    let keepaspect_bool = keepaspect == "yes";
    let loop_flag = if finite_playback { "no" } else { "inf" };
    let cmds = [
        r#"{"command":["set_property","background","color"]}"#.to_string(),
        format!(r#"{{"command":["set_property","background-color","{bg_hex}"]}}"#),
        format!(r#"{{"command":["set_property","panscan",{panscan:.3}]}}"#),
        format!(r#"{{"command":["set_property","keepaspect",{keepaspect_bool}]}}"#),
        format!(r#"{{"command":["set_property","video-unscaled","{unscaled}"]}}"#),
        format!(r#"{{"command":["set_property","video-align-x",{align_x:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-align-y",{align_y:.3}]}}"#),
        format!(r#"{{"command":["set_property","video-zoom",{video_zoom:.4}]}}"#),
        format!(r#"{{"command":["set_property","loop-file","{loop_flag}"]}}"#),
        format!(r#"{{"command":["set_property","keep-open",{finite_playback}]}}"#),
    ];
    for cmd in &cmds {
        if !send_mpv_ipc_command(sock, cmd).await.unwrap_or(false) {
            return (false, effective);
        }
    }
    (true, effective)
}

async fn send_mpv_audio_and_speed_properties(
    sock: &Path,
    volume: u8,
    mute: bool,
    speed: f64,
) -> bool {
    let vol = volume.min(100);
    let clamped_speed = if speed.is_finite() {
        speed.clamp(0.25, 4.0)
    } else {
        1.0
    };
    for cmd in [
        format!(r#"{{"command":["set_property","volume",{vol}]}}"#),
        format!(r#"{{"command":["set_property","mute",{mute}]}}"#),
        format!(r#"{{"command":["set_property","speed",{clamped_speed:.2}]}}"#),
    ] {
        if !send_mpv_ipc_command(sock, &cmd).await.unwrap_or(false) {
            return false;
        }
    }
    true
}

async fn connect_mpv_ipc_stream(socket_path: &Path) -> Option<UnixStream> {
    let deadline = Instant::now() + Duration::from_millis(120);
    loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return None;
        }
        match tokio::time::timeout(remaining, UnixStream::connect(socket_path)).await {
            Ok(Ok(stream)) => return Some(stream),
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::WouldBlock
                ) =>
            {
                let nap = remaining.min(Duration::from_millis(12));
                if nap.is_zero() {
                    return None;
                }
                tokio::time::sleep(nap).await;
            }
            _ => return None,
        }
    }
}

async fn send_mpv_ipc_command(socket_path: &Path, json_line: &str) -> std::io::Result<bool> {
    let Some(mut stream) = connect_mpv_ipc_stream(socket_path).await else {
        return Ok(false);
    };
    let mut payload = Vec::with_capacity(json_line.len() + 1);
    payload.extend_from_slice(json_line.as_bytes());
    payload.push(b'\n');
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(true)
}

async fn query_mpv_video_dimensions(socket_path: &Path) -> Option<(u32, u32)> {
    let w = query_mpv_ipc_property_u32(socket_path, "width").await?;
    let h = query_mpv_ipc_property_u32(socket_path, "height").await?;
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

async fn query_mpv_ipc_property_u32(socket_path: &Path, prop: &str) -> Option<u32> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    let n = val
        .as_u64()
        .or_else(|| val.as_f64().map(|f| f.round() as u64))?;
    u32::try_from(n).ok().filter(|&x| x > 0)
}

async fn query_mpv_ipc_property_bool(socket_path: &Path, prop: &str) -> Option<bool> {
    let val = query_mpv_ipc_property_value(socket_path, prop).await?;
    val.as_bool()
}

async fn query_mpv_ipc_property_value(socket_path: &Path, prop: &str) -> Option<Value> {
    let stream = connect_mpv_ipc_stream(socket_path).await?;
    let (reader, mut writer) = stream.into_split();
    let req = format!(r#"{{"command":["get_property","{prop}"]}}"#);
    let mut payload = req.into_bytes();
    payload.push(b'\n');
    writer.write_all(&payload).await.ok()?;
    writer.flush().await.ok()?;

    let mut lines = BufReader::new(reader).lines();
    for _ in 0..8 {
        let line = tokio::time::timeout(Duration::from_millis(90), lines.next_line())
            .await
            .ok()?
            .ok()??;
        let val: Value = serde_json::from_str(&line).ok()?;
        if val.get("error").and_then(Value::as_str) == Some("success") {
            return val.get("data").cloned();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::audio::SinkInputInfo;

    use super::super::scanner::{
        AspectCategory, WallpaperResolution, WallpaperToolchain,
    };
    use super::super::state::WallpaperPlaylistEntry;
    use super::*;

    #[test]
    fn mpvpaper_and_scene_engine_args_and_gaming_pause_work() {
        let args = WallpaperBackendController::build_mpvpaper_args(
            Some("DP-6"),
            Path::new("/wallpapers/nyx.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            None,
        );
        assert_eq!(args[0], "-l");
        assert_eq!(args[1], "background");
        assert_eq!(args[2], "-o");
        assert!(args[3].contains("no-config"));
        assert!(args[3].contains("loop-file=inf"));
        assert!(args[3].contains("hwdec=auto"));
        assert!(args[3].contains("background=color"));
        assert!(args[3].contains("background-color=#0b0f14"));
        assert!(args[3].contains("panscan=1.0"));
        assert!(args[3].contains("video-align-x=0.000"));
        assert!(args[3].contains("video-align-y=0.000"));
        assert_eq!(args[4], "DP-6");
        assert_eq!(args[5], "/wallpapers/nyx.mp4");

        let mut custom_prefs = WallpaperEnginePrefs::default();
        assert_eq!(custom_prefs.sanitized_layer(), "bottom");
        custom_prefs.particles = false;
        custom_prefs.mouse = true;
        custom_prefs.auto_mute = false;
        let lwe_props = vec![
            ("newproperty2".to_string(), "A1".to_string()),
            ("xray".to_string(), "1".to_string()),
        ];
        let lwe_args = WallpaperBackendController::build_scene_engine_args_full(
            Some("DP-6"),
            Path::new("/wp/3093693276"),
            WallpaperKind::Scene,
            None,
            &custom_prefs,
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Center,
            false,
            &lwe_props,
        );
        assert_eq!(lwe_args[0], "--layer");
        assert_eq!(lwe_args[1], "bottom");
        assert!(lwe_args.contains(&"--hwdec".to_string()));
        assert!(lwe_args.contains(&"--noautomute".to_string()));
        assert!(lwe_args.contains(&"--disable-particles".to_string()));
        assert!(!lwe_args.contains(&"--no-particles".to_string()));
        assert!(lwe_args.contains(&"--fullscreen-pause-only-active".to_string()));
        assert!(lwe_args.windows(2).any(|w| w == ["--set-property", "xray=1"]));
        assert!(
            lwe_args
                .windows(2)
                .any(|w| w == ["--set-property", "newproperty2=A1"])
        );
        assert!(
            lwe_args
                .windows(4)
                .any(|w| w == ["--screen-root", "DP-6", "--bg", "/wp/3093693276"])
        );
        assert!(
            lwe_args
                .windows(4)
                .any(|w| w == ["--scaling", "fit", "--clamp", "border"])
        );

        custom_prefs.layer = "background".to_string();
        let web_args = WallpaperBackendController::build_scene_engine_args_full(
            Some("DP-6"),
            Path::new("/wp/web1"),
            WallpaperKind::Web,
            None,
            &custom_prefs,
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Cover,
            true,
            &[],
        );
        assert!(web_args.windows(2).any(|w| w == ["--layer", "background"]));
        assert!(web_args.contains(&"--silent".to_string()));
        assert!(web_args.contains(&"--no-audio-processing".to_string()));
        assert!(web_args.contains(&"--ozone-platform=wayland".to_string()));
        assert!(web_args.contains(&"--mute-audio".to_string()));

        // Visible desktop in Gaming mode must NEVER freeze dynamic wallpaper
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut ctrl = WallpaperBackendController::new(
            env::temp_dir().join("unused-wp.json"),
            WallpaperStateFile::default(),
        );
        let unoccluded = rt.block_on(ctrl.sync_smart_pause(false, PerfMode::Gaming, true));
        assert!(!unoccluded.paused);
        let occluded = rt.block_on(ctrl.sync_smart_pause(true, PerfMode::Gaming, true));
        assert!(occluded.paused);
    }

    #[test]
    fn playlist_finished_trigger_mpv_args_and_ipc_eof_detection_work() {
        let finite_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
            Some("DP-6"),
            Path::new("/wallpapers/demo.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            &WallpaperDisplayPrefs::default(),
            Some((3840, 2160)),
            Some((3840, 2160)),
            false,
            None,
            true,
        );
        assert!(finite_args[3].contains("loop-file=no"));
        assert!(finite_args[3].contains("keep-open=yes"));

        let loop_args = WallpaperBackendController::build_mpvpaper_args_with_playback(
            Some("DP-6"),
            Path::new("/wallpapers/demo.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            &WallpaperDisplayPrefs::default(),
            Some((3840, 2160)),
            Some((3840, 2160)),
            false,
            None,
            false,
        );
        assert!(loop_args[3].contains("loop-file=inf"));
        assert!(loop_args[3].contains("keep-open=no"));

        let tmp_state = env::temp_dir().join(format!(
            "selandia-wp-pl-test-{}.json",
            std::process::id()
        ));
        let mut ctrl = WallpaperBackendController::new(&tmp_state, WallpaperStateFile::default());
        ctrl.configure_playlist_with_trigger(
            true,
            PlaylistTrigger::Finished,
            PlaylistInterval::Min5,
            PlaylistOrder::Shuffle,
        )
        .unwrap();
        let reloaded = WallpaperStateFile::load_from(&tmp_state).unwrap();
        assert!(reloaded.playlist.enabled);
        assert_eq!(reloaded.playlist.trigger, "finished");
        assert_eq!(reloaded.playlist.minutes, 5);
        assert_eq!(reloaded.playlist.order, "random");
        let _ = fs::remove_file(&tmp_state);

        let items = vec![
            WallpaperItem {
                id: "v1".to_string(),
                workshop_id: None,
                title: "Video 1".to_string(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/wp/v1.mp4".to_string(),
                project_dir: None,
                media_path: PathBuf::from("/wp/v1.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".to_string(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            },
            WallpaperItem {
                id: "v2".to_string(),
                workshop_id: None,
                title: "Video 2".to_string(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/wp/v2.mp4".to_string(),
                project_dir: None,
                media_path: PathBuf::from("/wp/v2.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".to_string(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            },
        ];

        ctrl.state_mut().paused = true;
        ctrl.note_playlist_step(1_000);
        assert!(
            ctrl.poll_playlist_due(1_000 + 600_000, &items, &WallpaperLibraryFilter::default())
                .is_none()
        );
        ctrl.state_mut().paused = false;
        assert!(
            ctrl.poll_playlist_due(1_000 + 300_000, &items, &WallpaperLibraryFilter::default())
                .is_some()
        );

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = env::temp_dir().join(format!(
                "selandia-mock-mpv-{}-{}.sock",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let _ = fs::remove_file(&sock_path);
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let server = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    if let Ok(Some(req)) = lines.next_line().await
                        && req.contains("eof-reached")
                    {
                        let _ = w
                            .write_all(b"{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n")
                            .await;
                        let _ = w.flush().await;
                    }
                }
            });
            let eof = query_mpv_ipc_property_bool(&sock_path, "eof-reached").await;
            assert_eq!(eof, Some(true));
            let _ = server.await;
            let _ = fs::remove_file(&sock_path);
        });
    }

    #[test]
    fn mpvpaper_ipc_option_quotes_spaces() {
        let spaced = Path::new("/tmp/selandia space dir/mpv.sock");
        let args = WallpaperBackendController::build_mpvpaper_args(
            Some("DP-6"),
            Path::new("/wallpapers/nyx.mp4"),
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            false,
            Some(spaced),
        );
        assert_eq!(args[0], "-l");
        assert_eq!(args[1], "background");
        assert!(args[3].contains("input-ipc-server=\"/tmp/selandia space dir/mpv.sock\""));

        let ctl_injected = Path::new("/tmp/bad\nline.sock");
        assert!(format_mpv_ipc_server_opt(ctl_injected).is_none());
    }

    #[test]
    fn apply_display_live_handles_finite_loop_and_eof_resume_over_mpv_ipc() {
        let unique_dir = env::temp_dir().join(format!(
            "selandia-wp-live-loop-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&unique_dir).unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = unique_dir.join("mock-mpv.sock");
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = std::sync::Arc::clone(&received);

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = std::sync::Arc::clone(&rec_srv);
                    tokio::spawn(async move {
                        let (r, mut w) = stream.into_split();
                        let mut lines = BufReader::new(r).lines();
                        while let Ok(Some(req)) = lines.next_line().await {
                            rec.lock().unwrap().push(req.clone());
                            let reply = if req.contains("eof-reached") {
                                "{\"data\":true,\"request_id\":0,\"error\":\"success\"}\n"
                            } else {
                                "{\"data\":null,\"request_id\":0,\"error\":\"success\"}\n"
                            };
                            if w.write_all(reply.as_bytes()).await.is_err() {
                                break;
                            }
                            let _ = w.flush().await;
                        }
                    });
                }
            });

            let child = tokio::process::Command::new("true")
                .spawn()
                .expect("spawn dummy exited child");
            let mut ctrl = WallpaperBackendController::new(
                unique_dir.join("ctrl-state.json"),
                WallpaperStateFile::default(),
            );
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: 0,
                item_key: "test-video".to_string(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".to_string()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            ctrl.state.playlist.enabled = true;
            ctrl.state.playlist.trigger = "finished".to_string();
            assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

            let wait_for_cmd = |needle: &str| {
                let rec = std::sync::Arc::clone(&received);
                let needle = needle.to_string();
                async move {
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
                    loop {
                        if rec.lock().unwrap().iter().any(|c| c.contains(&needle)) {
                            return;
                        }
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "timed out waiting for mock mpv IPC command containing {needle}"
                        );
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            };

            wait_for_cmd(r#""loop-file","no""#).await;
            wait_for_cmd(r#""keep-open",true"#).await;
            received.lock().unwrap().clear();

            ctrl.state.playlist.trigger = "timer".to_string();
            ctrl.state.paused = false;
            assert!(ctrl.apply_display_live(Some((1920, 1080))).await);

            wait_for_cmd(r#""loop-file","inf""#).await;
            wait_for_cmd(r#""keep-open",false"#).await;
            wait_for_cmd(r#"["seek",0,"absolute"]"#).await;
            wait_for_cmd(r#""pause",false"#).await;

            server.abort();
        });

        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn hotswap_mpvpaper_video_sends_loadfile_and_updates_renderer_without_respawn() {
        let unique_dir = env::temp_dir().join(format!(
            "selandia-wp-hotswap-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique_dir);
        fs::create_dir_all(&unique_dir).unwrap();

        let video_a = unique_dir.join("a.mp4");
        let video_b = unique_dir.join("b \"spaced\".mp4");
        fs::write(&video_a, b"vid-a").unwrap();
        fs::write(&video_b, b"vid-b").unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let sock_path = unique_dir.join("mock-mpv-hotswap.sock");
            let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = std::sync::Arc::clone(&received);

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(req)) = lines.next_line().await {
                        rec_srv.lock().unwrap().push(req);
                        if w.write_all(b"{\"data\":null,\"request_id\":0,\"error\":\"success\"}\n")
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let _ = w.flush().await;
                    }
                }
            });

            let child = tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .expect("spawn dummy running child");
            let original_pid = child.id().unwrap();

            let mut ctrl = WallpaperBackendController::new(
                unique_dir.join("ctrl-state.json"),
                WallpaperStateFile::default(),
            );
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: original_pid,
                item_key: video_a.to_string_lossy().into_owned(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".to_string()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: Some(Instant::now()),
                paused_via_ipc: false,
                sigstopped: false,
            });

            let item_b = WallpaperItem {
                id: "vid-b".into(),
                workshop_id: None,
                title: "Video B".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: video_b.to_string_lossy().into_owned(),
                project_dir: None,
                media_path: video_b.clone(),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 5,
                modified_unix_secs: 0,
            };

            let action = ctrl
                .try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .expect("video-to-video hot-swap must succeed via mock mpv IPC");
            assert_eq!(
                action,
                WallpaperRenderAction::ExternalMpvpaper {
                    pid: original_pid,
                    video_path: video_b.clone(),
                    backdrop_fallback: None,
                }
            );
            assert_eq!(ctrl.active_renderer_pid(), Some(original_pid));
            assert_eq!(
                ctrl.state().selection.as_ref().map(|s| s.path.as_str()),
                Some(item_b.canonical_key.as_str())
            );

            let wait_for_cmd = |needle: &str| {
                let rec = std::sync::Arc::clone(&received);
                let needle = needle.to_string();
                async move {
                    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
                    loop {
                        if rec.lock().unwrap().iter().any(|c| c.contains(&needle)) {
                            return;
                        }
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "timed out waiting for mock mpv command containing {needle}"
                        );
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            };
            wait_for_cmd("\"loadfile\"").await;
            wait_for_cmd("b \\\"spaced\\\".mp4").await;
            wait_for_cmd("\"set_property\",\"volume\"").await;
            wait_for_cmd("\"set_property\",\"pause\",false").await;

            {
                let cmds = received.lock().unwrap();
                let load_pos = cmds.iter().position(|c| c.contains("\"loadfile\"")).unwrap();
                let keep_open_pos = cmds.iter().position(|c| c.contains("\"keep-open\"")).unwrap();
                let pause_pos = cmds
                    .iter()
                    .rposition(|c| c.contains("\"set_property\",\"pause\",false"))
                    .unwrap();
                assert_eq!(load_pos, 0, "loadfile must be sent FIRST on EOF hot-swap");
                assert!(keep_open_pos > load_pos && keep_open_pos < pause_pos);
                assert_eq!(
                    pause_pos,
                    cmds.len() - 1,
                    "pause:false must be sent LAST after loop-file/keep-open updates"
                );
            }
            received.lock().unwrap().clear();

            ctrl.state.paused = true;
            assert!(
                ctrl.try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .is_some()
            );
            wait_for_cmd("\"set_property\",\"pause\",true").await;
            ctrl.state.paused = false;

            assert!(
                ctrl.try_hotswap_mpvpaper_video(
                    &item_b,
                    Some("HDMI-A-1"),
                    Some((1920, 1080)),
                    &WallpaperDisplayPrefs::default(),
                    None,
                )
                .await
                .is_none()
            );

            ctrl.stop_external_renderer().await;
            server.abort();
        });

        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn curated_playlist_queue_toggle_order_anti_repeat_and_fallback() {
        let items: Vec<WallpaperItem> = (0..5)
            .map(|i| WallpaperItem {
                id: format!("id-{i}"),
                workshop_id: None,
                title: format!("Item {i}"),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: format!("/tmp/curated-{i}.png"),
                project_dir: None,
                media_path: PathBuf::from(format!("/tmp/curated-{i}.png")),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            })
            .collect();

        let mut state = WallpaperStateFile::default();
        assert!(!state.is_in_playlist("/tmp/curated-3.png"));
        assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(state.is_in_playlist("/tmp/curated-3.png"));
        state.playlist.items.push(WallpaperPlaylistEntry {
            path: "/tmp/curated-3.png".into(),
            mode: "live".into(),
        });
        assert!(!state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(!state.is_in_playlist("/tmp/curated-3.png"));

        assert!(state.toggle_playlist_item("/tmp/curated-3.png", "preview"));
        assert!(state.toggle_playlist_item("/tmp/curated-1.png", "live"));
        assert!(state.toggle_playlist_item("/tmp/curated-4.png", "preview"));
        state.playlist.enabled = true;
        state.playlist.order = "sequential".to_string();
        let mut ctrl = WallpaperBackendController::new(PathBuf::from("/tmp/none.json"), state);
        let filter = WallpaperLibraryFilter::default();

        let mut seq_order = Vec::new();
        for _ in 0..4 {
            let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
            ctrl.state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
            seq_order.push(next.canonical_key.clone());
        }
        assert_eq!(
            seq_order,
            vec![
                "/tmp/curated-3.png",
                "/tmp/curated-1.png",
                "/tmp/curated-4.png",
                "/tmp/curated-3.png",
            ]
        );

        ctrl.state.playlist.order = "shuffle".to_string();
        ctrl.scheduler.rng_state = 0xCAFE_BABE_1337_0001;
        for step in 0..15 {
            let prev = ctrl
                .state
                .selection
                .as_ref()
                .map(|s| s.path.clone())
                .unwrap();
            let next = ctrl.select_next_wallpaper(&items, &filter).unwrap();
            assert!(
                ctrl.state.is_in_playlist(&next.canonical_key),
                "shuffle step {step} selected unqueued item {}",
                next.canonical_key
            );
            assert_ne!(
                next.canonical_key, prev,
                "back-to-back repeat at step {step}"
            );
            ctrl.state.selection = Some(WallpaperSelectionEntry {
                path: next.canonical_key.clone(),
                mode: "preview".into(),
                fallback: None,
            });
        }

        ctrl.state.playlist.order = "sequential".to_string();
        ctrl.state.selection = None;
        ctrl.scheduler.cursor = 0;
        ctrl.state.playlist.items = vec![WallpaperPlaylistEntry {
            path: "/tmp/nonexistent-item.png".into(),
            mode: "preview".into(),
        }];
        let fallback = ctrl.select_next_wallpaper(&items, &filter).unwrap();
        assert_eq!(fallback.canonical_key, "/tmp/curated-0.png");
    }

    #[test]
    fn apply_display_live_pushes_volume_mute_and_speed_over_mpv_ipc() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique_dir = env::temp_dir().join(format!(
            "selandia-mpv-live-audio-speed-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique_dir);
        fs::create_dir_all(&unique_dir).unwrap();
        let sock_path = unique_dir.join("mpv.sock");

        rt.block_on(async {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = received.clone();
            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = rec_srv.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stream).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            rec.lock().unwrap().push(line);
                        }
                    });
                }
            });

            let child = tokio::process::Command::new("true").spawn().unwrap();
            let pid = child.id().unwrap_or(0);
            let mut state = WallpaperStateFile::default();
            state.audio.volume = 42;
            state.audio.muted = true;
            state.engine.speed = 1.75;
            let mut ctrl = WallpaperBackendController::new(unique_dir.join("state.json"), state);
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid,
                item_key: "/tmp/a.mp4".into(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((1920, 1080)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: true,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
            for _ in 0..40 {
                let ready = {
                    let cmds = received.lock().unwrap();
                    cmds.iter().any(|c| c.contains("\"set_property\",\"volume\",42"))
                        && cmds.iter().any(|c| c.contains("\"set_property\",\"mute\",true"))
                        && cmds.iter().any(|c| c.contains("\"set_property\",\"speed\",1.75"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let cmds = received.lock().unwrap().clone();
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"volume\",42")),
                "missing live volume IPC: {cmds:?}"
            );
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"mute\",true")),
                "missing live mute IPC: {cmds:?}"
            );
            assert!(
                cmds.iter()
                    .any(|c| c.contains("\"set_property\",\"speed\",1.75")),
                "missing live speed IPC: {cmds:?}"
            );

            received.lock().unwrap().clear();
            ctrl.state.audio.volume = 85;
            ctrl.state.audio.muted = false;
            ctrl.state.engine.speed = 1.0;
            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);
            for _ in 0..40 {
                let ready = {
                    let cmds2 = received.lock().unwrap();
                    cmds2.iter().any(|c| c.contains("\"set_property\",\"volume\",85"))
                        && cmds2.iter().any(|c| c.contains("\"set_property\",\"mute\",false"))
                        && cmds2.iter().any(|c| c.contains("\"set_property\",\"speed\",1.00"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let cmds2 = received.lock().unwrap().clone();
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"volume\",85")));
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"mute\",false")));
            assert!(cmds2
                .iter()
                .any(|c| c.contains("\"set_property\",\"speed\",1.00")));

            ctrl.stop_external_renderer().await;
            server.abort();
        });
        let _ = fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn mixed_media_finished_trigger_resilience_work() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        use super::super::scanner::scan_wallpaper_roots_isolated;

        let dir = env::temp_dir().join(format!(
            "selandia-wp-resilience-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let good_png = dir.join("alpha.png");
        fs::write(&good_png, b"\x89PNG\r\n\x1a\n").unwrap();
        let non_utf8 = dir.join(std::ffi::OsStr::from_bytes(b"bad_\xff_name.png"));
        fs::write(&non_utf8, b"\x89PNG\r\n\x1a\n").unwrap();
        let broken_link = dir.join("broken.png");
        let _ = symlink(dir.join("does-not-exist.png"), &broken_link);

        let mut state = WallpaperStateFile::default();
        state.playlist.enabled = true;
        state.playlist.trigger = "finished".to_string();
        state.playlist.minutes = 5;
        state.playlist.order = "sequential".to_string();
        state.playlist.items = vec![
            WallpaperPlaylistEntry {
                path: "/deleted/missing-entry.png".into(),
                mode: "preview".into(),
            },
            WallpaperPlaylistEntry {
                path: good_png.to_string_lossy().into_owned(),
                mode: "preview".into(),
            },
        ];

        let snap = scan_wallpaper_roots_isolated(&state, std::slice::from_ref(&dir));
        assert!(snap.items.iter().any(|i| i.media_path == good_png));
        assert!(!snap.items.iter().any(|i| i.media_path == broken_link));

        let mut ctrl = WallpaperBackendController::new(dir.join("state.json"), state);
        let filter = WallpaperLibraryFilter::default();
        let next = ctrl.select_next_wallpaper(&snap.items, &filter).unwrap();
        assert_eq!(next.media_path, good_png);

        assert!(ctrl.poll_playlist_due(1_000, &snap.items, &filter).is_none());
        let stepped = ctrl
            .poll_playlist_due(1_000 + 5 * 60_000 + 1, &snap.items, &filter)
            .unwrap();
        assert_eq!(stepped.media_path, good_png);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let child = tokio::process::Command::new("true").spawn().unwrap();
            let pid = child.id().unwrap_or(0);
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid,
                item_key: "vid.mp4".into(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: None,
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: false,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: None,
                backdrop_fallback: None,
                spawned_at: Instant::now(),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });
            assert!(
                ctrl.poll_playlist_due(1_000 + 20 * 60_000, &snap.items, &filter)
                    .is_none()
            );
            ctrl.stop_external_renderer().await;
        });

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fullscreen_pause_suppresses_finished_playlist_and_mpv_ipc_recovers_from_startup_enoent() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wp-wave15c-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();
        let sock_path = unique.join("late-mpv.sock");

        rt.block_on(async {
            let mut state = WallpaperStateFile::default();
            state.playlist.enabled = true;
            state.playlist.trigger = "finished".to_string();
            state.playlist.minutes = 1;
            state.engine.pause_fullscreen = true;
            state.audio.volume = 68;
            let mut ctrl = WallpaperBackendController::new(unique.join("state.json"), state);

            let items = vec![WallpaperItem {
                id: "v1".into(),
                workshop_id: None,
                title: "Video 1".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/v1.mp4".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/v1.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 100,
                modified_unix_secs: 0,
            }];
            let filter = WallpaperLibraryFilter::default();

            let pause_st = ctrl.sync_smart_pause(true, PerfMode::Balanced, false).await;
            assert!(pause_st.paused);
            assert!(ctrl.is_effectively_paused());
            assert!(ctrl.poll_playlist_due(1_000, &items, &filter).is_none());
            assert!(
                ctrl.poll_playlist_due(1_000 + 120_000, &items, &filter)
                    .is_none()
            );
            assert!(!ctrl.poll_video_playback_finished().await);

            ctrl.state.paused = false;
            assert!(ctrl.is_effectively_paused());
            assert!(!ctrl.poll_video_playback_finished().await);
            ctrl.sync_smart_pause(false, PerfMode::Balanced, false).await;

            let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let rec_srv = received.clone();
            let delayed_sock = sock_path.clone();
            let delayed_srv = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let listener = UnixListener::bind(&delayed_sock).unwrap();
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let rec = rec_srv.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stream).lines();
                        while let Ok(Some(req)) = lines.next_line().await {
                            rec.lock().unwrap().push(req);
                        }
                    });
                }
            });

            let ok = send_mpv_audio_and_speed_properties(&sock_path, 68, false, 1.25).await;
            assert!(
                ok,
                "transient startup ENOENT must retry and deliver live audio/speed IPC"
            );
            for _ in 0..25 {
                let ready = {
                    let cmds = received.lock().unwrap();
                    cmds.iter().any(|c| c.contains("\"set_property\",\"speed\",1.25"))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                received
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains("\"set_property\",\"volume\",68"))
            );
            delayed_srv.abort();
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn finished_trigger_curated_playlist_mpv_ipc_hotswap_and_live_ordering_work_end_to_end() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wp-wave18a-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();

        let state_path = unique.join("wallpaper.json");
        let video_a = unique.join("video_a.mp4");
        let video_b = unique.join("video_b.mp4");
        fs::write(&video_a, b"dummy-mp4-a").unwrap();
        fs::write(&video_b, b"dummy-mp4-b").unwrap();

        let make_video_item = |id: &str, path: &Path| WallpaperItem {
            id: id.into(),
            workshop_id: None,
            title: id.into(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::Local,
            canonical_key: path.to_string_lossy().into_owned(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 11,
            modified_unix_secs: 0,
        };
        let item_a = make_video_item("video_a", &video_a);
        let item_b = make_video_item("video_b", &video_b);
        let library = vec![item_a.clone(), item_b.clone()];
        let filter = WallpaperLibraryFilter::default();

        let mut init_state = WallpaperStateFile::default();
        init_state.playlist.items = vec![
            WallpaperPlaylistEntry {
                path: item_a.canonical_key.clone(),
                mode: "live".into(),
            },
            WallpaperPlaylistEntry {
                path: item_b.canonical_key.clone(),
                mode: "live".into(),
            },
        ];
        init_state.selection = Some(WallpaperSelectionEntry {
            path: item_a.canonical_key.clone(),
            mode: "live".into(),
            fallback: None,
        });
        init_state.audio.volume = 64;
        init_state.audio.muted = false;
        init_state.engine.speed = 1.35;
        init_state.display.mode = "auto".into();

        let mut writer_ctrl = WallpaperBackendController::new(&state_path, init_state);
        writer_ctrl
            .configure_playlist_with_trigger(
                true,
                PlaylistTrigger::Finished,
                PlaylistInterval::Min5,
                PlaylistOrder::Sequential,
            )
            .unwrap();

        let reloaded = WallpaperStateFile::load_from(&state_path).unwrap();
        assert!(reloaded.playlist.enabled);
        assert_eq!(reloaded.playlist.trigger_mode(), PlaylistTrigger::Finished);
        assert_eq!(reloaded.playlist.items.len(), 2);
        assert_eq!(reloaded.audio.volume, 64);
        assert!(!reloaded.audio.muted);
        assert!((reloaded.engine.speed - 1.35).abs() < 1e-6);

        let sock_path = unique.join("mpv-lifecycle.sock");

        rt.block_on(async {
            let listener = UnixListener::bind(&sock_path).unwrap();
            let eof_reached = std::sync::Arc::new(AtomicBool::new(false));
            let recorded_cmds = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let eof_srv = eof_reached.clone();
            let rec_srv = recorded_cmds.clone();

            let server = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line.contains("\"get_property\"") && line.contains("\"eof-reached\"") {
                            let val = eof_srv.load(AtomicOrdering::SeqCst);
                            let resp = format!("{{\"data\":{val},\"error\":\"success\"}}\n");
                            let _ = writer.write_all(resp.as_bytes()).await;
                            let _ = writer.flush().await;
                        } else if line.contains("\"get_property\"") && line.contains("\"width\"") {
                            let _ = writer
                                .write_all(
                                    br#"{"data":3840,"error":"success"}"#
                                        .iter()
                                        .chain(b"\n")
                                        .copied()
                                        .collect::<Vec<u8>>()
                                        .as_slice(),
                                )
                                .await;
                            let _ = writer.flush().await;
                        } else if line.contains("\"get_property\"") && line.contains("\"height\"") {
                            let _ = writer
                                .write_all(
                                    br#"{"data":2160,"error":"success"}"#
                                        .iter()
                                        .chain(b"\n")
                                        .copied()
                                        .collect::<Vec<u8>>()
                                        .as_slice(),
                                )
                                .await;
                            let _ = writer.flush().await;
                        } else {
                            rec_srv.lock().unwrap().push(line);
                        }
                    }
                }
            });

            let child = tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let initial_pid = child.id().unwrap();
            let mut ctrl = WallpaperBackendController::new(&state_path, reloaded);
            ctrl.set_wallpaperd_socket_path(unique.join("absent-wallpaperd.sock"));
            ctrl.set_wallpaperd_binary_override(Some(None));
            ctrl.active_renderer = Some(ManagedExternalRenderer {
                kind: ActiveExternalKind::Mpvpaper,
                child,
                pid: initial_pid,
                item_key: item_a.canonical_key.clone(),
                scene_kind: WallpaperKind::Video,
                scene_args_fingerprint: Vec::new(),
                media_dims: Some((3840, 2160)),
                effective_mode: WallpaperFitMode::Cover,
                auto_probed_via_ipc: true,
                output_name: Some("DP-6".into()),
                project_dir: None,
                assets_dir: None,
                mpv_ipc_socket: Some(sock_path.clone()),
                backdrop_fallback: None,
                spawned_at: Instant::now() - Duration::from_millis(650),
                last_eof_advance_attempt: None,
                paused_via_ipc: false,
                sigstopped: false,
            });

            assert!(ctrl.poll_playlist_due(5_000_000, &library, &filter).is_none());
            assert!(!ctrl.poll_video_playback_finished().await);

            eof_reached.store(true, AtomicOrdering::SeqCst);
            assert!(ctrl.poll_video_playback_finished().await);
            assert!(
                !ctrl.poll_video_playback_finished().await,
                "cooldown must prevent duplicate advance before swap completes"
            );

            let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
            assert_eq!(next.media_path, video_b);

            let action = if command_in_path("mpvpaper") {
                ctrl.apply_wallpaper_for_output(&next, Some("DP-6"), Some((3840, 2160)), None)
                    .await
                    .unwrap()
            } else {
                let eff = ctrl.state().effective_display_for(Some(&next.canonical_key));
                ctrl.try_hotswap_mpvpaper_video(
                    &next,
                    Some("DP-6"),
                    Some((3840, 2160)),
                    &eff,
                    None,
                )
                .await
                .unwrap()
            };
            match action {
                WallpaperRenderAction::ExternalMpvpaper {
                    pid, video_path, ..
                } => {
                    assert_eq!(pid, initial_pid, "hot-swap must reuse live mpvpaper PID");
                    assert_eq!(video_path, video_b);
                }
                other => panic!("expected ExternalMpvpaper hotswap, got {other:?}"),
            }

            let persisted_after = WallpaperStateFile::load_from(&state_path).unwrap();
            assert_eq!(
                persisted_after.selection.as_ref().map(|s| s.path.as_str()),
                Some(item_b.canonical_key.as_str())
            );

            for _ in 0..40 {
                let ready = recorded_cmds
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains(r#""set_property","pause",false"#));
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }

            let cmds = recorded_cmds.lock().unwrap().clone();
            let pos = |needle: &str| {
                cmds.iter()
                    .position(|c| c.contains(needle))
                    .unwrap_or_else(|| panic!("missing IPC cmd matching `{needle}` in {cmds:?}"))
            };
            let idx_load = pos("\"loadfile\"");
            assert!(cmds[idx_load].contains("video_b.mp4") && cmds[idx_load].contains("\"replace\""));
            let idx_loop = pos(r#""set_property","loop-file","no""#);
            let idx_keep = pos(r#""set_property","keep-open",true"#);
            let idx_vol = pos(r#""set_property","volume",64"#);
            let idx_mute = pos(r#""set_property","mute",false"#);
            let idx_speed = pos(r#""set_property","speed",1.35"#);
            let idx_pause = pos(r#""set_property","pause",false"#);
            assert!(
                idx_load < idx_loop
                    && idx_loop < idx_keep
                    && idx_keep < idx_vol
                    && idx_vol < idx_mute
                    && idx_mute < idx_speed
                    && idx_speed < idx_pause,
                "unexpected IPC command order: {cmds:?}"
            );

            recorded_cmds.lock().unwrap().clear();
            ctrl.state_mut().audio.volume = 35;
            ctrl.state_mut().audio.muted = true;
            ctrl.state_mut().engine.speed = 1.75;
            assert!(ctrl.apply_display_live(Some((2560, 1440))).await);
            for _ in 0..40 {
                let ready = recorded_cmds
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|c| c.contains(r#""set_property","speed",1.75"#));
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let live_cmds = recorded_cmds.lock().unwrap().clone();
            let pos_live = |needle: &str| {
                live_cmds
                    .iter()
                    .position(|c| c.contains(needle))
                    .unwrap_or_else(|| {
                        panic!("missing live IPC cmd `{needle}` in {live_cmds:?}")
                    })
            };
            let v2 = pos_live(r#""set_property","volume",35"#);
            let m2 = pos_live(r#""set_property","mute",true"#);
            let s2 = pos_live(r#""set_property","speed",1.75"#);
            assert!(v2 < m2 && m2 < s2, "unexpected live order: {live_cmds:?}");

            ctrl.stop_external_renderer().await;
            server.abort();
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn selandia_wallpaperd_primary_load_pause_live_updates_eof_and_teardown_work_end_to_end() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let unique = env::temp_dir().join(format!(
            "selandia-wallpaperd-wire-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();

        let sock_path = unique.join("selandia-wallpaperd.sock");
        let state_path = unique.join("wallpaper.json");
        let video_a = unique.join("clip_a.mp4");
        let video_b = unique.join("clip_b.mp4");
        let preview_png = unique.join("preview.png");
        fs::write(&video_a, b"mp4-a").unwrap();
        fs::write(&video_b, b"mp4-b").unwrap();
        fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

        let make_video = |id: &str, path: &Path| WallpaperItem {
            id: id.into(),
            workshop_id: None,
            title: id.into(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::Local,
            canonical_key: path.to_string_lossy().into_owned(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: Some(preview_png.clone()),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 5,
            modified_unix_secs: 0,
        };
        let item_a = make_video("clip-a", &video_a);
        let item_b = make_video("clip-b", &video_b);
        let library = vec![item_a.clone(), item_b.clone()];
        let filter = WallpaperLibraryFilter::default();

        rt.block_on(async {
            let harness = selandia_wallpaperd::HeadlessDaemonHarness::start(sock_path.clone())
                .await
                .expect("start headless selandia-wallpaperd harness");

            let mut init_state = WallpaperStateFile::default();
            init_state.playlist.enabled = true;
            init_state.playlist.trigger = "finished".to_string();
            init_state.playlist.order = "sequential".to_string();
            init_state.playlist.items = vec![
                WallpaperPlaylistEntry {
                    path: item_a.canonical_key.clone(),
                    mode: "live".into(),
                },
                WallpaperPlaylistEntry {
                    path: item_b.canonical_key.clone(),
                    mode: "live".into(),
                },
            ];
            init_state.audio.volume = 72;
            init_state.audio.muted = false;
            init_state.engine.speed = 1.25;
            init_state.engine.layer = "background".to_string();
            // Per-output override should apply specifically when targeting `DP-6`.
            init_state.set_output_fit_mode("DP-6", Some(WallpaperFitMode::Cover));

            let mut ctrl = WallpaperBackendController::new(&state_path, init_state);
            ctrl.set_wallpaperd_socket_path(&sock_path);
            let eof_notify = ctrl.wallpaperd_eof_notifier();

            let action = ctrl
                .apply_wallpaper_for_output(&item_a, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .expect("apply video_a via selandia-wallpaperd");
            match action {
                WallpaperRenderAction::NativeWallpaperd {
                    pid,
                    video_path,
                    backdrop_fallback,
                } => {
                    assert_eq!(pid, std::process::id());
                    assert_eq!(video_path, video_a);
                    assert_eq!(backdrop_fallback.as_deref(), Some(preview_png.as_path()));
                }
                other => panic!("expected NativeWallpaperd, got {other:?}"),
            }
            assert!(ctrl.is_using_wallpaperd());
            assert!(ctrl.has_external_renderer());
            assert!(ctrl.is_playing_video_renderer());

            let st0 = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(
                st0.outputs[0].active_path.as_deref(),
                Some(video_a.to_string_lossy().as_ref())
            );
            assert!(st0.outputs[0].finite_playback);
            assert_eq!(st0.outputs[0].volume, 72);
            assert!(!st0.outputs[0].muted);
            assert!((st0.outputs[0].speed - 1.25).abs() < 1e-6);
            assert_eq!(st0.outputs[0].layer, WallpaperdLayer::Background);
            assert!(!st0.outputs[0].paused);
            assert!(st0.outputs[0].frame_callbacks_active);

            let paused_fs = ctrl.sync_smart_pause(true, PerfMode::Balanced, true).await;
            assert!(paused_fs.paused);
            assert!(ctrl.is_renderer_paused());
            let st_fs = ctrl.wallpaperd_client().status().await.unwrap();
            assert!(st_fs.outputs[0].paused);
            assert!(!st_fs.outputs[0].frame_callbacks_active);

            let paused_lock = ctrl.set_screen_locked(true).await;
            assert!(paused_lock.paused);
            assert!(paused_lock.auto_pause_reasons.iter().any(|r| r == "lock"));
            let still_locked = ctrl.sync_smart_pause(false, PerfMode::Balanced, true).await;
            assert!(still_locked.paused);
            assert_eq!(still_locked.auto_pause_reasons, vec!["lock".to_string()]);

            let resumed = ctrl.set_screen_locked(false).await;
            assert!(!resumed.paused);
            assert!(!ctrl.is_renderer_paused());
            let st_resumed = ctrl.wallpaperd_client().status().await.unwrap();
            assert!(!st_resumed.outputs[0].paused);
            assert!(st_resumed.outputs[0].frame_callbacks_active);

            ctrl.state_mut().clear_output_override("DP-6");
            ctrl.state_mut().display.mode = "contain".to_string();
            ctrl.state_mut().audio.volume = 40;
            ctrl.state_mut().audio.muted = true;
            ctrl.state_mut().engine.speed = 1.5;
            ctrl.state_mut().engine.layer = "bottom".to_string();
            assert!(ctrl.apply_display_live(Some((3840, 2160))).await);

            let st_live = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(
                st_live.outputs[0].requested_fit_mode,
                WallpaperdFitMode::Contain
            );
            assert_eq!(st_live.outputs[0].volume, 40);
            assert!(st_live.outputs[0].muted);
            assert!((st_live.outputs[0].speed - 1.5).abs() < 1e-6);
            assert_eq!(st_live.outputs[0].layer, WallpaperdLayer::Bottom);

            let wd_stream = SinkInputInfo {
                index: 10,
                sink_index: 0,
                app_name: "selandia-wallpaperd".to_string(),
                binary_name: Some("selandia-wallpaperd".to_string()),
                media_name: None,
                icon_name: None,
                pid: Some(std::process::id()),
                volume_percent: 40,
                muted: false,
                corked: false,
            };
            assert!(is_wallpaper_sink_input(&wd_stream, Some(std::process::id())));
            assert!(is_wallpaper_sink_input(&wd_stream, None));

            assert!(ctrl.poll_playlist_due(9_999_999, &library, &filter).is_none());
            let notified = eof_notify.notified();
            harness.emit_video_eof("DP-6", video_a.to_string_lossy().as_ref());
            tokio::time::timeout(Duration::from_secs(2), notified)
                .await
                .expect("VideoEof must wake notifier instantaneously");
            assert!(ctrl.poll_video_playback_finished().await);
            assert!(
                !ctrl.poll_video_playback_finished().await,
                "cooldown must prevent duplicate advance before Load completes"
            );

            let next = ctrl.select_next_wallpaper(&library, &filter).unwrap().clone();
            assert_eq!(next.media_path, video_b);
            let act_b = ctrl
                .apply_wallpaper_for_output(&next, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .expect("load video_b via selandia-wallpaperd");
            assert!(
                matches!(act_b, WallpaperRenderAction::NativeWallpaperd { ref video_path, .. } if video_path == &video_b)
            );

            let st_b = ctrl.wallpaperd_client().status().await.unwrap();
            assert_eq!(
                st_b.outputs[0].active_path.as_deref(),
                Some(video_b.to_string_lossy().as_ref())
            );

            harness.emit_video_eof("DP-6", video_a.to_string_lossy().as_ref());
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(!ctrl.poll_video_playback_finished().await);

            assert!(!ctrl.wallpaperd_spawned_by_self());
            ctrl.shutdown_on_exit().await;
            assert!(
                ctrl.wallpaperd_client().ping().await.is_ok(),
                "externally owned daemon must not be terminated on shell exit"
            );

            let _ = ctrl
                .apply_wallpaper_for_output(&item_b, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            let img_item = WallpaperItem {
                id: "img1".into(),
                workshop_id: None,
                title: "Static".into(),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: preview_png.to_string_lossy().into_owned(),
                project_dir: None,
                media_path: preview_png.clone(),
                preview_path: Some(preview_png.clone()),
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 8,
                modified_unix_secs: 0,
            };
            let img_act = ctrl
                .apply_wallpaper_for_output(&img_item, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            assert_eq!(
                img_act,
                WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: preview_png.clone(),
                }
            );
            assert!(!ctrl.is_using_wallpaperd());
            harness.stop().await;

            let owned_sock = unique.join("owned-wallpaperd.sock");
            let owned_harness =
                selandia_wallpaperd::HeadlessDaemonHarness::start(owned_sock.clone())
                    .await
                    .expect("start second headless harness");
            ctrl.set_wallpaperd_socket_path(&owned_sock);
            let _ = ctrl
                .apply_wallpaper_for_output(&item_a, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            ctrl.wallpaperd_spawned_by_self = true;
            ctrl.wallpaperd_spawned_pid = None;
            ctrl.shutdown_on_exit().await;
            assert!(!ctrl.wallpaperd_spawned_by_self());
            assert!(!ctrl.is_using_wallpaperd());
            for _ in 0..30 {
                if !owned_sock.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            assert!(
                !owned_sock.exists(),
                "self-spawned selandia-wallpaperd shutdown must unlink socket cleanly"
            );
            owned_harness.stop().await;
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn workshop_scene_fallback_uses_static_preview_without_aur_install_nag_and_toolchain_is_backcompat() {
        let legacy: WallpaperToolchain =
            serde_json::from_str(r#"{"mpvpaper":true,"linux_wallpaperengine":false,"ffmpeg":true}"#)
                .unwrap();
        assert!(!legacy.selandia_wallpaperd);
        assert!(!legacy.selandia_capture);
        assert!(legacy.mpvpaper);
        assert!(legacy.has_video_backend());
        assert_eq!(
            WallpaperBackendController::backend_install_hint("linux-wallpaperengine"),
            ""
        );
        assert_eq!(
            WallpaperBackendController::backend_install_hint("selandia-wallpaperd"),
            ""
        );

        if command_in_path("linux-wallpaperengine") {
            return;
        }
        let unique = env::temp_dir().join(format!(
            "selandia-scene-preview-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);
        fs::create_dir_all(&unique).unwrap();
        let preview_png = unique.join("preview.png");
        fs::write(&preview_png, b"\x89PNG\r\n\x1a\n").unwrap();

        let scene_item = WallpaperItem {
            id: "scene-1".into(),
            workshop_id: Some("3031680243".into()),
            title: "Miku 3D Scene".into(),
            kind: WallpaperKind::Scene,
            source: WallpaperSource::SteamWorkshop,
            canonical_key: unique.to_string_lossy().into_owned(),
            project_dir: Some(unique.clone()),
            media_path: unique.join("scene.pkg"),
            preview_path: Some(preview_png.clone()),
            tags: Vec::new(),
            resolution: WallpaperResolution::Uhd4K,
            dimensions: Some((3840, 2160)),
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".into(),
            favorite: false,
            file_size_bytes: 10,
            modified_unix_secs: 0,
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut ctrl = WallpaperBackendController::new(
                unique.join("wallpaper.json"),
                WallpaperStateFile::default(),
            );
            let act = ctrl
                .apply_wallpaper_for_output(&scene_item, Some("DP-6"), Some((3840, 2160)), None)
                .await
                .unwrap();
            assert_eq!(
                act,
                WallpaperRenderAction::NativeGtkCrossfade {
                    image_path: preview_png.clone(),
                }
            );
            assert_eq!(
                ctrl.state().selection.as_ref().map(|s| s.mode.as_str()),
                Some("preview")
            );
        });

        let _ = fs::remove_dir_all(&unique);
    }

    #[test]
    fn scene_engine_output_resolution_never_hardcodes_dp6() {
        let drm_dir = std::env::temp_dir().join(format!("selandia-drm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&drm_dir);
        fs::create_dir_all(drm_dir.join("card0-HDMI-A-1")).unwrap();
        fs::create_dir_all(drm_dir.join("card0-eDP-1")).unwrap();
        fs::write(drm_dir.join("card0-HDMI-A-1/status"), "disconnected\n").unwrap();
        fs::write(drm_dir.join("card0-eDP-1/status"), "connected\n").unwrap();
        assert_eq!(
            first_connected_drm_output_in(&drm_dir).as_deref(),
            Some("eDP-1")
        );
        let _ = fs::remove_dir_all(&drm_dir);

        let args = WallpaperBackendController::build_scene_engine_args_full(
            Some("eDP-1"),
            Path::new("/wp/scene"),
            WallpaperKind::Scene,
            None,
            &WallpaperEnginePrefs::default(),
            &WallpaperAudioConfig::default(),
            WallpaperFitMode::Cover,
            false,
            &[],
        );
        assert!(args.windows(2).any(|w| w == ["--screen-root", "eDP-1"]));
    }
}
