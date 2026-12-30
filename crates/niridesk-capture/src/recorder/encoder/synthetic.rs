//! Headless two-frame H.264 encoder check. Only explicit descriptors cross exec.
//! Never pass a desktop, device or user-selected filename to this probe. Interactive
//! recordings have their own process, output and cancellation policy.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use niridesk_wayland::virtual_input::create_memfd_with_bytes;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::io::Errno;
use rustix::process::{
    Pid, Resource, Rlimit, Signal, WaitId, WaitIdOptions, getrlimit, kill_process_group, setrlimit,
    waitid,
};

use super::process_utils::{SANITIZED_PATH, resolve_bin_in_abs_path};
use super::{
    EncoderSelection, FfmpegRecordSpec, HardwareEncoderBackend, RecordCodecArg,
    build_ffmpeg_record_args,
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
    let mut args = build_ffmpeg_record_args(&spec);
    // The regular muxer infers MP4 from the extension. Here a seekable
    // inherited file lets +faststart reopen the same anonymous inode.
    let path = args
        .pop()
        .filter(|value| value == "/proc/self/fd/1")
        .ok_or_else(|| CaptureError::SelfTest("missing synthetic MP4 target".into()))?;
    args.extend(["-f".to_string(), "mp4".to_string(), path]);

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
    limit_child(&mut cmd);
    let status = Probe::spawn(&mut cmd)?.finish(timeout)?;
    if !status.success() {
        return Err(CaptureError::CommandFailed(format!(
            "ffmpeg synthetic encode ({status}){}",
            diagnostic(&errors)
        )));
    }

    // Stop any inherited writable descriptors before trusting the length.
    // Refuse active writable mappings and attempts to sabotage sealing.
    fcntl_add_seals(
        &output,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )
    .map_err(io::Error::from)?;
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

fn anonymous_file(name: &str) -> io::Result<File> {
    Ok(memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?.into())
}

fn limit_child(command: &mut Command) {
    // Apply the smaller of the inherited and probe limits to each writable
    // file, including stderr. Never alter the caller's resource limits.
    let max = getrlimit(Resource::Fsize)
        .current
        .unwrap_or(MAX_OUTPUT)
        .min(MAX_OUTPUT);
    let limit = Rlimit {
        current: Some(max),
        maximum: Some(max),
    };
    // SAFETY: the closure copies a precomputed value and only issues the
    // Linux rlimit syscall. No allocation, locks or diagnostics after fork.
    unsafe {
        command.pre_exec(move || setrlimit(Resource::Fsize, limit).map_err(io::Error::from));
    }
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

/// Retain the unreaped process group leader until all its helpers have been
/// signalled. A reaped numeric PID could already belong to another process.
struct Probe {
    child: Child,
    active: bool,
}

impl Probe {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        Ok(Self {
            child: command.process_group(0).spawn()?,
            active: true,
        })
    }

    fn finish(mut self, timeout: Duration) -> Result<ExitStatus, CaptureError> {
        let start = Instant::now();
        let id = Pid::from_child(&self.child);
        let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        loop {
            match waitid(WaitId::Pid(id), opts) {
                Ok(Some(_)) => return Ok(self.stop_and_reap()?),
                Ok(None) | Err(Errno::INTR) => {}
                Err(err) => {
                    // Another reaper would invalidate the group identity.
                    if err == Errno::CHILD {
                        self.active = false;
                    }
                    return Err(CaptureError::Io(err.into()));
                }
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(CaptureError::CommandFailed(format!(
                    "ffmpeg synthetic encode timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }

    fn stop_and_reap(&mut self) -> io::Result<ExitStatus> {
        // Only our dedicated group, created before exec, is eligible. The
        // leader stays waitable until this call, even on normal termination.
        let result = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        if result.is_err() {
            let _ = self.child.kill();
        }
        let status = self.child.wait();
        self.active = false;
        match result {
            Ok(()) | Err(Errno::SRCH) => status,
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if self.active {
            let _ = self.stop_and_reap();
        }
    }
}
