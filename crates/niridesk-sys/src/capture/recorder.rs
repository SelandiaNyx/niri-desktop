//! Native hardware screen recorder lifecycle controller (`niridesk-capture record` + `ffmpeg`).
//!
//! Manages persistent `screen-recorder.json` preferences and sends graceful `SIGINT` on stop/drop
//! so MP4 `-movflags +faststart` container headers finalize cleanly. Does NOT own screenshots
//! ([`super::screenshot`]) or OCR/color swatches ([`super::ocr_and_color`]).

mod receipt;
mod settings;
mod sources;

use niridesk_fs::transaction::Directory;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::process::Child;

use super::screenshot::{
    resolve_niridesk_capture_binary, sanitized_niridesk_capture_tokio_command,
};
use super::{CaptureError, command_in_path, default_recordings_dir, unique_capture_path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordTarget {
    /// Lock to a single Wayland output at recording start.
    Screen,
    /// Capture a single monitor or window via XDG Desktop Portal ScreenCast.
    Portal,
    /// Require an explicitly selected window stream from the system picker.
    FocusedWindow,
    /// Capture one explicitly selected connector.
    Output(String),
}

impl RecordTarget {
    pub fn as_cli_arg(&self) -> &str {
        match self {
            Self::Screen => "screen",
            Self::Portal => "portal",
            Self::FocusedWindow => "focused",
            Self::Output(name) => name.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordFps {
    #[default]
    Fps60,
    Fps120,
    Fps160,
}

impl RecordFps {
    pub const ALL: [Self; 3] = [Self::Fps60, Self::Fps120, Self::Fps160];

    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Fps60 => 60,
            Self::Fps120 => 120,
            Self::Fps160 => 160,
        }
    }

    pub const fn from_u32(fps: u32) -> Self {
        match fps {
            160.. => Self::Fps160,
            100..=159 => Self::Fps120,
            _ => Self::Fps60,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordCodec {
    #[default]
    Auto,
    Av1,
    Hevc,
    H264,
}

impl RecordCodec {
    pub const fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRecorderConfig {
    pub target: RecordTarget,
    pub fps: RecordFps,
    pub codec: RecordCodec,
    pub include_desktop_audio: bool,
    pub include_microphone: bool,
    pub output_dir: PathBuf,
}

impl Default for ScreenRecorderConfig {
    fn default() -> Self {
        Self {
            target: RecordTarget::Screen,
            fps: RecordFps::Fps60,
            codec: RecordCodec::Auto,
            include_desktop_audio: true,
            include_microphone: false,
            output_dir: default_recordings_dir(),
        }
    }
}

impl ScreenRecorderConfig {
    /// Default persistent state path (`~/.local/state/niridesk/screen-recorder.json`)
    /// shared between `niridesk-studio` (settings UI) and `niridesk-shell` (authoritative
    /// `niridesk-capture record` process owner).
    pub fn default_path() -> PathBuf {
        crate::state_root_dir().join("screen-recorder.json")
    }

    /// Load saved screen recorder configuration from `path`, falling back cleanly to defaults.
    pub fn load_from(path: &Path) -> Self {
        crate::fs_safe::read_string_bounded_strict(path, 64 * 1024, true)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    /// Load saved screen recorder configuration from [`Self::default_path`].
    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Atomically persist screen recorder configuration to `path` (mode `0600`, symlink-rejected).
    pub fn save_to(&self, path: &Path) -> Result<(), CaptureError> {
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|e| CaptureError::Io(std::io::Error::other(e.to_string())))?;
        json.push('\n');
        crate::fs_safe::atomic_write_bytes_strict(path, json.as_bytes(), 0o600, true)?;
        Ok(())
    }

    /// Atomically persist screen recorder configuration to [`Self::default_path`].
    pub fn save_default(&self) -> Result<(), CaptureError> {
        self.save_to(&Self::default_path())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRecorderStatus {
    pub installed: bool,
    pub active: bool,
    pub pid: Option<u32>,
    pub elapsed_ms: u64,
    pub fps: u32,
    pub output_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRecordingResult {
    pub output_path: PathBuf,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
}

struct ActiveRecording {
    child: Child,
    ready: bool,
    parent: Directory,
    pid: u32,
    fps: u32,
    started_at: Instant,
    output_path: PathBuf,
}

/// Build the exact `niridesk-capture record` command line.
pub fn build_native_recorder_args(cfg: &ScreenRecorderConfig, output_file: &Path) -> Vec<String> {
    let audio = match (cfg.include_desktop_audio, cfg.include_microphone) {
        (true, true) => "both",
        (true, false) => "desktop",
        (false, true) => "mic",
        (false, false) => "none",
    };
    vec![
        "record".to_string(),
        "--target".to_string(),
        cfg.target.as_cli_arg().to_string(),
        "--fps".to_string(),
        cfg.fps.as_u32().to_string(),
        "--codec".to_string(),
        cfg.codec.as_cli_arg().to_string(),
        "--audio".to_string(),
        audio.to_string(),
        "--output".to_string(),
        output_file.to_string_lossy().into_owned(),
        "--cursor".to_string(),
    ]
}

/// Lifecycle manager for `niridesk-capture record` tracking PID, elapsed duration, and graceful `SIGINT` container finalization.
#[derive(Default)]
pub struct ScreenRecorderController {
    active: Option<ActiveRecording>,
}

fn is_safe_record_output_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains('/')
        && !name
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
}

impl ScreenRecorderController {
    pub fn new() -> Self {
        Self { active: None }
    }

    pub fn is_installed() -> bool {
        resolve_niridesk_capture_binary().is_some() && command_in_path("ffmpeg")
    }

    fn prune_if_exited(&mut self) {
        if let Some(ref mut rec) = self.active
            && let Ok(Some(_)) = rec.child.try_wait()
        {
            self.active = None;
        }
    }

    /// Return instantaneous recording state, active PID, and elapsed duration in milliseconds.
    pub fn status(&mut self) -> ScreenRecorderStatus {
        self.prune_if_exited();
        let installed = Self::is_installed();
        match self.active {
            Some(ref rec) => ScreenRecorderStatus {
                installed,
                active: true,
                pid: Some(rec.pid),
                elapsed_ms: rec.started_at.elapsed().as_millis() as u64,
                fps: rec.fps,
                output_path: Some(rec.output_path.clone()),
            },
            None => ScreenRecorderStatus {
                installed,
                active: false,
                pid: None,
                elapsed_ms: 0,
                fps: 0,
                output_path: None,
            },
        }
    }

    /// Start hardware-accelerated recording to `cfg.output_dir/Recording_<timestamp>.mp4`.
    pub fn start(
        &mut self,
        cfg: &ScreenRecorderConfig,
    ) -> Result<ScreenRecorderStatus, CaptureError> {
        self.prune_if_exited();
        if self.active.is_some() {
            return Ok(self.status());
        }
        if let RecordTarget::Output(name) = &cfg.target
            && !ScreenRecorderConfig::valid_output(name)
        {
            return Err(CaptureError::CommandFailed(
                "rejected unsafe recording output target".into(),
            ));
        }
        let mut cmd = sanitized_niridesk_capture_tokio_command()?;
        if !command_in_path("ffmpeg") {
            return Err(CaptureError::MissingTool("ffmpeg".into()));
        }

        if !cfg.output_dir.is_absolute() || cfg.output_dir.to_str().is_none() {
            return Err(CaptureError::CommandFailed(
                "recording needs an absolute UTF-8 output directory".into(),
            ));
        }
        let parent = Directory::output_parent(&cfg.output_dir)?;
        let (device, inode) = parent.identity()?;
        let output_path = unique_capture_path(&cfg.output_dir, "Recording", "mp4");
        let args = build_native_recorder_args(cfg, &output_path);

        let child = cmd
            .args(&args)
            .arg("--json")
            // Old capture helpers could ignore an environment marker and
            // record a screen rectangle for a requested window. Require a
            // versioned argument that they reject before opening any file.
            .arg(format!("--managed-v1={device}:{inode}"))
            // No bytes are sent through stdin. Its write end is our
            // lifetime token if this controller dies without sending SIGINT.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pid = child.id().filter(|pid| *pid > 1).ok_or_else(|| {
            CaptureError::CommandFailed("recording helper exited before launch".into())
        })?;

        self.active = Some(ActiveRecording {
            child,
            ready: false,
            parent,
            pid,
            fps: cfg.fps.as_u32(),
            started_at: Instant::now(),
            output_path,
        });
        let status = self.status();
        if !status.active {
            return Err(CaptureError::CommandFailed(
                "recording helper exited during startup".into(),
            ));
        }
        Ok(status)
    }

    /// Wait for a complete first frame before reporting that recording is
    /// active. A cancelled startup owns its child until kill_on_drop runs.
    pub async fn start_confirmed(
        &mut self,
        cfg: &ScreenRecorderConfig,
    ) -> Result<ScreenRecorderStatus, CaptureError> {
        let begin = Instant::now();
        // A stale UI or legacy shortcut may address an older capture
        // executable. It must not substitute a screen region for a window.
        if matches!(cfg.target, RecordTarget::Portal | RecordTarget::FocusedWindow)
            && !Self::picker_targets().await.contains(&cfg.target)
        {
            return Err(CaptureError::CommandFailed(
                "system recording source chooser unavailable".into(),
            ));
        }
        self.start(cfg)?;
        let Some(mut rec) = self.active.take() else {
            return Err(CaptureError::CommandFailed(
                "no recording to confirm".into(),
            ));
        };
        rec.confirm(&cfg.target, begin.elapsed()).await?;
        self.active = Some(rec);
        let status = self.status();
        if !status.active {
            return Err(CaptureError::CommandFailed(
                "recording stopped during startup".into(),
            ));
        }
        Ok(status)
    }

    /// A successful stop requires a valid receipt and the exact file from
    /// that receipt. Never turn a nonzero exit or deadline into a save.
    pub async fn stop(&mut self) -> Result<Option<ScreenRecordingResult>, CaptureError> {
        match self.active.take() {
            Some(rec) => rec.finish().await.map(Some),
            None => Ok(None),
        }
    }
}

impl Drop for ScreenRecorderController {
    fn drop(&mut self) {
        if let Some(rec) = self.active.take() {
            rec.shutdown();
        }
    }
}
