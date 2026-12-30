//! Headless two-frame H.264 encoder check. Only explicit descriptors cross exec.
//! Never pass a desktop, device or user-selected filename to this probe. Interactive
//! recordings have their own process, output and cancellation policy.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::child_group::{ChildGroup, anonymous_file, limit_child, seal};
use niridesk_wayland::virtual_input::create_memfd_with_bytes;

use super::process_utils::{SANITIZED_PATH, resolve_bin_in_abs_path};
use super::{
    EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, RecordCodecArg, to_descriptor,
};
use crate::error::CaptureError;

mod sample;
#[cfg(test)]
mod tests;

const MAX_OUTPUT: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Verify the local encoder without opening a display or querying GPU capabilities.
pub fn verify_synthetic_encode_mp4() -> Result<u64, CaptureError> {
    let ffmpeg = resolve_bin_in_abs_path("ffmpeg")
        .ok_or_else(|| CaptureError::MissingTool("ffmpeg".into()))?;
    encode(Command::new(ffmpeg), TIMEOUT)
}

fn encode(mut cmd: Command, timeout: Duration) -> Result<u64, CaptureError> {
    let spec = FfmpegRecordSpec {
        width: 64,
        height: 64,
        fps: 30,
        output_path: "/proc/self/fd/1".into(),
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
    let args = to_descriptor(&spec);

    // A pipe can fill before the wait deadline starts. The frame data is
    // small, fixed and immutable, so no writer, reader or join is necessary.
    let input = create_memfd_with_bytes(c"capture-frames", &[0x66; 64 * 64 * 4 * 2])?;
    let output = anonymous_file("capture-mp4")?;
    let errors = anonymous_file("capture-diagnostics")?;
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(errors.try_clone()?));
    limit_child(&mut cmd, MAX_OUTPUT);
    let status = ChildGroup::spawn(&mut cmd)?.finish(timeout, "ffmpeg synthetic encode")?;
    if !status.success() {
        return Err(CaptureError::CommandFailed(format!(
            "ffmpeg synthetic encode ({status}){}",
            diagnostic(&errors)
        )));
    }

    // Stop any inherited writable descriptors before trusting the length.
    // Refuse active writable mappings and attempts to sabotage sealing.
    seal(&output)?;
    let len = output.metadata()?.len();
    if !(1..=MAX_OUTPUT).contains(&len) {
        return Err(CaptureError::CommandFailed(
            "invalid synthetic MP4 length".into(),
        ));
    }
    let mut bytes = vec![0; len as usize];
    output.read_exact_at(&mut bytes, 0)?;
    if !sample::two_frames(&bytes) {
        return Err(CaptureError::CommandFailed(
            "invalid two-frame MP4 sample".into(),
        ));
    }
    Ok(len)
}

fn diagnostic(file: &File) -> String {
    // Bounded read from our regular memfd. A descendant retaining stderr
    // cannot hold this probe open. Drop terminal controls and bidi overrides.
    let mut bytes = [0; 512];
    let n = file.read_at(&mut bytes, 0).unwrap_or_default();
    let text: String = String::from_utf8_lossy(&bytes[..n])
        .chars()
        .filter(|&c| !c.is_control() && !crate::sanitize::is_bidi_or_invisible_format(c))
        .collect();
    if text.trim().is_empty() {
        String::new()
    } else {
        format!(" {}", text.trim())
    }
}
