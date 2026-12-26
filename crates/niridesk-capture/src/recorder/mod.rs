//! Pure-Rust native screen recorder backend (`niridesk-capture record`).
//!
//! - **What this file owns**:
//!   - [`RecordArgs`], [`RecordCheckReport`], and [`RecordReport`] CLI/JSON contracts.
//!   - Signal-safe `SIGINT`/`SIGTERM` stop handling via `AtomicBool` so MP4 containers finalize
//!     cleanly with `-movflags +faststart`.
//!   - FPS-paced `zwlr_screencopy_manager_v1` -> `ffmpeg` (`VA-API` / `NVENC` / `libx264`)
//!     capture loop plus `--check [--json]` diagnostic probing.
//! - **Explicitly does NOT own**: Encoder discovery (`encoder/`), XDG Desktop Portal handshake
//!   (`portal.rs`), or Studio UI panels.
//! - **Safety & fault-isolation boundaries**: Signal handler performs strictly one async-signal-safe
//!   `AtomicBool::store`; child `ffmpeg` stdin is closed cleanly before `wait()` so MP4 headers
//!   are never truncated.

pub mod encoder;
pub mod portal;

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use niridesk_wayland::ScreencopyClient;
use serde::{Deserialize, Serialize};

use encoder::{MAX_FFMPEG_STDERR_BYTES, drain_stream_tail_bounded, wait_child_bounded};
pub use encoder::{
    EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, RecordCodecArg, RecordTargetArg,
    build_ffmpeg_record_args, discover_primary_render_node, discover_render_node_in,
    ffmpeg_encoders_contains, probe_ffmpeg_encoders, select_encoder_backend,
    verify_synthetic_encode_mp4,
};
pub use portal::{
    PortalScreenCastSession, PortalStreamInfo, build_portal_request_path,
    parse_screencast_start_streams, probe_screencast_portal_available, request_screencast_session,
};

use crate::error::CaptureError;
use crate::niri_snap::{SnapSolver, SnapTargetKind};
use crate::output::default_screenshots_dir;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    // Async-signal-safe: only performs a relaxed atomic boolean store.
    STOP_REQUESTED.store(true, Ordering::Relaxed);
}

fn install_stop_signal_handlers() {
    STOP_REQUESTED.store(false, Ordering::Relaxed);
    // SAFETY: `handle_stop_signal` is an `extern "C"` function that performs only a single
    // async-signal-safe `AtomicBool::store` without allocating, locking, or touching errno.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_stop_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

/// Parsed CLI options for `niridesk-capture record`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub target: RecordTargetArg,
    pub fps: u32,
    pub codec: RecordCodecArg,
    pub include_desktop_audio: bool,
    pub include_microphone: bool,
    pub output: Option<PathBuf>,
    pub show_cursor: bool,
    pub check: bool,
    pub json: bool,
}

impl Default for RecordArgs {
    fn default() -> Self {
        Self {
            target: RecordTargetArg::Screen,
            fps: 60,
            codec: RecordCodecArg::Auto,
            include_desktop_audio: true,
            include_microphone: false,
            output: None,
            show_cursor: true,
            check: false,
            json: false,
        }
    }
}

/// Diagnostic probe emitted by `niridesk-capture record --check [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordCheckReport {
    pub ffmpeg_available: bool,
    pub backend: String,
    pub ffmpeg_encoder: String,
    pub render_node: Option<PathBuf>,
    pub driver: Option<String>,
    pub requested_codec: RecordCodecArg,
    pub portal_screencast_available: bool,
}

/// Completion report emitted by `niridesk-capture record` after stopping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordReport {
    pub output_path: PathBuf,
    pub backend: String,
    pub ffmpeg_encoder: String,
    pub frames_written: u64,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
}

/// Minimal safe `PATH` assigned to `ffmpeg` after `env_clear()`.
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Minimal runtime environment keys forwarded to `ffmpeg` after `env_clear()` so VA-API, NVENC,
/// PulseAudio, and PipeWire keep working without inheriting `LD_*`, `BASH_ENV`, or `FFREPORT`.
const FFMPEG_ALLOWED_ENV_KEYS: &[&str] = &[
    "HOME",
    "XDG_RUNTIME_DIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "TMPDIR",
    "PULSE_SERVER",
    "PULSE_COOKIE",
    "PIPEWIRE_RUNTIME_DIR",
    "PIPEWIRE_REMOTE",
    "LIBVA_DRIVER_NAME",
    "LIBVA_DRIVERS_PATH",
    "VDPAU_DRIVER",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "NVIDIA_DRIVER_CAPABILITIES",
];

fn is_safe_env_value(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val.to_str().is_none_or(|s| !s.chars().any(char::is_control))
}

fn is_safe_abs_env_path(val: &OsStr) -> bool {
    let p = Path::new(val);
    is_safe_env_value(val)
        && p.is_absolute()
        && !p.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_driver_token(val: &OsStr) -> bool {
    let b = val.as_bytes();
    !b.is_empty()
        && b[0] != b'-'
        && b.iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

fn is_safe_display(val: &OsStr) -> bool {
    let b = val.as_bytes();
    if !is_safe_env_value(val) {
        return false;
    }
    if b.starts_with(b"/") {
        !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    } else {
        b.iter().all(u8::is_ascii_graphic) && b.contains(&b':')
    }
}

fn is_safe_wayland_display(val: &OsStr) -> bool {
    let b = val.as_bytes();
    if !is_safe_env_value(val) {
        return false;
    }
    if b.starts_with(b"/") {
        !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    } else {
        b != b"." && b != b".." && !b.contains(&b'/') && !b.contains(&b'\\')
    }
}

fn is_safe_ffmpeg_env(key: &str, val: &OsStr) -> bool {
    match key {
        "HOME" | "XDG_RUNTIME_DIR" | "XDG_CACHE_HOME" | "XDG_CONFIG_HOME" | "TMPDIR"
        | "PULSE_COOKIE" | "PIPEWIRE_RUNTIME_DIR" => is_safe_abs_env_path(val),
        "LIBVA_DRIVERS_PATH" => {
            is_safe_env_value(val) && env::split_paths(val).all(|p| is_safe_abs_env_path(p.as_os_str()))
        }
        "LIBVA_DRIVER_NAME" | "VDPAU_DRIVER" => is_safe_driver_token(val),
        "WAYLAND_DISPLAY" => is_safe_wayland_display(val),
        "DISPLAY" => is_safe_display(val),
        "PULSE_SERVER" => {
            is_safe_env_value(val) && !val.as_bytes().iter().any(u8::is_ascii_whitespace)
        }
        "PIPEWIRE_REMOTE" => {
            val.as_bytes() != b"."
                && is_safe_env_value(val)
                && !Path::new(val)
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
        }
        "NVIDIA_DRIVER_CAPABILITIES" => {
            let b = val.as_bytes();
            !b.is_empty()
                && b.iter()
                    .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b','))
        }
        _ => false,
    }
}

fn resolve_ffmpeg_in_path() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var).find_map(|dir| {
        if !is_safe_abs_env_path(dir.as_os_str()) {
            return None;
        }
        let candidate = dir.join("ffmpeg");
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

fn default_recordings_dir() -> PathBuf {
    if let Some(videos) = std::env::var_os("XDG_VIDEOS_DIR").map(PathBuf::from)
        && videos.is_absolute()
    {
        return videos.join("Recordings");
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        return home.join("Videos").join("Recordings");
    }
    default_screenshots_dir()
}

fn default_recording_path() -> PathBuf {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    default_recordings_dir().join(format!("Recording_{ts_ms}.mp4"))
}

/// Run the read-only capability probe for `niridesk-capture record --check`.
pub fn run_record_check(codec: RecordCodecArg) -> RecordCheckReport {
    let encoders_res = probe_ffmpeg_encoders();
    let ffmpeg_available = encoders_res.is_ok();
    let encoders_out = encoders_res.unwrap_or_default();
    let (render_node, driver) = match discover_primary_render_node() {
        Some((p, d)) => (Some(p), d),
        None => (None, None),
    };
    let sel = select_encoder_backend(driver.as_deref(), &encoders_out, codec, render_node);

    let portal_screencast_available = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .is_some_and(|rt| rt.block_on(probe_screencast_portal_available()));

    RecordCheckReport {
        ffmpeg_available,
        backend: sel.backend.as_str().to_string(),
        ffmpeg_encoder: sel.ffmpeg_encoder,
        render_node: sel.render_node,
        driver: sel.driver,
        requested_codec: sel.requested_codec,
        portal_screencast_available,
    }
}

/// Execute `niridesk-capture record` using `zwlr_screencopy_manager_v1` piped into `ffmpeg`.
pub fn execute_record(args: &RecordArgs) -> Result<RecordReport, CaptureError> {
    let encoders_out = probe_ffmpeg_encoders()?;
    let (render_node, driver) = match discover_primary_render_node() {
        Some((p, d)) => (Some(p), d),
        None => (None, None),
    };
    let selection = select_encoder_backend(
        driver.as_deref(),
        &encoders_out,
        args.codec,
        render_node,
    );

    if matches!(args.target, RecordTargetArg::Portal) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| CaptureError::CommandFailed(format!("tokio runtime error: {e}")))?;
        let session = rt.block_on(request_screencast_session(args.show_cursor))?;
        let node_ids: Vec<u32> = session.streams.iter().map(|s| s.node_id).collect();
        return Err(CaptureError::CommandFailed(format!(
            "portal authorized PipeWire stream(s) {node_ids:?}; direct PipeWire remote encoding is not wired yet — use --target screen, focused, or an output name"
        )));
    }

    let output_path = args.output.clone().unwrap_or_else(default_recording_path);
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut client = ScreencopyClient::connect()?;
    let outputs = client.outputs();
    let solver = SnapSolver::snapshot_live(&outputs);

    let capture_once = |sc: &mut ScreencopyClient| -> Result<niridesk_wayland::CapturedFrame, CaptureError> {
        match &args.target {
            RecordTargetArg::Screen | RecordTargetArg::Portal => {
                let preferred = solver
                    .targets
                    .iter()
                    .find(|t| t.kind == SnapTargetKind::Output && t.is_focused)
                    .and_then(|t| t.output_name.as_deref());
                Ok(sc.capture_output(preferred, args.show_cursor)?)
            }
            RecordTargetArg::Output(name) => {
                Ok(sc.capture_output(Some(name.as_str()), args.show_cursor)?)
            }
            RecordTargetArg::FocusedWindow => {
                let focused = solver
                    .focused_window()
                    .ok_or(CaptureError::NoFocusedWindow)?;
                Ok(sc.capture_output_region(
                    focused.output_name.as_deref(),
                    focused.rect.to_capture_region(),
                    args.show_cursor,
                )?)
            }
        }
    };

    let first_frame = capture_once(&mut client)?;
    let width = first_frame.width;
    let height = first_frame.height;
    let fps = args.fps.clamp(1, 240);

    let spec = FfmpegRecordSpec {
        width,
        height,
        fps,
        output_path: output_path.clone(),
        selection: selection.clone(),
        include_desktop_audio: args.include_desktop_audio,
        include_microphone: args.include_microphone,
        desktop_audio_source: "@DEFAULT_MONITOR@".to_string(),
        microphone_source: "@DEFAULT_SOURCE@".to_string(),
    };
    let ffmpeg_args = build_ffmpeg_record_args(&spec);
    let ffmpeg_bin =
        resolve_ffmpeg_in_path().ok_or_else(|| CaptureError::MissingTool("ffmpeg".into()))?;
    let mut cmd = Command::new(&ffmpeg_bin);
    cmd.args(&ffmpeg_args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // Isolate `ffmpeg` in its own process group so terminal `SIGINT` hits only our signal
        // handler, letting us close stdin and finalize `-movflags +faststart` cleanly.
        .process_group(0);
    for key in FFMPEG_ALLOWED_ENV_KEYS {
        if let Some(val) = env::var_os(key)
            && is_safe_ffmpeg_env(key, &val)
        {
            cmd.env(key, val);
        }
    }
    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CaptureError::MissingTool("ffmpeg".into())
        } else {
            CaptureError::Io(err)
        }
    })?;

    // Immediately drain stderr on a dedicated thread to prevent 64 KiB OS pipe deadlocks during
    // long or warning-heavy recordings.
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-stderr".to_string())
            .spawn(move || drain_stream_tail_bounded(stderr, MAX_FFMPEG_STDERR_BYTES))
            .ok()
    });

    install_stop_signal_handlers();
    let started_at = Instant::now();
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut frames_written: u64 = 0;

    if let Some(mut stdin) = child.stdin.take() {
        let first_bgra = first_frame.to_bgra();
        if stdin.write_all(&first_bgra).is_ok() {
            frames_written += 1;
        } else {
            STOP_REQUESTED.store(true, Ordering::Relaxed);
        }

        let mut next_tick = started_at + frame_interval;
        while !STOP_REQUESTED.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now < next_tick {
                std::thread::sleep((next_tick - now).min(Duration::from_millis(20)));
                continue;
            }
            match capture_once(&mut client) {
                Ok(frame) => {
                    if frame.width != width || frame.height != height {
                        // Ignore transient resize mismatch rather than corrupting rawvideo stream.
                        next_tick += frame_interval;
                        continue;
                    }
                    let buf = frame.to_bgra();
                    if stdin.write_all(&buf).is_err() {
                        break;
                    }
                    frames_written += 1;
                }
                Err(err) => {
                    tracing::warn!(%err, "screencopy frame dropped during recording");
                    break;
                }
            }
            let after = Instant::now();
            next_tick = if after > next_tick + frame_interval {
                after + frame_interval
            } else {
                next_tick + frame_interval
            };
        }
        let _ = stdin.flush();
        // `stdin` drops here so `ffmpeg` flushes buffers and finalizes `-movflags +faststart`.
    }

    let status_res = wait_child_bounded(
        &mut child,
        Duration::from_secs(15),
        "ffmpeg finalization",
    );
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let status = status_res?;
    let duration_ms = started_at.elapsed().as_millis() as u64;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        return Err(CaptureError::CommandFailed(if stderr.is_empty() {
            "ffmpeg exited non-zero while finalizing MP4".into()
        } else {
            stderr
        }));
    }

    let file_size_bytes = fs::metadata(&output_path).map_or(0, |m| m.len());
    Ok(RecordReport {
        output_path,
        backend: selection.backend.as_str().to_string(),
        ffmpeg_encoder: selection.ffmpeg_encoder,
        frames_written,
        duration_ms,
        file_size_bytes,
    })
}
