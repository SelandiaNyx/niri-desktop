//! Pure-Rust native screen recorder backend (`niridesk-capture record`).
//!
//! - **What this file owns**:
//!   - [`RecordArgs`], [`RecordCheckReport`], and [`RecordReport`] CLI/JSON contracts.
//!   - Signal-safe `SIGINT`/`SIGTERM` stop handling via `AtomicBool` so MP4 containers finalize
//!     cleanly with `-movflags +faststart`.
//!   - FPS-paced Wayland or authorized PipeWire frames to `ffmpeg` (`VA-API` / `NVENC` / `libx264`)
//!     capture loop plus `--check [--json]` diagnostic probing.
//! - **Explicitly does NOT own**: Encoder discovery (`encoder/`), XDG Desktop Portal handshake
//!   (`portal.rs`), or Studio UI panels.
//! - **Safety & fault-isolation boundaries**: Signal handler performs strictly one async-signal-safe
//!   `AtomicBool::store`; child `ffmpeg` stdin is closed cleanly before `wait()` so MP4 headers
//!   can be validated before publishing the first and only public link.

pub mod encoder;
mod movie;
mod pipewire;
pub mod portal;
mod preflight;
mod signals;
mod source;
mod transport;

use signals::STOP;

use niridesk_fs::transaction::PendingStream;
use std::env;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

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
    /// Supervised launches carry the reviewed device and inode explicitly.
    pub reviewed_parent: Option<(u64, u64)>,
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
            reviewed_parent: None,
            check: false,
            json: false,
        }
    }
}

/// Diagnostic probe emitted by `niridesk-capture record --check [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordCheckReport {
    pub ffmpeg_available: bool,
    /// A build-time candidate exists. Only a real capture verifies hardware.
    #[serde(default)]
    pub encoder_available: bool,
    pub backend: String,
    pub ffmpeg_encoder: String,
    pub render_node: Option<PathBuf>,
    pub driver: Option<String>,
    pub requested_codec: RecordCodecArg,
    pub portal_screencast_available: bool,
    #[serde(default)]
    pub portal_recording_available: bool,
    #[serde(default)]
    pub portal_window_available: bool,
    #[serde(default)]
    pub available_source_types: u32,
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
    pub file_device: u64,
    pub file_inode: u64,
    pub file_modified: (i64, i64),
    pub file_changed: (i64, i64),
}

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
        && val
            .to_str()
            .is_none_or(|s| !s.chars().any(char::is_control))
}

/// Reject raw `.` / `..` path segments without `Path::components()` normalizing internal `CurDir`.
fn has_dot_segment(bytes: &[u8]) -> bool {
    bytes
        .split(|&b| b == b'/')
        .any(|seg| seg == b"." || seg == b"..")
}

fn is_safe_abs_env_path(val: &OsStr) -> bool {
    let b = val.as_bytes();
    is_safe_env_value(val) && b.starts_with(b"/") && !has_dot_segment(b)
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
        !has_dot_segment(b)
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
        !has_dot_segment(b)
    } else {
        b != b"." && b != b".." && !b.contains(&b'/') && !b.contains(&b'\\')
    }
}

fn is_safe_ffmpeg_env(key: &str, val: &OsStr) -> bool {
    match key {
        "HOME"
        | "XDG_RUNTIME_DIR"
        | "XDG_CACHE_HOME"
        | "XDG_CONFIG_HOME"
        | "TMPDIR"
        | "PULSE_COOKIE"
        | "PIPEWIRE_RUNTIME_DIR" => is_safe_abs_env_path(val),
        "LIBVA_DRIVERS_PATH" => {
            is_safe_env_value(val)
                && env::split_paths(val).all(|p| is_safe_abs_env_path(p.as_os_str()))
        }
        "LIBVA_DRIVER_NAME" | "VDPAU_DRIVER" => is_safe_driver_token(val),
        "WAYLAND_DISPLAY" => is_safe_wayland_display(val),
        "DISPLAY" => is_safe_display(val),
        "PULSE_SERVER" => {
            is_safe_env_value(val) && !val.as_bytes().iter().any(u8::is_ascii_whitespace)
        }
        "PIPEWIRE_REMOTE" => is_safe_env_value(val) && !has_dot_segment(val.as_bytes()),
        "NVIDIA_DRIVER_CAPABILITIES" => {
            let b = val.as_bytes();
            !b.is_empty()
                && b.iter().all(|&c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b',')
                })
        }
        _ => false,
    }
}

fn selected_path(args: &RecordArgs) -> Result<PathBuf, CaptureError> {
    let path = if let Some(path) = &args.output {
        if path.as_os_str().is_empty() || path.as_os_str().as_bytes().ends_with(b"/") {
            return Err(CaptureError::Cli("missing recording filename".into()));
        }
        std::path::absolute(path)?
    } else {
        let videos = niridesk_fs::resolve_xdg_dir_strict("XDG_VIDEOS_DIR", "Videos")?;
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        videos
            .join("Recordings")
            .join(format!("Recording_{ms}.mp4"))
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        || path.to_str().is_none()
    {
        return Err(CaptureError::Cli(
            "recording needs a UTF-8 .mp4 filename".into(),
        ));
    }
    Ok(path)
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

    let encoder_available = ffmpeg_encoders_contains(&encoders_out, &sel.ffmpeg_encoder);
    let caps = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .map(|rt| rt.block_on(portal::probe()))
        .unwrap_or_default();
    let portal_screencast_available = caps.sources != 0;
    let portal_recording_available =
        encoder_available && portal_screencast_available && pipewire::available();

    RecordCheckReport {
        ffmpeg_available,
        encoder_available,
        backend: preflight::label(&sel).to_owned(),
        ffmpeg_encoder: sel.ffmpeg_encoder,
        render_node: sel.render_node,
        driver: sel.driver,
        requested_codec: sel.requested_codec,
        portal_screencast_available,
        portal_recording_available,
        portal_window_available: portal_recording_available && caps.window,
        available_source_types: caps.sources,
    }
}

/// Execute `niridesk-capture record` using a pinned source and a private encoder file.
pub fn execute_record(args: &RecordArgs) -> Result<RecordReport, CaptureError> {
    let _signals = signals::Handlers::install()?;
    let encoders_out = probe_ffmpeg_encoders()?;
    if STOP.load(Ordering::Relaxed) {
        return Err(CaptureError::Cancelled);
    }
    let output_path = selected_path(args)?;
    let managed = args.reviewed_parent.is_some();
    let pending = if let Some(expected) = args.reviewed_parent {
        if !args.json || !transport::owner_connected()? {
            return Err(CaptureError::Cancelled);
        }
        PendingStream::create_reviewed(&output_path, expected)?
    } else {
        PendingStream::create(&output_path)?
    };

    let mut source = source::Source::new(args, managed)?;
    let first_frame = source.next()?.ok_or(CaptureError::Cancelled)?;
    let width = first_frame.width;
    let height = first_frame.height;
    let fps = args.fps.clamp(1, 240);

    // The user can spend up to a minute in the source chooser. Enumerate
    // devices at the time of use, after runtime power state may have changed.
    let (render_node, driver) = discover_primary_render_node()
        .map(|(node, driver)| (Some(node), driver))
        .unwrap_or_default();
    let selection =
        select_encoder_backend(driver.as_deref(), &encoders_out, args.codec, render_node);
    let hardware = selection.backend != HardwareEncoderBackend::SoftwareX264;
    let mut spec = FfmpegRecordSpec {
        width,
        height,
        fps,
        output_path: "/proc/self/fd/1".into(),
        selection,
        include_desktop_audio: args.include_desktop_audio,
        include_microphone: args.include_microphone,
        desktop_audio_source: "@DEFAULT_MONITOR@".to_string(),
        microphone_source: "@DEFAULT_SOURCE@".to_string(),
    };
    preflight::choose(&mut spec, &encoders_out, managed)?;
    // Re-poll the original source after the blank test. Permission, the
    // connected display or its dimensions can change during initialization.
    let first_frame = if hardware {
        let fresh = source.next()?.ok_or(CaptureError::Cancelled)?;
        if (fresh.width, fresh.height) != (width, height) {
            return Err(CaptureError::Cancelled);
        }
        fresh
    } else {
        first_frame
    };
    pending.verify()?;
    let mut encoder = transport::Encoder::start(&spec, pending.file())?;
    let started_at = Instant::now();
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    if !encoder.send(&first_frame.pixels, &STOP)? {
        return Err(CaptureError::Cancelled);
    }
    let mut frames_written = 1;
    if managed {
        // Private controller channel only. An unacknowledged spawn is not
        // evidence that screencopy or the encoder accepted a single frame.
        std::io::stdout()
            .lock()
            .write_all(b"NIRIDESK_RECORD_READY_1\n")?;
    }
    let mut next = started_at + interval;
    while !STOP.load(Ordering::Relaxed) {
        if managed && !transport::owner_connected()? {
            break;
        }
        let now = Instant::now();
        if now < next {
            if !source.wait((next - now).min(Duration::from_millis(20)))? {
                break;
            }
            continue;
        }
        let frame = match source.next() {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(_) if STOP.load(Ordering::Relaxed) => break,
            Err(error) => return Err(error),
        };
        if (frame.width, frame.height) != (width, height) {
            // Preserve the verified prefix of a video when the compositor
            // renegotiates geometry. Never splice a second source or size.
            break;
        }
        if !encoder.send(&frame.pixels, &STOP)? {
            break;
        }
        frames_written += 1;
        let after = Instant::now();
        next = if after > next + interval {
            after + interval
        } else {
            next + interval
        };
    }

    let duration_ms = started_at.elapsed().as_millis() as u64;
    drop(source);
    encoder.finish()?;
    let length = movie::verify(pending.file(), frames_written, width, height)?;
    let published = pending.publish(length)?;
    Ok(RecordReport {
        output_path,
        backend: preflight::label(&spec.selection).to_owned(),
        ffmpeg_encoder: spec.selection.ffmpeg_encoder,
        frames_written,
        duration_ms,
        file_size_bytes: published.length,
        file_device: published.stamp.dev,
        file_inode: published.stamp.ino,
        file_modified: published.stamp.mtime,
        file_changed: published.stamp.ctime,
    })
}
