//! Numeric DRM render-node discovery, vendor-strict encoder selection, and `ffmpeg` argv builder.
//!
//! What this file owns:
//! - Numeric `renderD<N>` enumeration preferring `boot_vga=1` without hardcoding PCI BDFs.
//! - Encoder selection ensuring NVENC is chosen ONLY when the active driver is `nvidia` (non-NVIDIA
//!   and headless hosts cleanly fall back to `SoftwareX264` instead of failing on `libnvidia-encode`).
//! - Option-injection-safe `ffmpeg` argv generation guarding leading-`-` paths and audio sources.
//! - Headless synthetic 2-frame MP4 self-test.
//!
//! What this file does NOT own: pipe draining or process waiting (`process_utils.rs`).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_SYSFS_ATTR_BYTES: usize = 4 * 1024;
const MAX_UEVENT_BYTES: usize = 64 * 1024;

/// Read a sysfs UTF-8 attribute up to `max_bytes` without `O_NOFOLLOW` or pre-read
/// `metadata().len()` checks (Linux sysfs reports `st_size = 4096`).
fn read_string_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
    let file = File::open(path)?;
    let limit = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds bounded read limit",
        ));
    }
    String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

use super::process_utils::{
    MAX_FFMPEG_STDERR_BYTES, SANITIZED_PATH, drain_stream_tail_bounded, resolve_bin_in_abs_path,
    wait_child_bounded,
};
use super::{EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, RecordCodecArg};
use crate::error::CaptureError;

/// Dynamically discover the primary DRM render node (`/dev/dri/renderD*`) and its kernel driver.
pub fn discover_primary_render_node() -> Option<(PathBuf, Option<String>)> {
    discover_render_node_in(Path::new("/dev/dri"), Path::new("/sys/class/drm"))
}

/// Testable render-node enumerator scanning numerically sorted `renderD*` entries in `dri_dir`.
pub fn discover_render_node_in(
    dri_dir: &Path,
    sysfs_drm: &Path,
) -> Option<(PathBuf, Option<String>)> {
    let entries = fs::read_dir(dri_dir).ok()?;
    let mut nodes: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("renderD") {
            continue;
        }
        let num = name
            .strip_prefix("renderD")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        nodes.push((num, name, entry.path()));
    }
    nodes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut fallback: Option<(PathBuf, Option<String>)> = None;
    for (_, name, path) in nodes {
        let dev_dir = sysfs_drm.join(&name).join("device");
        let driver = read_driver_basename(&dev_dir);
        let is_boot_vga = read_string_bounded(&dev_dir.join("boot_vga"), MAX_SYSFS_ATTR_BYTES)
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
    if let Ok(uevent) = read_string_bounded(&device_dir.join("uevent"), MAX_UEVENT_BYTES) {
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

fn pick_vaapi_encoder(ffmpeg_encoders_out: &str, codec: RecordCodecArg) -> Option<&'static str> {
    let order: &[&str] = match codec {
        RecordCodecArg::Auto | RecordCodecArg::Av1 => &["av1_vaapi", "hevc_vaapi", "h264_vaapi"],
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
        RecordCodecArg::Auto | RecordCodecArg::Av1 => &["av1_nvenc", "hevc_nvenc", "h264_nvenc"],
        RecordCodecArg::Hevc => &["hevc_nvenc", "h264_nvenc"],
        RecordCodecArg::H264 => &["h264_nvenc"],
    };
    order
        .iter()
        .copied()
        .find(|enc| ffmpeg_encoders_contains(ffmpeg_encoders_out, enc))
}

/// Select the optimal hardware encoder (`VA-API` / `NVENC`) with clean `libx264` fallback.
///
/// NVENC is selected ONLY when the active kernel driver is `nvidia`, preventing Arch's
/// NVENC-enabled `ffmpeg` build from crashing on Intel, AMD, or headless hosts.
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

fn safe_ffmpeg_output_arg(path: &Path) -> String {
    let s = path.to_string_lossy();
    let has_protocol_prefix = s
        .split(['/', '?'])
        .next()
        .is_some_and(|first| first.contains(':'));
    if s.starts_with('-') || has_protocol_prefix {
        format!("./{s}")
    } else {
        s.into_owned()
    }
}

fn safe_pulse_source_arg(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || crate::sanitize::is_bidi_or_invisible_format(ch))
    {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Build the exact `ffmpeg` argv for streaming raw `bgr0` frames from `pipe:0` into an MP4 file.
pub fn build_ffmpeg_record_args(spec: &FfmpegRecordSpec) -> Vec<String> {
    let fps_str = spec.fps.clamp(1, 240).to_string();
    let size_str = format!("{}x{}", spec.width.max(2), spec.height.max(2));
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
    ];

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
            safe_pulse_source_arg(&spec.desktop_audio_source, "@DEFAULT_MONITOR@"),
        ]);
    }
    if has_mic {
        args.extend([
            "-thread_queue_size".to_string(),
            "1024".to_string(),
            "-f".to_string(),
            "pulse".to_string(),
            "-i".to_string(),
            safe_pulse_source_arg(&spec.microphone_source, "@DEFAULT_SOURCE@"),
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
        safe_ffmpeg_output_arg(&spec.output_path),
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
    let ffmpeg_bin = resolve_bin_in_abs_path("ffmpeg").ok_or_else(|| {
        CaptureError::CommandFailed("ffmpeg spawn failed: ffmpeg not found in PATH".into())
    })?;
    let mut child = Command::new(&ffmpeg_bin)
        .args(&args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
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
    use std::os::unix::fs::symlink;

    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn read_string_bounded_enforces_limit_utf8_and_follows_symlinks() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "niridesk-cap-disc-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let tmp = TempDirGuard(dir);

        let boot = tmp.0.join("boot_vga");
        fs::write(&boot, "1\n").expect("write boot_vga");
        assert_eq!(read_string_bounded(&boot, 2).expect("exact limit"), "1\n");

        let err = read_string_bounded(&boot, 1).expect_err("oversize must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let bad_utf8 = tmp.0.join("bad_utf8");
        fs::write(&bad_utf8, [0xc3, 0x28]).expect("write bad utf8");
        let err = read_string_bounded(&bad_utf8, 16).expect_err("invalid utf8 must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let link = tmp.0.join("boot_vga_link");
        symlink(&boot, &link).expect("create symlink");
        assert_eq!(
            read_string_bounded(&link, MAX_SYSFS_ATTR_BYTES).expect("symlink must follow"),
            "1\n"
        );
    }
}
