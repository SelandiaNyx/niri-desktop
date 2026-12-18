//! Legacy/external wallpaper renderer backends (`mpvpaper` fallback and optional
//! `linux-wallpaperengine` Scene/Web renderer).
//!
//! - **What this file owns**:
//!   - `ActiveExternalKind` and `ManagedExternalRenderer` process/IPC handles.
//!   - `backend_install_hint`, `mpvpaper` CLI argument builders (`build_mpvpaper_args*`), and
//!     `linux-wallpaperengine` CLI argument builders (`build_scene_engine_args*`).
//!   - `mpvpaper` JSON IPC lifecycle (`hotswap_mpvpaper_renderer`, `apply_display_live_mpvpaper`,
//!     `poll_mpvpaper_eof`) delegating low-level wire framing to `mpv_ipc.rs`.
//!   - `linux-wallpaperengine` process spawning with Arch CEF `LD_PRELOAD` ordering for `Web`
//!     wallpapers, truncated diagnostic stderr log (`O_NOFOLLOW`), and dynamic
//!     `/sys/class/drm/card*-*/status` connector probing.
//!   - External child pause (`mpv` IPC vs manual-only `SIGSTOP`), mute, exit polling, and teardown.
//! - **Explicitly does NOT own**: Primary `selandia-wallpaperd` IPC (`wallpaperd_client.rs`),
//!   `wallpaper.json` persistence (`state.rs`), or pause/mute/playlist policies (`policies.rs`,
//!   `controller.rs`).
//! - **Fault-isolation & safety boundaries**:
//!   - Never hardcodes display connector names (such as `DP-6`).
//!   - Never sends automatic `SIGSTOP` to `linux-wallpaperengine` (only explicit `manual_paused`);
//!     upstream `--fullscreen-pause-only-active` handles occlusion natively without EGL `Tl` freeze.
//!   - Spawns replacement processes BEFORE the caller stops the active renderer so failed launches
//!     never leave the desktop blank.

use std::env;
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

use super::mpv_ipc::{
    format_mpv_ipc_server_opt, mpv_scale_params, query_mpv_ipc_property_bool,
    query_mpv_video_dimensions, runtime_mpv_socket_path, send_mpv_audio_and_speed_properties,
    send_mpv_display_properties, send_mpv_ipc_command,
};
use super::scanner::{WallpaperItem, WallpaperKind, WallpaperSource};
use super::state::{
    WallpaperAudioConfig, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperFitMode,
    resolve_effective_fit_mode,
};
use super::{
    WallpaperError, command_in_path, runtime_renderer_pid_path, secure_runtime_dir,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveExternalKind {
    Mpvpaper,
    LinuxWallpaperEngine,
}

pub(crate) struct ManagedExternalRenderer {
    pub(crate) kind: ActiveExternalKind,
    pub(crate) child: Child,
    pub(crate) pid: u32,
    pub(crate) item_key: String,
    pub(crate) scene_kind: WallpaperKind,
    pub(crate) scene_args_fingerprint: Vec<String>,
    pub(crate) media_dims: Option<(u32, u32)>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) auto_probed_via_ipc: bool,
    pub(crate) output_name: Option<String>,
    pub(crate) project_dir: Option<PathBuf>,
    pub(crate) assets_dir: Option<PathBuf>,
    pub(crate) mpv_ipc_socket: Option<PathBuf>,
    pub(crate) backdrop_fallback: Option<PathBuf>,
    pub(crate) spawned_at: Instant,
    pub(crate) last_eof_advance_attempt: Option<Instant>,
    pub(crate) paused_via_ipc: bool,
    pub(crate) sigstopped: bool,
}

impl ManagedExternalRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_mpvpaper(
        child: Child,
        pid: u32,
        item_key: String,
        media_dims: Option<(u32, u32)>,
        effective_mode: WallpaperFitMode,
        output_name: Option<String>,
        mpv_ipc_socket: PathBuf,
        backdrop_fallback: Option<PathBuf>,
    ) -> Self {
        Self {
            kind: ActiveExternalKind::Mpvpaper,
            child,
            pid,
            item_key,
            scene_kind: WallpaperKind::Video,
            scene_args_fingerprint: Vec::new(),
            media_dims,
            effective_mode,
            auto_probed_via_ipc: false,
            output_name,
            project_dir: None,
            assets_dir: None,
            mpv_ipc_socket: Some(mpv_ipc_socket),
            backdrop_fallback,
            spawned_at: Instant::now(),
            last_eof_advance_attempt: None,
            paused_via_ipc: false,
            sigstopped: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_scene_engine(
        child: Child,
        pid: u32,
        item_key: String,
        scene_kind: WallpaperKind,
        scene_args_fingerprint: Vec<String>,
        media_dims: Option<(u32, u32)>,
        effective_mode: WallpaperFitMode,
        output_name: Option<String>,
        project_dir: PathBuf,
        assets_dir: Option<PathBuf>,
        backdrop_fallback: Option<PathBuf>,
    ) -> Self {
        Self {
            kind: ActiveExternalKind::LinuxWallpaperEngine,
            child,
            pid,
            item_key,
            scene_kind,
            scene_args_fingerprint,
            media_dims,
            effective_mode,
            auto_probed_via_ipc: true,
            output_name,
            project_dir: Some(project_dir),
            assets_dir,
            mpv_ipc_socket: None,
            backdrop_fallback,
            spawned_at: Instant::now(),
            last_eof_advance_attempt: None,
            paused_via_ipc: false,
            sigstopped: false,
        }
    }
}

pub(crate) struct PreparedSceneRespawn {
    pub(crate) child: Child,
    pub(crate) item_key: String,
    pub(crate) scene_kind: WallpaperKind,
    pub(crate) args: Vec<String>,
    pub(crate) cached_dims: Option<(u32, u32)>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) output_name: Option<String>,
    pub(crate) project_dir: PathBuf,
    pub(crate) assets_dir: Option<PathBuf>,
    pub(crate) backdrop_fallback: Option<PathBuf>,
}

pub(crate) enum SceneRespawnPlan {
    Unchanged,
    Unavailable,
    Ready(Box<PreparedSceneRespawn>),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_scene_engine_respawn(
    active: Option<&ManagedExternalRenderer>,
    item_key: String,
    display: &WallpaperDisplayPrefs,
    engine: &WallpaperEnginePrefs,
    audio: &WallpaperAudioConfig,
    effective_muted: bool,
    scene_props: &[(String, String)],
    output_dims: Option<(u32, u32)>,
) -> SceneRespawnPlan {
    let Some((cached_dims, out_name, proj_dir, assets_dir, fallback, scene_kind, old_args)) =
        active.and_then(|r| {
            Some((
                r.media_dims,
                r.output_name.clone(),
                r.project_dir.clone()?,
                r.assets_dir.clone(),
                r.backdrop_fallback.clone(),
                r.scene_kind,
                r.scene_args_fingerprint.clone(),
            ))
        })
    else {
        return SceneRespawnPlan::Unavailable;
    };
    let effective = resolve_effective_fit_mode(display.fit_mode(), cached_dims, output_dims);
    let args = build_scene_engine_args_full(
        out_name.as_deref(),
        &proj_dir,
        scene_kind,
        assets_dir.as_deref(),
        engine,
        audio,
        effective,
        effective_muted,
        scene_props,
    );
    if args == old_args {
        return SceneRespawnPlan::Unchanged;
    }
    if !command_in_path("linux-wallpaperengine") || !proj_dir.exists() {
        return SceneRespawnPlan::Unavailable;
    }
    // Spawn replacement BEFORE caller stops active renderer so failed respawn preserves active wallpaper.
    let Ok(child) = spawn_scene_engine_process(&args, scene_kind) else {
        return SceneRespawnPlan::Unavailable;
    };
    SceneRespawnPlan::Ready(Box::new(PreparedSceneRespawn {
        child,
        item_key,
        scene_kind,
        args,
        cached_dims,
        effective_mode: effective,
        output_name: out_name,
        project_dir: proj_dir,
        assets_dir,
        backdrop_fallback: fallback,
    }))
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
    build_mpvpaper_args_with_display(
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
    build_mpvpaper_args_with_prefs(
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
    build_mpvpaper_args_with_playback(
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
    build_scene_engine_args_with_scaling(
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
    build_scene_engine_args_full(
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
    if let Some(screen) = resolve_scene_output_name(output_name) {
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

pub(crate) fn resolve_scene_output_name(output_name: Option<&str>) -> Option<String> {
    output_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(detect_first_connected_drm_output)
}

pub(crate) fn compute_scene_aspect_dims(
    item: &WallpaperItem,
    output_dims: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    // Workshop Scene/Web `preview.jpg` is almost always a square thumbnail (e.g. 512x512 /
    // 1024x1024) even for widescreen 3D scenes; only auto-fit as `Contain` when tags explicitly
    // indicate portrait/mobile framing, otherwise fill (`Cover`). Explicit user overrides always win.
    if item.source == WallpaperSource::SteamWorkshop {
        let tags_lower = item.tags.join(" ").to_ascii_lowercase();
        if tags_lower.contains("portrait") || tags_lower.contains("mobile") {
            Some((1080, 1920))
        } else {
            output_dims.or(Some((1920, 1080)))
        }
    } else {
        item.dimensions
    }
}

pub(crate) async fn stop_legacy_child_renderer(slot: &mut Option<ManagedExternalRenderer>) {
    let Some(mut renderer) = slot.take() else {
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
    let waited = tokio::time::timeout(Duration::from_millis(600), renderer.child.wait()).await;
    if waited.is_err() {
        let _ = renderer.child.kill().await;
    }
    if let Some(sock) = renderer.mpv_ipc_socket {
        let _ = fs::remove_file(sock);
    }
    let _ = fs::remove_file(runtime_renderer_pid_path());
}

pub(crate) fn poll_managed_renderer_exited(
    slot: &mut Option<ManagedExternalRenderer>,
) -> Option<(Option<PathBuf>, bool)> {
    let status = slot
        .as_mut()
        .and_then(|r| r.child.try_wait().ok().flatten())?;
    let old = slot.take()?;
    let clean_video_eof = old.kind == ActiveExternalKind::Mpvpaper && status.success();
    if let Some(sock) = old.mpv_ipc_socket {
        let _ = fs::remove_file(sock);
    }
    let _ = fs::remove_file(runtime_renderer_pid_path());
    Some((old.backdrop_fallback, clean_video_eof))
}

pub(crate) async fn poll_mpvpaper_eof(slot: &mut Option<ManagedExternalRenderer>) -> bool {
    let sock = {
        let Some(ref r) = *slot else {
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
        if let Some(ref mut r) = *slot {
            r.last_eof_advance_attempt = Some(Instant::now());
        }
        return true;
    }
    false
}

/// Hot-swap a new video onto an already-running `mpvpaper` instance via JSON IPC (`loadfile ... replace`
/// + live `set_property` updates), returning its PID on success or `None` to trigger fresh spawn.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn hotswap_mpvpaper_renderer(
    slot: &mut Option<ManagedExternalRenderer>,
    item: &WallpaperItem,
    output_name: Option<&str>,
    output_dims: Option<(u32, u32)>,
    effective_display: &WallpaperDisplayPrefs,
    audio_volume: u8,
    effective_muted: bool,
    speed: f64,
    finite_playback: bool,
    target_paused: bool,
    preview: Option<PathBuf>,
) -> Option<u32> {
    let sock = {
        let r = slot.as_mut()?;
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

    if !send_mpv_audio_and_speed_properties(&sock, audio_volume, effective_muted, speed).await {
        return None;
    }
    let pause_cmd = format!(r#"{{"command":["set_property","pause",{target_paused}]}}"#);
    if !send_mpv_ipc_command(&sock, &pause_cmd)
        .await
        .unwrap_or(false)
    {
        return None;
    }

    let r = slot.as_mut()?;
    r.item_key = item.canonical_key.clone();
    r.media_dims = initial_video_dims;
    r.effective_mode = effective_mode;
    r.auto_probed_via_ipc = false;
    r.backdrop_fallback = preview;
    r.spawned_at = Instant::now();
    r.last_eof_advance_attempt = None;
    r.paused_via_ipc = target_paused;
    Some(r.pid)
}

pub(crate) struct MpvpaperLiveUpdate<'a> {
    pub(crate) sock: &'a Path,
    pub(crate) cached_dims: Option<(u32, u32)>,
    pub(crate) display: &'a WallpaperDisplayPrefs,
    pub(crate) output_dims: Option<(u32, u32)>,
    pub(crate) finite_playback: bool,
    pub(crate) volume: u8,
    pub(crate) effective_mute: bool,
    pub(crate) speed: f64,
    pub(crate) paused: bool,
}

pub(crate) async fn apply_display_live_mpvpaper(
    slot: &mut Option<ManagedExternalRenderer>,
    update: MpvpaperLiveUpdate<'_>,
) -> bool {
    let mut dims = update.cached_dims;
    if dims.is_none()
        && let Some(probed) = query_mpv_video_dimensions(update.sock).await
    {
        dims = Some(probed);
    }
    let (display_ok, effective) = send_mpv_display_properties(
        update.sock,
        update.display,
        dims,
        update.output_dims,
        update.finite_playback,
    )
    .await;
    let audio_ok = send_mpv_audio_and_speed_properties(
        update.sock,
        update.volume,
        update.effective_mute,
        update.speed,
    )
    .await;
    let ok = display_ok && audio_ok;
    // If user switched back to looping while video was parked at EOF, resume cleanly.
    if ok
        && !update.finite_playback
        && !update.paused
        && query_mpv_ipc_property_bool(update.sock, "eof-reached").await == Some(true)
    {
        let _ = send_mpv_ipc_command(update.sock, r#"{"command":["seek",0,"absolute"]}"#).await;
        let _ =
            send_mpv_ipc_command(update.sock, r#"{"command":["set_property","pause",false]}"#).await;
    }
    if ok && let Some(ref mut r) = *slot {
        r.media_dims = dims;
        r.effective_mode = effective;
        r.last_eof_advance_attempt = None;
        if dims.is_some() {
            r.auto_probed_via_ipc = true;
        }
    }
    ok
}

pub(crate) async fn apply_pause_to_renderer(
    renderer: &mut ManagedExternalRenderer,
    should_pause: bool,
    manual_paused: bool,
) {
    if renderer.pid <= 1 {
        return;
    }
    // Give a freshly spawned renderer a brief grace window to decode & present its first
    // Wayland frame and bind its IPC socket before applying an automatic occlusion pause.
    let within_boot_grace = !manual_paused && renderer.spawned_at.elapsed() < Duration::from_millis(1200);
    match renderer.kind {
        ActiveExternalKind::Mpvpaper => {
            if should_pause && !within_boot_grace {
                if !renderer.paused_via_ipc
                    && let Some(ref sock) = renderer.mpv_ipc_socket
                    && send_mpv_ipc_command(sock, r#"{"command":["set_property","pause",true]}"#)
                        .await
                        .unwrap_or(false)
                {
                    renderer.paused_via_ipc = true;
                }
            } else if !should_pause
                && renderer.paused_via_ipc
                && let Some(ref sock) = renderer.mpv_ipc_socket
                && send_mpv_ipc_command(sock, r#"{"command":["set_property","pause",false]}"#)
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
            if manual_paused {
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

pub(crate) async fn sync_mute_to_renderer(renderer: &ManagedExternalRenderer, mute_now: bool) {
    if renderer.kind == ActiveExternalKind::Mpvpaper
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
}

pub(crate) fn spawn_mpvpaper_process(args: &[String]) -> std::io::Result<Child> {
    Command::new("mpvpaper")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
}

pub(crate) struct PreparedMpvpaperLaunch {
    pub(crate) child: Child,
    pub(crate) initial_video_dims: Option<(u32, u32)>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) ipc_sock: PathBuf,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_mpvpaper_launch(
    item: &WallpaperItem,
    output_name: Option<&str>,
    output_dims: Option<(u32, u32)>,
    effective_display: &WallpaperDisplayPrefs,
    engine: &WallpaperEnginePrefs,
    audio: &WallpaperAudioConfig,
    effective_muted: bool,
    finite_playback: bool,
) -> Result<PreparedMpvpaperLaunch, WallpaperError> {
    // Workshop preview.jpg is often square-cropped; probe real video dimensions via mpv IPC for `Auto`.
    let initial_video_dims = if item.source == WallpaperSource::Local {
        item.dimensions
    } else {
        None
    };
    let effective_mode =
        resolve_effective_fit_mode(effective_display.fit_mode(), initial_video_dims, output_dims);
    let ipc_sock = runtime_mpv_socket_path();
    let _ = fs::remove_file(&ipc_sock);
    let args = build_mpvpaper_args_with_playback(
        output_name,
        &item.media_path,
        engine,
        audio,
        effective_display,
        initial_video_dims,
        output_dims,
        effective_muted,
        Some(&ipc_sock),
        finite_playback,
    );
    // Spawn replacement BEFORE stopping the active renderer so a spawn failure never blanks the desktop.
    let child = spawn_mpvpaper_process(&args)?;
    Ok(PreparedMpvpaperLaunch {
        child,
        initial_video_dims,
        effective_mode,
        ipc_sock,
    })
}

pub(crate) struct PreparedSceneLaunch {
    pub(crate) child: Child,
    pub(crate) args: Vec<String>,
    pub(crate) scene_aspect_dims: Option<(u32, u32)>,
    pub(crate) effective_mode: WallpaperFitMode,
    pub(crate) resolved_output: Option<String>,
    pub(crate) project_dir: PathBuf,
    pub(crate) resolved_assets: Option<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_scene_engine_launch(
    item: &WallpaperItem,
    output_name: Option<&str>,
    output_dims: Option<(u32, u32)>,
    assets_dir: Option<&Path>,
    state_assets: Option<&str>,
    effective_display: &WallpaperDisplayPrefs,
    engine: &WallpaperEnginePrefs,
    audio: &WallpaperAudioConfig,
    effective_muted: bool,
    scene_props: &[(String, String)],
) -> Result<PreparedSceneLaunch, WallpaperError> {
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
        state_assets
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    });
    let scene_aspect_dims = compute_scene_aspect_dims(item, output_dims);
    let effective_mode =
        resolve_effective_fit_mode(effective_display.fit_mode(), scene_aspect_dims, output_dims);
    let resolved_output = resolve_scene_output_name(output_name);
    let args = build_scene_engine_args_full(
        resolved_output.as_deref(),
        &project_dir,
        item.kind,
        resolved_assets.as_deref(),
        engine,
        audio,
        effective_mode,
        effective_muted,
        scene_props,
    );
    // Spawn replacement BEFORE stopping active renderer so failed spawns leave the desktop intact.
    let child = spawn_scene_engine_process(&args, item.kind)?;
    Ok(PreparedSceneLaunch {
        child,
        args,
        scene_aspect_dims,
        effective_mode,
        resolved_output,
        project_dir,
        resolved_assets,
    })
}

fn runtime_scene_engine_log_path() -> PathBuf {
    secure_runtime_dir().join("selandia-wallpaper-engine.log")
}

/// Probe `/sys/class/drm/card*-*/status` for the first connected output connector name
/// (e.g. `eDP-1`, `DP-1`, `HDMI-A-1`) so `linux-wallpaperengine` never falls back to a hardcoded connector.
pub(crate) fn first_connected_drm_output_in(drm_dir: &Path) -> Option<String> {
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

pub(crate) fn detect_first_connected_drm_output() -> Option<String> {
    first_connected_drm_output_in(Path::new("/sys/class/drm"))
}

/// Spawn `linux-wallpaperengine` with PulseAudio SDL driver (avoids blocking ALSA probing),
/// Arch CEF `LD_PRELOAD` ordering for `Web` wallpapers, and truncated diagnostic stderr log.
pub(crate) fn spawn_scene_engine_process(
    args: &[String],
    kind: WallpaperKind,
) -> std::io::Result<Child> {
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
