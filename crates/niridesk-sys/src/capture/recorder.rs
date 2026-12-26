//! Native hardware screen recorder lifecycle controller (`niridesk-capture record` + `ffmpeg`).
//!
//! Manages persistent `screen-recorder.json` preferences and sends graceful `SIGINT` on stop/drop
//! so MP4 `-movflags +faststart` container headers finalize cleanly. Does NOT own screenshots
//! ([`super::screenshot`]) or OCR/color swatches ([`super::ocr_and_color`]).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::process::Child;

use super::screenshot::{resolve_niridesk_capture_binary, sanitized_niridesk_capture_tokio_command};
use super::{CaptureError, command_in_path, default_recordings_dir, unique_capture_path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordTarget {
    /// Capture primary/all desktop screens (`-w screen`).
    Screen,
    /// Capture via XDG Desktop Portal ScreenCast (`-w portal`).
    Portal,
    /// Capture currently focused window (`-w focused`).
    FocusedWindow,
    /// Capture a specific connector output such as `"DP-6"` (`-w DP-6`).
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
    pid: u32,
    fps: u32,
    started_at: Instant,
    output_path: PathBuf,
}

/// Build the exact `niridesk-capture record` command line.
pub fn build_native_recorder_args(
    cfg: &ScreenRecorderConfig,
    output_file: &Path,
) -> Vec<String> {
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

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn is_safe_record_output_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains('/')
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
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
            && !is_safe_record_output_name(name)
        {
            return Err(CaptureError::CommandFailed(
                "rejected unsafe recording output target".into(),
            ));
        }
        let mut cmd = sanitized_niridesk_capture_tokio_command()?;
        if !command_in_path("ffmpeg") {
            return Err(CaptureError::MissingTool("ffmpeg".into()));
        }

        fs::create_dir_all(&cfg.output_dir)?;
        let output_path = unique_capture_path(&cfg.output_dir, "Recording", "mp4");
        let args = build_native_recorder_args(cfg, &output_path);

        let child = cmd
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let pid = child.id().unwrap_or(0);

        self.active = Some(ActiveRecording {
            child,
            pid,
            fps: cfg.fps.as_u32(),
            started_at: Instant::now(),
            output_path,
        });
        Ok(self.status())
    }

    /// Stop the active recording by sending `SIGINT` (required to finalize MP4 `-movflags +faststart` headers).
    pub async fn stop(&mut self) -> Result<Option<ScreenRecordingResult>, CaptureError> {
        self.prune_if_exited();
        let Some(mut rec) = self.active.take() else {
            return Ok(None);
        };

        let duration_ms = rec.started_at.elapsed().as_millis() as u64;
        if let Ok(pid_i32) = i32::try_from(rec.pid)
            && pid_i32 > 1
        {
            // SAFETY: `pid_i32` is strictly within `2..=i32::MAX` (never `-1`/group) and is our
            // own unreaped `niridesk-capture record` child PID.
            unsafe {
                let _ = libc::kill(pid_i32, libc::SIGINT);
            }
        }

        if tokio::time::timeout(Duration::from_secs(5), rec.child.wait())
            .await
            .is_err()
        {
            if let Ok(pid_i32) = i32::try_from(rec.pid)
                && pid_i32 > 1
            {
                // SAFETY: `pid_i32` is strictly within `2..=i32::MAX` and is our own unresponsive
                // unreaped child PID.
                unsafe {
                    let _ = libc::kill(pid_i32, libc::SIGTERM);
                }
            }
            if tokio::time::timeout(Duration::from_secs(1), rec.child.wait())
                .await
                .is_err()
            {
                let _ = rec.child.kill().await;
            }
        }

        let file_size_bytes = fs::metadata(&rec.output_path).map_or(0, |m| m.len());
        Ok(Some(ScreenRecordingResult {
            output_path: rec.output_path,
            duration_ms,
            file_size_bytes,
        }))
    }
}

impl Drop for ScreenRecorderController {
    fn drop(&mut self) {
        let Some(mut rec) = self.active.take() else {
            return;
        };
        if let Ok(pid_i32) = i32::try_from(rec.pid)
            && pid_i32 > 1
        {
            // Send SIGINT so `niridesk-capture record` can finalize MP4 headers rather than instant SIGKILL.
            // SAFETY: `pid_i32` is strictly within `2..=i32::MAX` and is our own unreaped child PID.
            unsafe {
                let _ = libc::kill(pid_i32, libc::SIGINT);
            }
            for _ in 0..50 {
                if matches!(rec.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: `pid_i32` is strictly within `2..=i32::MAX`; fallback SIGTERM + reap if child
            // ignored SIGINT during Drop.
            unsafe {
                let _ = libc::kill(pid_i32, libc::SIGTERM);
            }
            let _ = rec.child.start_kill();
        }
    }
}
