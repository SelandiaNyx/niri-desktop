//! Control channel for the sibling capture binary. Wait for first-frame
//! readiness, signal only our unreaped helper, then validate its bounded
//! completion record and the originally selected output directory. This
//! module neither decides output paths nor launches the media encoder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_fs::transaction::{Directory, StreamIdentity};
use rustix::process::{Pid, Signal, kill_process};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;

use super::{ActiveRecording, CaptureError, RecordTarget, ScreenRecordingResult};

#[cfg(test)]
mod tests;

const READY: &[u8] = b"NIRIDESK_RECORD_READY_1\n";
const REPORT_LIMIT: u64 = 32 * 1024;
const START: Duration = Duration::from_secs(20);
// A capture can already be waiting for one Wayland frame (5 seconds).
// Allow FFmpeg its entire 15 second fast-start and close budget as well.
const STOP: Duration = Duration::from_secs(23);

fn failed(reason: &str) -> CaptureError {
    CaptureError::CommandFailed(reason.to_owned())
}

#[derive(Deserialize)]
struct Receipt {
    output_path: PathBuf,
    frames_written: u64,
    duration_ms: u64,
    file_size_bytes: u64,
    file_device: u64,
    file_inode: u64,
    file_modified: (i64, i64),
    file_changed: (i64, i64),
}

fn verify(
    bytes: &[u8],
    parent: &Directory,
    path: &Path,
) -> Result<ScreenRecordingResult, CaptureError> {
    if bytes.is_empty() || bytes.len() > REPORT_LIMIT as usize {
        return Err(failed("recording completion record missing or oversized"));
    }
    let result: Receipt = serde_json::from_slice(bytes)?;
    if result.output_path != path || result.frames_written == 0 || result.file_size_bytes == 0 {
        return Err(failed(
            "recording completion record does not match the request",
        ));
    }
    parent.verify()?;
    let output = StreamIdentity::inspect(path)?;
    parent.verify()?;
    if output.length != result.file_size_bytes
        || output.stamp.dev != result.file_device
        || output.stamp.ino != result.file_inode
        || output.stamp.mtime != result.file_modified
        || output.stamp.ctime != result.file_changed
    {
        return Err(failed("recording file changed before confirmation"));
    }
    Ok(ScreenRecordingResult {
        output_path: result.output_path,
        duration_ms: result.duration_ms,
        file_size_bytes: result.file_size_bytes,
    })
}

impl ActiveRecording {
    async fn ready(&mut self) -> Result<(), CaptureError> {
        if self.ready {
            return Ok(());
        }
        let output = self
            .child
            .stdout
            .as_mut()
            .ok_or_else(|| failed("missing recording channel"))?;
        let mut message = [0; READY.len()];
        if output.read_exact(&mut message).await.is_err() || message != READY {
            return Err(failed("recording helper did not confirm a video frame"));
        }
        self.ready = true;
        Ok(())
    }

    pub(super) async fn confirm(
        &mut self,
        target: &RecordTarget,
        elapsed: Duration,
    ) -> Result<(), CaptureError> {
        // A user may be reviewing a live desktop chooser. Its own 75s
        // budget is separate from the ordinary 20s first-frame deadline.
        let limit = match target {
            RecordTarget::FocusedWindow | RecordTarget::Portal => START + Duration::from_secs(75),
            _ => START,
        };
        timeout(limit.saturating_sub(elapsed), self.ready())
            .await
            .map_err(|_| failed("recording did not start in time"))??;
        if self.child.try_wait()?.is_some() {
            return Err(failed("recording helper exited before confirmation"));
        }
        self.parent.verify()?;
        Ok(())
    }

    fn interrupt(&mut self) -> Result<(), CaptureError> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        // Child::id is None after a Tokio wait. Never signal by a cached
        // number alone. The unique child handle keeps this PID unreaped.
        let pid = self
            .child
            .id()
            .filter(|&id| id == self.pid && id > 1)
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
            .ok_or_else(|| failed("recording helper is gone"))?;
        kill_process(pid, Signal::INT).map_err(std::io::Error::from)?;
        Ok(())
    }

    async fn read_result(&mut self) -> Result<ScreenRecordingResult, CaptureError> {
        self.ready().await?;
        let output = self
            .child
            .stdout
            .take()
            .ok_or_else(|| failed("missing recording channel"))?;
        let mut bytes = Vec::new();
        output
            .take(REPORT_LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > REPORT_LIMIT as usize {
            return Err(failed("oversized recording completion record"));
        }
        if !self.child.wait().await?.success() {
            return Err(failed("recording did not finish successfully"));
        }
        verify(&bytes, &self.parent, &self.output_path)
    }

    pub(super) async fn finish(mut self) -> Result<ScreenRecordingResult, CaptureError> {
        self.interrupt()?;
        match timeout(STOP, self.read_result()).await {
            Ok(result) => result,
            Err(_) => {
                // A timeout cannot prove publication. The helper's own
                // parent-death guard also terminates a stalled encoder.
                let _ = self.child.start_kill();
                let _ = timeout(Duration::from_secs(1), self.child.wait()).await;
                Err(failed("recording finalization timed out"))
            }
        }
    }

    pub(super) fn shutdown(mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            // This best-effort path is only for owner destruction. A user
            // stop or orderly shell shutdown awaits finish explicitly.
            drop(runtime.spawn(async move {
                let _ = self.finish().await;
            }));
        } else {
            // No executor can drain a report here. Request a clean stop and
            // never sleep or wait on a thread that may own GTK widgets.
            let _ = self.interrupt();
        }
    }
}
