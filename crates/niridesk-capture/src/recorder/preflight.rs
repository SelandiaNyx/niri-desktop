//! Recording-only hardware verification. FFmpeg lists build-time codecs,
//! including ones the selected GPU cannot use. Try a sealed blank frame
//! with the real size before handing a single user pixel to that encoder.
//! No audio device is opened here. The read-only --check never enters here.

use super::{
    EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, STOP, ffmpeg_encoders_contains,
    movie, select_encoder_backend, transport,
};
use crate::child_group::{ChildGroup, anonymous_file, limit_child, seal};
use crate::error::CaptureError;
use std::{
    io,
    process::Stdio,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const BUDGET: Duration = Duration::from_secs(4);
const PER_ENCODER: Duration = Duration::from_millis(1750);
const MAX_OUTPUT: u64 = 2 * 1024 * 1024;

fn check_owner(managed: bool) -> io::Result<()> {
    if STOP.load(Ordering::Relaxed) || (managed && !transport::owner_connected()?) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "recording stopped",
        ));
    }
    Ok(())
}

fn sample(spec: &FfmpegRecordSpec, timeout: Duration, managed: bool) -> Result<(), CaptureError> {
    let mut blank = spec.clone();
    blank.include_microphone = false;
    blank.include_desktop_audio = false;
    // A new sparse memfd has zero-filled contents. The encoder can consume
    // its real stride without a second large allocation or a pipe writer.
    let input = anonymous_file("blank-frame")?;
    let len = u64::from(spec.width) * u64::from(spec.height);
    if len == 0 || len > 192 * 1024 * 1024 / 4 {
        return Err(CaptureError::Cancelled);
    }
    input.set_len(len * 4)?;
    seal(&input)?;
    let video = anonymous_file("probe-output")?;
    let mut command = transport::command(&blank)?;
    command
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(video.try_clone()?))
        .stderr(Stdio::null());
    limit_child(&mut command, MAX_OUTPUT);
    check_owner(managed)?;
    let status = ChildGroup::spawn(&mut command)?
        .finish_with(timeout, "video probe", || check_owner(managed))?;
    if !status.success() {
        return Err(CaptureError::CommandFailed("video probe rejected".into()));
    }
    seal(&video)?;
    movie::verify(&video, 1, blank.width, blank.height)?;
    Ok(())
}

/// Identify the actual software encoder for reports even when a legacy
/// consumer still uses SoftwareX264 as the software backend category.
pub(super) fn label(selection: &EncoderSelection) -> &'static str {
    match selection.ffmpeg_encoder.as_str() {
        "libx265" => "software_x265",
        "libsvtav1" => "software_av1",
        _ => selection.backend.as_str(),
    }
}

pub(super) fn choose(
    spec: &mut FfmpegRecordSpec,
    encoders: &str,
    managed: bool,
) -> Result<(), CaptureError> {
    let deadline = Instant::now() + BUDGET;
    select(spec, encoders, |candidate| {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        check_owner(managed)?;
        let success = sample(candidate, PER_ENCODER.min(remaining), managed).is_ok();
        check_owner(managed)?;
        Ok(success)
    })
}

fn select(
    spec: &mut FfmpegRecordSpec,
    encoders: &str,
    mut works: impl FnMut(&FfmpegRecordSpec) -> Result<bool, CaptureError>,
) -> Result<(), CaptureError> {
    let requested = spec.selection.requested_codec;
    let mut allowed = encoders.to_string();
    // Remove only the encoder that failed. Reuse the production priority
    // list, never redirect a fallback attempt to a different GPU.
    for _ in 0..3 {
        if spec.selection.backend == HardwareEncoderBackend::SoftwareX264 {
            break;
        }
        if works(spec)? {
            return Ok(());
        }
        let failed = &spec.selection.ffmpeg_encoder;
        allowed = allowed
            .lines()
            .filter(|l| l.split_whitespace().nth(1) != Some(failed.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        spec.selection = select_encoder_backend(
            spec.selection.driver.as_deref(),
            &allowed,
            requested,
            spec.selection.render_node.clone(),
        );
    }
    let software = select_encoder_backend(None, encoders, requested, None);
    if !ffmpeg_encoders_contains(encoders, &software.ffmpeg_encoder) {
        return Err(CaptureError::CommandFailed("no compatible encoder".into()));
    }
    spec.selection = software;
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
