//! Dynamic DRM render-node discovery, GPU/software encoder selection, and `ffmpeg` CLI builder
//! for the pure-Rust `niridesk-capture record` screen recorder.
//!
//! - **What this file owns**:
//!   - [`RecordTargetArg`] and [`RecordCodecArg`] CLI enums shared by `cli.rs` and `recorder/mod.rs`.
//!   - Zero-hardcoding DRM render-node enumeration ([`discover_primary_render_node`],
//!     [`discover_render_node_in`]) reading `/dev/dri/renderD*` and `/sys/class/drm/*/device`.
//!   - Encoder capability parser ([`select_encoder_backend`]) selecting VA-API (`xe`/`i915`/`amdgpu`),
//!     NVENC (`nvidia`), or `libx264` software fallback based on real `ffmpeg -encoders` output.
//!   - Pure [`build_ffmpeg_record_args`] generator and headless [`verify_synthetic_encode_mp4`].
//! - **Explicitly does NOT own**: Wayland screencopy frame loop (`mod.rs`), XDG Desktop Portal
//!   ScreenCast D-Bus handshake (`portal.rs`), or Studio UI widgets.
//! - **Hardware portability & safety boundaries**: Never hardcodes PCI BDF addresses, render-node
//!   indices, GPU vendors, or connector names. Works across Intel, AMD, NVIDIA, hybrid multi-GPU,
//!   and headless/VM environments with graceful software fallback.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

pub(super) const MAX_FFMPEG_STDERR_BYTES: usize = 64 * 1024;
const MAX_FFMPEG_PROBE_STDOUT_BYTES: usize = 2 * 1024 * 1024;

/// Drain `reader` completely to EOF so a child process never blocks on a full OS pipe buffer,
/// while retaining at most the trailing `max_bytes` bytes in memory.
pub(super) fn drain_stream_tail_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut chunk = [0_u8; 4096];
    let mut tail = Vec::<u8>::with_capacity(max_bytes.min(8192));
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if max_bytes == 0 {
                    continue;
                }
                if n >= max_bytes {
                    tail.clear();
                    tail.extend_from_slice(&chunk[n - max_bytes..n]);
                } else {
                    tail.extend_from_slice(&chunk[..n]);
                    if tail.len() > max_bytes.saturating_mul(2) {
                        let keep_from = tail.len() - max_bytes;
                        tail.drain(..keep_from);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if tail.len() > max_bytes {
        let keep_from = tail.len() - max_bytes;
        tail.drain(..keep_from);
    }
    tail
}

fn kill_process_group_and_reap(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        // SAFETY: Child was spawned with `process_group(0)`, so `-pid` targets only the isolated
        // child process group (the child plus any descendants).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Wait for `child` up to `timeout`, killing its isolated process group and reaping on timeout
/// or wait error so background helpers never hang or leave zombies.
pub(super) fn wait_child_bounded(
    child: &mut Child,
    timeout: Duration,
    label: &str,
) -> Result<ExitStatus, CaptureError> {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    kill_process_group_and_reap(child);
                    return Err(CaptureError::CommandFailed(format!(
                        "{label} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                let elapsed = now.saturating_duration_since(started);
                let step = if elapsed < Duration::from_millis(50) {
                    Duration::from_millis(5)
                } else if elapsed < Duration::from_millis(250) {
                    Duration::from_millis(15)
                } else {
                    Duration::from_millis(25)
                };
                thread::sleep(step);
            }
            Err(err) => {
                kill_process_group_and_reap(child);
                return Err(CaptureError::Io(err));
            }
        }
    }
}

/// Recording target mode requested on the `niridesk-capture record` command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordTargetArg {
    /// Capture primary/first Wayland output (`zwlr_screencopy_manager_v1`).
    Screen,
    /// Acquire stream authorization via XDG Desktop Portal ScreenCast (`org.freedesktop.portal.ScreenCast`).
    Portal,
    /// Capture the currently focused Niri window region via `SnapSolver` + `zwlr_screencopy_manager_v1`.
    FocusedWindow,
    /// Capture a named Wayland connector output (e.g. `"HDMI-A-1"` or `"eDP-1"`).
    Output(String),
}

impl RecordTargetArg {
    pub fn from_cli_str(raw: &str) -> Self {
        match raw.trim() {
            "screen" | "all" => Self::Screen,
            "portal" => Self::Portal,
            "focused" | "window" => Self::FocusedWindow,
            other => Self::Output(other.to_string()),
        }
    }

    pub fn as_cli_str(&self) -> &str {
        match self {
            Self::Screen => "screen",
            Self::Portal => "portal",
            Self::FocusedWindow => "focused",
            Self::Output(name) => name.as_str(),
        }
    }
}

/// Requested output video codec.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordCodecArg {
    #[default]
    Auto,
    Av1,
    Hevc,
    H264,
}

impl RecordCodecArg {
    pub fn from_cli_str(raw: &str) -> Result<Self, CaptureError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "av1" => Ok(Self::Av1),
            "hevc" | "h265" => Ok(Self::Hevc),
            "h264" | "avc" => Ok(Self::H264),
            other => Err(CaptureError::Cli(format!(
                "invalid --codec '{other}' (expected auto, av1, hevc, or h264)"
            ))),
        }
    }

    pub const fn as_cli_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }
}

/// Resolved hardware or software encoding backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareEncoderBackend {
    Vaapi,
    Nvenc,
    SoftwareX264,
}

impl HardwareEncoderBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vaapi => "vaapi",
            Self::Nvenc => "nvenc",
            Self::SoftwareX264 => "software_x264",
        }
    }
}

/// Complete encoder selection emitted by [`select_encoder_backend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderSelection {
    pub backend: HardwareEncoderBackend,
    pub ffmpeg_encoder: String,
    pub render_node: Option<PathBuf>,
    pub driver: Option<String>,
    pub requested_codec: RecordCodecArg,
}

/// Pure specification used to render an `ffmpeg` recording command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegRecordSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output_path: PathBuf,
    pub selection: EncoderSelection,
    pub include_desktop_audio: bool,
    pub include_microphone: bool,
    pub desktop_audio_source: String,
    pub microphone_source: String,
}

/// Dynamically discover the primary DRM render node (`/dev/dri/renderD*`) and its kernel driver.
pub fn discover_primary_render_node() -> Option<(PathBuf, Option<String>)> {
    discover_render_node_in(Path::new("/dev/dri"), Path::new("/sys/class/drm"))
}

/// Testable render-node enumerator scanning sorted `renderD*` entries in `dri_dir`.
pub fn discover_render_node_in(
    dri_dir: &Path,
    sysfs_drm: &Path,
) -> Option<(PathBuf, Option<String>)> {
    let entries = fs::read_dir(dri_dir).ok()?;
    let mut nodes: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("renderD") {
            continue;
        }
        nodes.push((name, entry.path()));
    }
    nodes.sort_by(|a, b| a.0.cmp(&b.0));

    let mut fallback: Option<(PathBuf, Option<String>)> = None;
    for (name, path) in nodes {
        let dev_dir = sysfs_drm.join(&name).join("device");
        let driver = read_driver_basename(&dev_dir);
        let is_boot_vga = fs::read_to_string(dev_dir.join("boot_vga"))
            .ok()
            .is_some_and(|v| v.trim() == "1");
        if is_boot_vga {
            return Some((path, driver));
        }
        if fallback.is_none() {
            fallback = Some((path, driver));
        }
    }
    fallback
}

fn read_driver_basename(device_dir: &Path) -> Option<String> {
    if let Ok(target) = fs::read_link(device_dir.join("driver"))
        && let Some(base) = target.file_name()
    {
        let s = base.to_string_lossy().trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    if let Ok(uevent) = fs::read_to_string(device_dir.join("uevent")) {
        for line in uevent.lines() {
            if let Some(rest) = line.strip_prefix("DRIVER=") {
                let s = rest.trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

/// Check whether `ffmpeg -hide_banner -encoders` advertises a given encoder name as a whole token.
pub fn ffmpeg_encoders_contains(ffmpeg_encoders_out: &str, encoder: &str) -> bool {
    ffmpeg_encoders_out.lines().any(|line| {
        let mut parts = line.split_whitespace();
        let _flags = parts.next();
        parts.next() == Some(encoder)
    })
}

/// Query installed `ffmpeg` encoders via `ffmpeg -hide_banner -encoders` with bounded pipes
/// and timeout.
pub fn probe_ffmpeg_encoders() -> Result<String, CaptureError> {
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CaptureError::MissingTool("ffmpeg".into())
            } else {
                CaptureError::Io(err)
            }
        })?;

    let stdout_handle = child.stdout.take().and_then(|mut stdout| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-probe-out".to_string())
            .spawn(move || -> Vec<u8> {
                let mut buf = Vec::new();
                let _ = (&mut stdout)
                    .take(MAX_FFMPEG_PROBE_STDOUT_BYTES as u64)
                    .read_to_end(&mut buf);
                // Drain any excess bytes so `ffmpeg` never blocks on a full stdout pipe.
                let mut sink = [0_u8; 4096];
                loop {
                    match stdout.read(&mut sink) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                buf
            })
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-probe-err".to_string())
            .spawn(move || drain_stream_tail_bounded(stderr, MAX_FFMPEG_STDERR_BYTES))
            .ok()
    });

    let status_res = wait_child_bounded(&mut child, Duration::from_secs(5), "ffmpeg -encoders");
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let status = status_res?;
    if !status.success() {
        return Err(CaptureError::CommandFailed(
            String::from_utf8_lossy(&stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

fn pick_vaapi_encoder(ffmpeg_encoders_out: &str, codec: RecordCodecArg) -> Option<&'static str> {
    let order: &[&str] = match codec {
        RecordCodecArg::Auto => &["av1_vaapi", "hevc_vaapi", "h264_vaapi"],
        RecordCodecArg::Av1 => &["av1_vaapi", "hevc_vaapi", "h264_vaapi"],
        RecordCodecArg::Hevc => &["hevc_vaapi", "h264_vaapi"],
        RecordCodecArg::H264 => &["h264_vaapi"],
    };
    order
        .iter()
        .copied()
        .find(|enc| ffmpeg_encoders_contains(ffmpeg_encoders_out, enc))
}

fn pick_nvenc_encoder(ffmpeg_encoders_out: &str, codec: RecordCodecArg) -> Option<&'static str> {
    let order: &[&str] = match codec {
        RecordCodecArg::Auto => &["av1_nvenc", "hevc_nvenc", "h264_nvenc"],
        RecordCodecArg::Av1 => &["av1_nvenc", "hevc_nvenc", "h264_nvenc"],
        RecordCodecArg::Hevc => &["hevc_nvenc", "h264_nvenc"],
        RecordCodecArg::H264 => &["h264_nvenc"],
    };
    order
        .iter()
        .copied()
        .find(|enc| ffmpeg_encoders_contains(ffmpeg_encoders_out, enc))
}

/// Select the optimal hardware encoder (`VA-API` / `NVENC`) with clean `libx264` fallback.
pub fn select_encoder_backend(
    driver: Option<&str>,
    ffmpeg_encoders_out: &str,
    codec: RecordCodecArg,
    render_node: Option<PathBuf>,
) -> EncoderSelection {
    let driver_norm = driver.map(|s| s.trim().to_ascii_lowercase());
    let prefers_nvenc = matches!(driver_norm.as_deref(), Some("nvidia"));

    if prefers_nvenc
        && let Some(enc) = pick_nvenc_encoder(ffmpeg_encoders_out, codec)
    {
        return EncoderSelection {
            backend: HardwareEncoderBackend::Nvenc,
            ffmpeg_encoder: enc.to_string(),
            render_node,
            driver: driver_norm,
            requested_codec: codec,
        };
    }

    if !prefers_nvenc
        && render_node.is_some()
        && let Some(enc) = pick_vaapi_encoder(ffmpeg_encoders_out, codec)
    {
        return EncoderSelection {
            backend: HardwareEncoderBackend::Vaapi,
            ffmpeg_encoder: enc.to_string(),
            render_node,
            driver: driver_norm,
            requested_codec: codec,
        };
    }

    if let Some(enc) = pick_nvenc_encoder(ffmpeg_encoders_out, codec) {
        return EncoderSelection {
            backend: HardwareEncoderBackend::Nvenc,
            ffmpeg_encoder: enc.to_string(),
            render_node,
            driver: driver_norm,
            requested_codec: codec,
        };
    }

    let sw_enc = match codec {
        RecordCodecArg::Hevc if ffmpeg_encoders_contains(ffmpeg_encoders_out, "libx265") => {
            "libx265"
        }
        RecordCodecArg::Av1 if ffmpeg_encoders_contains(ffmpeg_encoders_out, "libsvtav1") => {
            "libsvtav1"
        }
        _ => "libx264",
    };
    EncoderSelection {
        backend: HardwareEncoderBackend::SoftwareX264,
        ffmpeg_encoder: sw_enc.to_string(),
        render_node,
        driver: driver_norm,
        requested_codec: codec,
    }
}

/// Build the exact `ffmpeg` argv for streaming raw `bgr0` frames from `pipe:0` into an MP4 file.
pub fn build_ffmpeg_record_args(spec: &FfmpegRecordSpec) -> Vec<String> {
    let fps_str = spec.fps.clamp(1, 240).to_string();
    let size_str = format!("{}x{}", spec.width.max(2), spec.height.max(2));
    let mut args = vec!["-hide_banner".to_string(), "-loglevel".to_string(), "error".to_string()];

    if spec.selection.backend == HardwareEncoderBackend::Vaapi
        && let Some(ref node) = spec.selection.render_node
    {
        args.push("-vaapi_device".to_string());
        args.push(node.to_string_lossy().into_owned());
    }

    args.extend([
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "bgr0".to_string(),
        "-s".to_string(),
        size_str,
        "-framerate".to_string(),
        fps_str,
        "-i".to_string(),
        "pipe:0".to_string(),
    ]);

    let has_desktop = spec.include_desktop_audio;
    let has_mic = spec.include_microphone;
    if has_desktop {
        args.extend([
            "-thread_queue_size".to_string(),
            "1024".to_string(),
            "-f".to_string(),
            "pulse".to_string(),
            "-i".to_string(),
            spec.desktop_audio_source.clone(),
        ]);
    }
    if has_mic {
        args.extend([
            "-thread_queue_size".to_string(),
            "1024".to_string(),
            "-f".to_string(),
            "pulse".to_string(),
            "-i".to_string(),
            spec.microphone_source.clone(),
        ]);
    }

    if has_desktop && has_mic {
        args.extend([
            "-filter_complex".to_string(),
            "[1:a][2:a]amix=inputs=2:duration=longest:dropout_transition=2[aout]".to_string(),
            "-map".to_string(),
            "0:v".to_string(),
            "-map".to_string(),
            "[aout]".to_string(),
        ]);
    } else if has_desktop || has_mic {
        args.extend([
            "-map".to_string(),
            "0:v".to_string(),
            "-map".to_string(),
            "1:a".to_string(),
        ]);
    }

    match spec.selection.backend {
        HardwareEncoderBackend::Vaapi => {
            args.extend([
                "-vf".to_string(),
                "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=nv12,hwupload".to_string(),
                "-c:v".to_string(),
                spec.selection.ffmpeg_encoder.clone(),
                "-qp".to_string(),
                "20".to_string(),
            ]);
        }
        HardwareEncoderBackend::Nvenc => {
            args.extend([
                "-vf".to_string(),
                "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p".to_string(),
                "-c:v".to_string(),
                spec.selection.ffmpeg_encoder.clone(),
                "-preset".to_string(),
                "p4".to_string(),
                "-cq".to_string(),
                "20".to_string(),
            ]);
        }
        HardwareEncoderBackend::SoftwareX264 => {
            args.extend([
                "-vf".to_string(),
                "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p".to_string(),
                "-c:v".to_string(),
                spec.selection.ffmpeg_encoder.clone(),
            ]);
            if spec.selection.ffmpeg_encoder == "libx264"
                || spec.selection.ffmpeg_encoder == "libx265"
            {
                args.extend([
                    "-preset".to_string(),
                    "veryfast".to_string(),
                    "-crf".to_string(),
                    "22".to_string(),
                ]);
            }
        }
    }

    if has_desktop || has_mic {
        args.extend([
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
        ]);
    }

    args.extend([
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-y".to_string(),
        spec.output_path.to_string_lossy().into_owned(),
    ]);
    args
}

/// Encode a tiny 2-frame synthetic `64x64` `bgr0` clip to verify the local `ffmpeg` pipeline
/// end-to-end without requiring Wayland or GPU hardware access.
pub fn verify_synthetic_encode_mp4() -> Result<u64, CaptureError> {
    struct TempFileGuard(PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let base_dir = crate::output::private_runtime_or_temp_dir("capture-rec-selftest")?;
    let out_guard = TempFileGuard(base_dir.join(format!(
        "niridesk-capture-rec-selftest-{}-{nonce}.mp4",
        std::process::id()
    )));
    let out_path = out_guard.0.clone();

    let spec = FfmpegRecordSpec {
        width: 64,
        height: 64,
        fps: 30,
        output_path: out_path.clone(),
        selection: EncoderSelection {
            backend: HardwareEncoderBackend::SoftwareX264,
            ffmpeg_encoder: "libx264".to_string(),
            render_node: None,
            driver: None,
            requested_codec: RecordCodecArg::H264,
        },
        include_desktop_audio: false,
        include_microphone: false,
        desktop_audio_source: String::new(),
        microphone_source: String::new(),
    };
    let args = build_ffmpeg_record_args(&spec);
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| CaptureError::CommandFailed(format!("ffmpeg spawn failed: {e}")))?;

    // Drain stderr concurrently BEFORE writing frames so `ffmpeg` never blocks on a full pipe.
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-selftest-err".to_string())
            .spawn(move || drain_stream_tail_bounded(stderr, MAX_FFMPEG_STDERR_BYTES))
            .ok()
    });

    let frame = vec![0x66_u8; 64 * 64 * 4];
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&frame);
        let _ = stdin.write_all(&frame);
    }
    let status_res = wait_child_bounded(
        &mut child,
        Duration::from_secs(10),
        "ffmpeg synthetic encode",
    );
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let status = status_res?;
    if !status.success() {
        return Err(CaptureError::CommandFailed(
            String::from_utf8_lossy(&stderr).trim().to_string(),
        ));
    }
    let bytes = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    if bytes == 0 {
        return Err(CaptureError::CommandFailed(
            "synthetic MP4 output was empty".into(),
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOCK_ENCODERS: &str = "\
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D av1_vaapi            AV1 (VAAPI) (codec av1)
 V....D libx264              libx264 H.264 (codec h264)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V....D hevc_vaapi           H.265/HEVC (VAAPI) (codec hevc)
";

    #[test]
    fn discovers_render_node_dynamically_preferring_boot_vga() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-rec-drm-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let dri = tmp.join("dri");
        let sys = tmp.join("drm");
        fs::create_dir_all(&dri).unwrap();
        fs::create_dir_all(sys.join("renderD128/device")).unwrap();
        fs::create_dir_all(sys.join("renderD129/device")).unwrap();
        fs::write(dri.join("renderD128"), "").unwrap();
        fs::write(dri.join("renderD129"), "").unwrap();
        fs::write(sys.join("renderD128/device/uevent"), "DRIVER=amdgpu\n").unwrap();
        fs::write(sys.join("renderD128/device/boot_vga"), "0\n").unwrap();
        fs::write(sys.join("renderD129/device/uevent"), "DRIVER=xe\n").unwrap();
        fs::write(sys.join("renderD129/device/boot_vga"), "1\n").unwrap();

        let found = discover_render_node_in(&dri, &sys).expect("render node discovered");
        assert_eq!(found.0, dri.join("renderD129"));
        assert_eq!(found.1.as_deref(), Some("xe"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn selects_vaapi_nvenc_and_software_fallbacks_cleanly() {
        let node = Some(PathBuf::from("/dev/dri/renderD128"));
        let intel = select_encoder_backend(Some("xe"), MOCK_ENCODERS, RecordCodecArg::Auto, node.clone());
        assert_eq!(intel.backend, HardwareEncoderBackend::Vaapi);
        assert_eq!(intel.ffmpeg_encoder, "av1_vaapi");

        let amd = select_encoder_backend(Some("amdgpu"), MOCK_ENCODERS, RecordCodecArg::Hevc, node.clone());
        assert_eq!(amd.backend, HardwareEncoderBackend::Vaapi);
        assert_eq!(amd.ffmpeg_encoder, "hevc_vaapi");

        let nv = select_encoder_backend(Some("nvidia"), MOCK_ENCODERS, RecordCodecArg::H264, node);
        assert_eq!(nv.backend, HardwareEncoderBackend::Nvenc);
        assert_eq!(nv.ffmpeg_encoder, "h264_nvenc");

        let sw = select_encoder_backend(None, " V....D libx264 libx264\n", RecordCodecArg::Av1, None);
        assert_eq!(sw.backend, HardwareEncoderBackend::SoftwareX264);
        assert_eq!(sw.ffmpeg_encoder, "libx264");
    }

    #[test]
    fn builds_ffmpeg_args_with_dual_audio_amix_and_vaapi_device() {
        let spec = FfmpegRecordSpec {
            width: 1920,
            height: 1080,
            fps: 60,
            output_path: PathBuf::from("/tmp/out.mp4"),
            selection: EncoderSelection {
                backend: HardwareEncoderBackend::Vaapi,
                ffmpeg_encoder: "av1_vaapi".to_string(),
                render_node: Some(PathBuf::from("/dev/dri/renderD128")),
                driver: Some("xe".to_string()),
                requested_codec: RecordCodecArg::Av1,
            },
            include_desktop_audio: true,
            include_microphone: true,
            desktop_audio_source: "@DEFAULT_MONITOR@".to_string(),
            microphone_source: "@DEFAULT_SOURCE@".to_string(),
        };
        let args = build_ffmpeg_record_args(&spec);
        assert!(args.windows(2).any(|w| w == ["-vaapi_device", "/dev/dri/renderD128"]));
        assert!(args.windows(2).any(|w| w == ["-pix_fmt", "bgr0"]));
        assert!(args.iter().any(|a| a.contains("amix=inputs=2")));
        assert!(args.windows(2).any(|w| w == ["-movflags", "+faststart"]));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mp4"));
    }

    #[test]
    fn drain_stream_tail_bounded_drains_large_stream_and_keeps_tail() {
        let sentinel = b"END-SENTINEL-OK";
        let mut payload = vec![b'x'; 160 * 1024];
        payload.extend_from_slice(sentinel);
        let max_bytes = 64 * 1024;
        let drained = drain_stream_tail_bounded(std::io::Cursor::new(&payload), max_bytes);
        assert_eq!(drained.len(), max_bytes);
        assert!(drained.ends_with(sentinel));
    }

    #[test]
    fn wait_child_bounded_kills_hung_process_group_on_timeout() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn sleep 30");
        let started = Instant::now();
        let res = wait_child_bounded(&mut child, Duration::from_millis(150), "test-sleep");
        assert!(started.elapsed() < Duration::from_secs(2));
        match res {
            Err(CaptureError::CommandFailed(msg)) => assert!(msg.contains("timed out"), "{msg}"),
            other => panic!("expected timeout error, got {other:?}"),
        }
    }
}
