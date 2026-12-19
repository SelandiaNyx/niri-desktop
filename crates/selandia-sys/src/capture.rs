//! Native screenshot (`selandia-capture` pure-Rust `zwlr_screencopy_manager_v1` primary, with
//! automatic `NiriAction` + `grim`/`slurp` + `satty` fallback), Intel Arc B580 VA-API hardware
//! screen recorder (`gpu-screen-recorder`), offline Tesseract OCR (`chi_sim+eng` / `eng`), and
//! 24-color picked swatch ring buffer.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};

use crate::apps_and_store::{ColorSwatchInfo, eval_omni_expression};
use crate::db::{ColorSwatchRow, MAX_COLOR_SWATCHES, StateStore, StoreError, state_root_dir};
use crate::niri::{NiriAction, NiriClient, NiriError};

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("capture I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri compositor capture error: {0}")]
    Niri(#[from] NiriError),

    #[error("SQLite swatch store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("interactive selection cancelled by user")]
    Cancelled,

    #[error("required capture tool is not installed: {0}")]
    MissingTool(String),

    #[error("capture operation failed: {0}")]
    CommandFailed(String),
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

static CAPTURE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_capture_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let ts_ms = current_unix_ms();
    loop {
        let seq = CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = if seq == 0 {
            format!("{prefix}_{ts_ms}.{ext}")
        } else {
            format!("{prefix}_{ts_ms}_{seq}.{ext}")
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
}

const CAPTURE_INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(120);
const CAPTURE_TOOL_TIMEOUT: Duration = Duration::from_secs(15);
const CAPTURE_OCR_TIMEOUT: Duration = Duration::from_secs(30);

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CaptureError> {
    // Use `O_CREAT|O_EXCL|O_NOFOLLOW` with `0o600` before writing so screenshots/swatches are
    // never briefly world-readable under the process umask.
    crate::fs_safe::atomic_write_bytes_strict(path, bytes, 0o600, true)?;
    Ok(())
}

/// Default screenshot directory (`~/Pictures/Screenshots`, or UID-private `0700` fallback).
pub fn default_screenshots_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback(
        "XDG_PICTURES_DIR",
        "Pictures",
        "screenshots",
    )
    .join("Screenshots")
}

/// Default hardware screen recordings directory (`~/Videos/Recordings`, or UID-private `0700` fallback).
pub fn default_recordings_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback(
        "XDG_VIDEOS_DIR",
        "Videos",
        "recordings",
    )
    .join("Recordings")
}

// ============================================================================
// 1. Screenshot & Annotation Helpers (`selandia-capture` primary, legacy fallback)
// ============================================================================

/// Resolve the native `selandia-capture` binary (sibling to `current_exe()` first, then `$PATH`).
pub fn resolve_selandia_capture_binary() -> Option<PathBuf> {
    crate::wallpaper_engine::resolve_suite_binary("selandia-capture")
}

/// Return `true` when the native `selandia-capture` binary is installed or built alongside `current_exe()`.
pub fn is_selandia_capture_available() -> bool {
    resolve_selandia_capture_binary().is_some()
}

/// Logical geometry payload emitted by `selandia-capture --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelandiaCaptureGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl SelandiaCaptureGeometry {
    pub fn to_slurp_string(self) -> String {
        format!("{},{} {}x{}", self.x, self.y, self.width, self.height)
    }
}

/// Physical pixel dimensions payload emitted by `selandia-capture --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelandiaCaptureDimensions {
    pub width: u32,
    pub height: u32,
}

/// Structured JSON output emitted by `selandia-capture ... --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelandiaCaptureJson {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub geometry: Option<SelandiaCaptureGeometry>,
    #[serde(default)]
    pub physical_size: Option<SelandiaCaptureDimensions>,
    #[serde(default)]
    pub saved_path: Option<PathBuf>,
    #[serde(default)]
    pub copied_image: bool,
    #[serde(default)]
    pub ocr_text: Option<String>,
    #[serde(default)]
    pub ocr_language: Option<String>,
    #[serde(default)]
    pub copied_ocr_text: bool,
    #[serde(default)]
    pub annotations_count: usize,
    #[serde(default)]
    pub cancelled: bool,
}

/// Build CLI arguments for `selandia-capture region` screenshot capture.
pub fn build_selandia_capture_region_args(saved_path: &Path, annotate: bool) -> Vec<String> {
    let mut args = vec![
        "region".to_string(),
        "--save".to_string(),
        saved_path.to_string_lossy().into_owned(),
        "--copy".to_string(),
    ];
    if annotate {
        args.push("--annotate".to_string());
    }
    args.push("--json".to_string());
    args
}

/// Build CLI arguments for `selandia-capture edit <path>`.
pub fn build_selandia_capture_edit_args(
    image_path: &Path,
    output_path: Option<&Path>,
) -> Vec<String> {
    let mut args = vec!["edit".to_string(), image_path.to_string_lossy().into_owned()];
    if let Some(out) = output_path {
        args.push("--output".to_string());
        args.push(out.to_string_lossy().into_owned());
    }
    args.push("--copy".to_string());
    args
}

/// Build CLI arguments for `selandia-capture region --ocr --json`.
///
/// NOTE: `selandia-capture region --ocr` copies recognized OCR text to the Wayland clipboard
/// automatically without `--copy` (passing `--copy` alongside `--ocr` would copy the cropped PNG
/// afterward and overwrite the OCR text on the clipboard).
pub fn build_selandia_capture_ocr_args(preferred_lang: Option<&str>) -> Vec<String> {
    let mut args = vec!["region".to_string(), "--ocr".to_string()];
    if let Some(lang) = preferred_lang.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--lang".to_string());
        args.push(lang.to_string());
    }
    args.push("--json".to_string());
    args
}

/// Parse `selandia-capture --json` stdout into [`SelandiaCaptureJson`].
pub fn parse_selandia_capture_json(stdout: &[u8]) -> Result<SelandiaCaptureJson, serde_json::Error> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<SelandiaCaptureJson>(trimmed) {
        return Ok(parsed);
    }
    if let Some(start) = trimmed.find('{') {
        return serde_json::from_str::<SelandiaCaptureJson>(&trimmed[start..]);
    }
    serde_json::from_str::<SelandiaCaptureJson>(trimmed)
}

fn parse_selandia_capture_region_output(
    stdout: &[u8],
    stderr: &[u8],
    status_ok: bool,
    planned_path: &Path,
    annotate: bool,
) -> Result<RegionScreenshotOutcome, CaptureError> {
    match parse_selandia_capture_json(stdout) {
        Ok(parsed) => {
            if parsed.cancelled {
                return Err(CaptureError::Cancelled);
            }
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "selandia-capture region exited non-zero".to_string()
                } else {
                    err_msg
                }));
            }
            let geometry = parsed
                .geometry
                .map(SelandiaCaptureGeometry::to_slurp_string)
                .unwrap_or_default();
            let saved_path = parsed.saved_path.unwrap_or_else(|| planned_path.to_path_buf());
            Ok(RegionScreenshotOutcome {
                geometry,
                saved_path,
                opened_in_satty: annotate || parsed.annotations_count > 0,
                copied_to_clipboard: parsed.copied_image,
            })
        }
        Err(json_err) => {
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "selandia-capture region failed".to_string()
                } else {
                    err_msg
                }));
            }
            Err(CaptureError::Json(json_err))
        }
    }
}

fn parse_selandia_capture_ocr_output(
    stdout: &[u8],
    stderr: &[u8],
    status_ok: bool,
    preferred_lang: Option<&str>,
) -> Result<OcrOutcome, CaptureError> {
    match parse_selandia_capture_json(stdout) {
        Ok(parsed) => {
            if parsed.cancelled {
                return Err(CaptureError::Cancelled);
            }
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "selandia-capture region --ocr exited non-zero".to_string()
                } else {
                    err_msg
                }));
            }
            let text = parsed.ocr_text.unwrap_or_default().trim().to_string();
            let language_used = parsed
                .ocr_language
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| preferred_lang.unwrap_or("eng").to_string());
            Ok(OcrOutcome {
                text,
                language_used,
                copied_to_clipboard: parsed.copied_ocr_text,
            })
        }
        Err(json_err) => {
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "selandia-capture region --ocr failed".to_string()
                } else {
                    err_msg
                }));
            }
            Err(CaptureError::Json(json_err))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotTarget {
    /// Niri native interactive region/window overlay (`NiriAction::Screenshot`).
    InteractiveOverlay,
    /// Currently focused window (`NiriAction::ScreenshotWindow`).
    FocusedWindow,
    /// Focused monitor output (`NiriAction::ScreenshotScreen`).
    FocusedScreen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionScreenshotOutcome {
    pub geometry: String,
    pub saved_path: PathBuf,
    pub opened_in_satty: bool,
    pub copied_to_clipboard: bool,
}

/// Trigger Niri's native zero-copy compositor screenshot action over `$NIRI_SOCKET`.
pub async fn trigger_niri_screenshot(
    client: &NiriClient,
    target: ScreenshotTarget,
    show_pointer: bool,
    save_path: Option<&Path>,
) -> Result<(), CaptureError> {
    let path_str = save_path.map(|p| p.to_string_lossy().into_owned());
    let action = match target {
        ScreenshotTarget::InteractiveOverlay => NiriAction::Screenshot {
            show_pointer,
            path: path_str,
        },
        ScreenshotTarget::FocusedWindow => NiriAction::ScreenshotWindow {
            id: None,
            write_to_disk: true,
            show_pointer,
            path: path_str,
        },
        ScreenshotTarget::FocusedScreen => NiriAction::ScreenshotScreen {
            write_to_disk: true,
            show_pointer,
            path: path_str,
        },
    };
    client.action(action).await?;
    Ok(())
}

/// Run `slurp` interactive region selection, returning `"<x>,<y> <w>x<h>"` or `CaptureError::Cancelled`.
pub async fn select_region_slurp() -> Result<String, CaptureError> {
    if !command_in_path("slurp") {
        return Err(CaptureError::MissingTool("slurp".into()));
    }
    let out = tokio::time::timeout(
        CAPTURE_INTERACTIVE_TIMEOUT,
        Command::new("slurp")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed("slurp timed out".into()))??;
    if !out.status.success() {
        return Err(CaptureError::Cancelled);
    }
    let geom = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if geom.is_empty() {
        return Err(CaptureError::Cancelled);
    }
    Ok(geom)
}

/// Capture a Wayland screen region using native `selandia-capture` as primary backend
/// (with automatic fallback to `slurp` + `grim` + optional `satty` when `selandia-capture` is absent).
pub async fn capture_region_screenshot(
    save_dir: Option<&Path>,
    open_in_satty: bool,
) -> Result<RegionScreenshotOutcome, CaptureError> {
    let target_dir = save_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_screenshots_dir);

    if let Some(bin) = resolve_selandia_capture_binary() {
        fs::create_dir_all(&target_dir)?;
        let planned_path = unique_capture_path(&target_dir, "Screenshot", "png");
        let args = build_selandia_capture_region_args(&planned_path, open_in_satty);
        let out = tokio::time::timeout(
            CAPTURE_INTERACTIVE_TIMEOUT,
            Command::new(&bin)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| CaptureError::CommandFailed("selandia-capture timed out".into()))??;
        return parse_selandia_capture_region_output(
            &out.stdout,
            &out.stderr,
            out.status.success(),
            &planned_path,
            open_in_satty,
        );
    }

    if !command_in_path("grim") {
        return Err(CaptureError::MissingTool("grim".into()));
    }
    let geometry = select_region_slurp().await?;
    fs::create_dir_all(&target_dir)?;

    let saved_path = unique_capture_path(&target_dir, "Screenshot", "png");

    if open_in_satty && command_in_path("satty") {
        let grim_out = tokio::time::timeout(
            CAPTURE_TOOL_TIMEOUT,
            Command::new("grim")
                .args(["-g", &geometry, "-"])
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| CaptureError::CommandFailed("grim timed out".into()))??;
        if !grim_out.status.success() || grim_out.stdout.is_empty() {
            return Err(CaptureError::CommandFailed(
                String::from_utf8_lossy(&grim_out.stderr).trim().to_string(),
            ));
        }

        // Persist raw capture atomically BEFORE spawning satty and propagate any write failure
        // instead of falsely reporting `saved_path` as saved.
        write_bytes_atomic(&saved_path, &grim_out.stdout)?;

        let mut satty_cmd = Command::new("satty");
        satty_cmd
            .args([
                "-f",
                "-",
                "--output-filename",
                &saved_path.to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if command_in_path("wl-copy") {
            satty_cmd.args(["--copy-command", "wl-copy"]);
        }

        let mut child = satty_cmd.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&grim_out.stdout).await?;
            let _ = stdin.shutdown().await;
        }
        // Reap satty asynchronously when the user closes the annotation window.
        tokio::spawn(async move {
            let _ = child.wait().await;
        });

        return Ok(RegionScreenshotOutcome {
            geometry,
            saved_path,
            opened_in_satty: true,
            copied_to_clipboard: false,
        });
    }

    let grim_out = tokio::time::timeout(
        CAPTURE_TOOL_TIMEOUT,
        Command::new("grim")
            .args(["-g", &geometry])
            .arg(&saved_path)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed("grim timed out".into()))??;
    if !grim_out.status.success() {
        if saved_path.exists() && fs::metadata(&saved_path).is_ok_and(|m| m.len() == 0) {
            let _ = fs::remove_file(&saved_path);
        }
        return Err(CaptureError::CommandFailed(
            String::from_utf8_lossy(&grim_out.stderr).trim().to_string(),
        ));
    }

    let mut copied = false;
    if command_in_path("wl-copy")
        && let Ok(bytes) = fs::read(&saved_path)
    {
        copied = copy_bytes_to_wl_clipboard("image/png", &bytes).await.is_ok();
    }

    Ok(RegionScreenshotOutcome {
        geometry,
        saved_path,
        opened_in_satty: false,
        copied_to_clipboard: copied,
    })
}

/// Open an existing image file in native `selandia-capture edit <path>` (preferred primary),
/// falling back to `satty -f <path>` only if `selandia-capture` is absent (detached, reaps child).
pub fn open_image_in_satty(image_path: &Path, output_path: Option<&Path>) -> Result<u32, CaptureError> {
    if let Some(bin) = resolve_selandia_capture_binary() {
        let args = build_selandia_capture_edit_args(image_path, output_path);
        let mut cmd = std::process::Command::new(&bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let pid = child.id();
        let _ = std::thread::Builder::new()
            .name("selandia-capture-reap".into())
            .spawn(move || {
                let _ = child.wait();
            });
        return Ok(pid);
    }

    if !command_in_path("satty") {
        return Err(CaptureError::MissingTool("satty".into()));
    }
    let mut cmd = std::process::Command::new("satty");
    cmd.arg("-f").arg(image_path);
    if let Some(out) = output_path {
        cmd.arg("--output-filename").arg(out);
    }
    if command_in_path("wl-copy") {
        cmd.args(["--copy-command", "wl-copy"]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name("selandia-satty-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

/// Alias for [`open_image_in_satty`]: prefers `selandia-capture edit <path>`, falling back to `satty`.
pub fn open_in_satty(image_path: &Path, output_path: Option<&Path>) -> Result<u32, CaptureError> {
    open_image_in_satty(image_path, output_path)
}

async fn copy_bytes_to_wl_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), CaptureError> {
    if !command_in_path("wl-copy") {
        return Err(CaptureError::MissingTool("wl-copy".into()));
    }
    let mut child = Command::new("wl-copy")
        .args(["--type", mime_type])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        tokio::time::timeout(CAPTURE_TOOL_TIMEOUT, stdin.write_all(bytes))
            .await
            .map_err(|_| CaptureError::CommandFailed("wl-copy write timed out".into()))??;
        let _ = stdin.shutdown().await;
    }
    let status = tokio::time::timeout(CAPTURE_TOOL_TIMEOUT, child.wait())
        .await
        .map_err(|_| CaptureError::CommandFailed("wl-copy timed out".into()))??;
    if status.success() {
        Ok(())
    } else {
        Err(CaptureError::CommandFailed("wl-copy exited non-zero".into()))
    }
}

// ============================================================================
// 2. Intel Arc B580 VA-API Hardware Screen Recorder (`gpu-screen-recorder`)
// ============================================================================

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
    /// Default persistent state path (`~/.local/state/selandia-niri/screen-recorder.json`)
    /// shared between `selandia-studio` (settings UI) and `selandia-shell` (authoritative
    /// `gpu-screen-recorder` process owner).
    pub fn default_path() -> PathBuf {
        crate::state_root_dir().join("screen-recorder.json")
    }

    /// Load saved screen recorder configuration from `path`, falling back cleanly to defaults.
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    /// Load saved screen recorder configuration from [`Self::default_path`].
    pub fn load_default() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Atomically persist screen recorder configuration to `path`.
    pub fn save_to(&self, path: &Path) -> Result<(), CaptureError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut json = serde_json::to_string_pretty(self)
            .map_err(|e| CaptureError::Io(std::io::Error::other(e.to_string())))?;
        json.push('\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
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

/// Build the exact `gpu-screen-recorder` VA-API hardware encoder command line.
pub fn build_gpu_screen_recorder_args(
    cfg: &ScreenRecorderConfig,
    output_file: &Path,
) -> Vec<String> {
    let mut args = vec![
        "-w".to_string(),
        cfg.target.as_cli_arg().to_string(),
        "-f".to_string(),
        cfg.fps.as_u32().to_string(),
        "-c".to_string(),
        "mp4".to_string(),
        "-k".to_string(),
        cfg.codec.as_cli_arg().to_string(),
        "-q".to_string(),
        "very_high".to_string(),
    ];

    if cfg.include_desktop_audio && cfg.include_microphone {
        args.push("-a".to_string());
        args.push("default_output|default_input".to_string());
    } else if cfg.include_desktop_audio {
        args.push("-a".to_string());
        args.push("default_output".to_string());
    } else if cfg.include_microphone {
        args.push("-a".to_string());
        args.push("default_input".to_string());
    }

    args.push("-o".to_string());
    args.push(output_file.to_string_lossy().into_owned());
    args
}

/// Lifecycle manager for `gpu-screen-recorder` tracking PID, elapsed duration, and graceful `SIGINT` container finalization.
#[derive(Default)]
pub struct ScreenRecorderController {
    active: Option<ActiveRecording>,
}

impl ScreenRecorderController {
    pub fn new() -> Self {
        Self { active: None }
    }

    pub fn is_installed() -> bool {
        command_in_path("gpu-screen-recorder")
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
        if !Self::is_installed() {
            return Err(CaptureError::MissingTool("gpu-screen-recorder".into()));
        }

        fs::create_dir_all(&cfg.output_dir)?;
        let output_path = unique_capture_path(&cfg.output_dir, "Recording", "mp4");
        let args = build_gpu_screen_recorder_args(cfg, &output_path);

        let child = Command::new("gpu-screen-recorder")
            .args(&args)
            .stdin(Stdio::null())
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

    /// Stop the active recording by sending `SIGINT` (required by `gpu-screen-recorder` to finalize MP4 headers).
    pub async fn stop(&mut self) -> Result<Option<ScreenRecordingResult>, CaptureError> {
        self.prune_if_exited();
        let Some(mut rec) = self.active.take() else {
            return Ok(None);
        };

        let duration_ms = rec.started_at.elapsed().as_millis() as u64;
        if rec.pid > 1 {
            // SAFETY: Sending `SIGINT` to our own `gpu-screen-recorder` child PID (`> 1`).
            unsafe {
                let _ = libc::kill(rec.pid as i32, libc::SIGINT);
            }
        }

        if tokio::time::timeout(Duration::from_secs(5), rec.child.wait())
            .await
            .is_err()
        {
            if rec.pid > 1 {
                // SAFETY: Fallback `SIGTERM` to our own unresponsive child PID (`> 1`).
                unsafe {
                    let _ = libc::kill(rec.pid as i32, libc::SIGTERM);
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
        if rec.pid > 1 {
            // Send SIGINT so `gpu-screen-recorder` can finalize MP4 headers rather than instant SIGKILL.
            // SAFETY: `rec.pid` is our own child PID (`> 1`).
            unsafe {
                let _ = libc::kill(rec.pid as i32, libc::SIGINT);
            }
            for _ in 0..50 {
                if matches!(rec.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: Fallback SIGTERM + reap if child ignored SIGINT during Drop.
            unsafe {
                let _ = libc::kill(rec.pid as i32, libc::SIGTERM);
            }
            let _ = rec.child.start_kill();
        }
    }
}

// ============================================================================
// 3. Offline Screen OCR (`slurp` + `grim -g <geom> -` -> `tesseract stdin stdout`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrOutcome {
    pub text: String,
    pub language_used: String,
    pub copied_to_clipboard: bool,
}

/// Parse `tesseract --list-langs` stdout into a list of installed language pack codes (e.g. `["chi_sim", "eng", "osd"]`).
pub fn parse_tesseract_list_langs(stdout: &str) -> Vec<String> {
    let mut langs = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("List of available languages")
            || line.contains(' ')
            || line.contains(':')
        {
            continue;
        }
        if !langs.iter().any(|l| l == line) {
            langs.push(line.to_string());
        }
    }
    langs
}

/// Query installed Tesseract language packs on the system.
pub async fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    if !command_in_path("tesseract") {
        return Err(CaptureError::MissingTool("tesseract".into()));
    }
    let out = tokio::time::timeout(
        CAPTURE_TOOL_TIMEOUT,
        Command::new("tesseract")
            .arg("--list-langs")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed("tesseract --list-langs timed out".into()))??;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(parse_tesseract_list_langs(&combined))
}

/// Resolve the optimal `-l` language argument (`"chi_sim+eng"` when `chi_sim` is installed,
/// falling back cleanly to `"eng"` or the first installed non-OSD pack when `chi_sim` is absent).
pub fn resolve_ocr_language_spec(preferred: Option<&str>, installed: &[String]) -> String {
    let has_lang = |code: &str| installed.iter().any(|l| l == code);

    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        let valid_parts: Vec<&str> = pref
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty() && (installed.is_empty() || has_lang(part)))
            .collect();
        if !valid_parts.is_empty() {
            return valid_parts.join("+");
        }
    }

    if has_lang("chi_sim") && has_lang("eng") {
        "chi_sim+eng".to_string()
    } else if has_lang("chi_sim") {
        "chi_sim".to_string()
    } else if has_lang("eng") || installed.is_empty() {
        "eng".to_string()
    } else {
        installed
            .iter()
            .find(|l| l.as_str() != "osd")
            .cloned()
            .unwrap_or_else(|| "eng".to_string())
    }
}

/// Run offline Tesseract OCR on in-memory PNG bytes (`tesseract stdin stdout -l <lang>`).
pub async fn run_png_bytes_ocr(
    png_bytes: &[u8],
    preferred_lang: Option<&str>,
) -> Result<OcrOutcome, CaptureError> {
    let installed = list_installed_tesseract_langs().await?;
    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed);

    let mut child = Command::new("tesseract")
        .args(["stdin", "stdout", "-l", &lang_spec])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        tokio::time::timeout(CAPTURE_OCR_TIMEOUT, stdin.write_all(png_bytes))
            .await
            .map_err(|_| CaptureError::CommandFailed("tesseract stdin timed out".into()))??;
        let _ = stdin.shutdown().await;
    }

    let out = tokio::time::timeout(CAPTURE_OCR_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| CaptureError::CommandFailed("tesseract timed out".into()))??;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "tesseract -l {lang_spec} failed: {stderr}"
        )));
    }

    let recognized = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(OcrOutcome {
        text: recognized,
        language_used: lang_spec,
        copied_to_clipboard: false,
    })
}

/// Interactive screen OCR: prefers native `selandia-capture region --ocr --json`
/// (with automatic fallback to `slurp` + `grim` + `tesseract` + `wl-copy` only if `selandia-capture` is absent).
pub async fn run_screen_ocr(
    preferred_lang: Option<&str>,
    copy_to_clipboard: bool,
) -> Result<OcrOutcome, CaptureError> {
    if let Some(bin) = resolve_selandia_capture_binary() {
        let args = build_selandia_capture_ocr_args(preferred_lang);
        let out = tokio::time::timeout(
            CAPTURE_INTERACTIVE_TIMEOUT,
            Command::new(&bin)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| CaptureError::CommandFailed("selandia-capture OCR timed out".into()))??;
        let mut outcome = parse_selandia_capture_ocr_output(
            &out.stdout,
            &out.stderr,
            out.status.success(),
            preferred_lang,
        )?;
        if copy_to_clipboard && !outcome.copied_to_clipboard && !outcome.text.is_empty() {
            outcome.copied_to_clipboard =
                copy_bytes_to_wl_clipboard("text/plain;charset=utf-8", outcome.text.as_bytes())
                    .await
                    .is_ok();
        }
        return Ok(outcome);
    }

    if !command_in_path("grim") {
        return Err(CaptureError::MissingTool("grim".into()));
    }
    if !command_in_path("tesseract") {
        return Err(CaptureError::MissingTool("tesseract".into()));
    }

    let geometry = select_region_slurp().await?;
    let grim_out = tokio::time::timeout(
        CAPTURE_TOOL_TIMEOUT,
        Command::new("grim")
            .args(["-g", &geometry, "-"])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed("grim timed out".into()))??;
    if !grim_out.status.success() || grim_out.stdout.is_empty() {
        return Err(CaptureError::CommandFailed(
            String::from_utf8_lossy(&grim_out.stderr).trim().to_string(),
        ));
    }

    let mut outcome = run_png_bytes_ocr(&grim_out.stdout, preferred_lang).await?;
    if copy_to_clipboard && !outcome.text.is_empty() {
        outcome.copied_to_clipboard =
            copy_bytes_to_wl_clipboard("text/plain;charset=utf-8", outcome.text.as_bytes())
                .await
                .is_ok();
    }
    Ok(outcome)
}

/// Alias for [`run_screen_ocr`]: interactive region OCR preferring native `selandia-capture`.
pub async fn capture_region_ocr(
    preferred_lang: Option<&str>,
    copy_to_clipboard: bool,
) -> Result<OcrOutcome, CaptureError> {
    run_screen_ocr(preferred_lang, copy_to_clipboard).await
}

// ============================================================================
// 4. Persistent 24-Color Picked Swatch Ring Buffer (SQLite WAL + JSON Mirror)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickedColorSwatch {
    pub info: ColorSwatchInfo,
    pub rgb_css: String,
    pub picked_at_ms: i64,
}

impl PickedColorSwatch {
    pub fn from_rgba(r: u8, g: u8, b: u8, a: u8, picked_at_ms: i64) -> Self {
        let hex = if a == 255 {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        };
        let info = eval_omni_expression(&hex)
            .and_then(|res| res.color)
            .unwrap_or_else(|| ColorSwatchInfo {
                hex,
                r,
                g,
                b,
                a,
                hsl_summary: String::new(),
                oklch_summary: String::new(),
            });
        let rgb_css = if a == 255 {
            format!("rgb({r}, {g}, {b})")
        } else {
            format!("rgba({r}, {g}, {b}, {:.2})", f64::from(a) / 255.0)
        };
        Self {
            info,
            rgb_css,
            picked_at_ms,
        }
    }

    fn from_row(row: ColorSwatchRow) -> Self {
        Self::from_rgba(row.r, row.g, row.b, row.a, row.picked_at_ms)
    }
}

pub fn default_color_swatches_json_path() -> PathBuf {
    state_root_dir().join("color_swatches.json")
}

/// Record a newly picked RGBA color into `StateStore` (`color_swatches`, capped at `24`)
/// and mirror the 24-entry ring buffer atomically to `color_swatches.json`.
pub fn record_picked_color_swatch(
    store: &StateStore,
    json_mirror_path: Option<&Path>,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
) -> Result<PickedColorSwatch, CaptureError> {
    let now_ms = current_unix_ms();
    store.record_color_swatch(r, g, b, a, now_ms)?;
    let list = list_picked_color_swatches(store)?;

    if let Some(json_path) = json_mirror_path {
        save_swatches_json_atomic(json_path, &list)?;
    }
    Ok(PickedColorSwatch::from_rgba(r, g, b, a, now_ms))
}

/// Load the last `<= 24` picked color swatches newest-first from `StateStore`.
pub fn list_picked_color_swatches(store: &StateStore) -> Result<Vec<PickedColorSwatch>, CaptureError> {
    let rows = store.list_color_swatches()?;
    Ok(rows
        .into_iter()
        .take(MAX_COLOR_SWATCHES)
        .map(PickedColorSwatch::from_row)
        .collect())
}

/// Load picked color swatches directly from `color_swatches.json` when no SQLite handle is open.
pub fn load_swatches_json(path: &Path) -> Vec<PickedColorSwatch> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let mut list: Vec<PickedColorSwatch> = serde_json::from_slice(&bytes).unwrap_or_default();
    list.truncate(MAX_COLOR_SWATCHES);
    list
}

fn save_swatches_json_atomic(path: &Path, swatches: &[PickedColorSwatch]) -> Result<(), CaptureError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(swatches)?;
    bytes.push(b'\n');
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".color_swatches.json.tmp-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::write(&tmp, &bytes)?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CaptureError::Io(err));
    }
    Ok(())
}

/// Interactive Niri color picker (`NiriClient::pick_color()`): records the picked color into
/// the 24-color SQLite/JSON ring buffer and copies its `#RRGGBB` hex string to the Wayland clipboard.
pub async fn pick_screen_color_and_store(
    client: &NiriClient,
    store: &StateStore,
    copy_to_clipboard: bool,
) -> Result<Option<PickedColorSwatch>, CaptureError> {
    let Some((r, g, b)) = client.pick_color().await? else {
        return Ok(None);
    };
    let json_path = default_color_swatches_json_path();
    let swatch = record_picked_color_swatch(store, Some(&json_path), r, g, b, 255)?;
    if copy_to_clipboard {
        let _ =
            copy_bytes_to_wl_clipboard("text/plain;charset=utf-8", swatch.info.hex.as_bytes())
                .await;
    }
    Ok(Some(swatch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_gpu_screen_recorder_args_and_resolves_tesseract_language_fallback() {
        let cfg = ScreenRecorderConfig {
            target: RecordTarget::Screen,
            fps: RecordFps::Fps160,
            codec: RecordCodec::Av1,
            include_desktop_audio: true,
            include_microphone: false,
            output_dir: PathBuf::from("/tmp/rec"),
        };
        let args = build_gpu_screen_recorder_args(&cfg, Path::new("/tmp/rec/out.mp4"));
        assert_eq!(
            args,
            vec![
                "-w",
                "screen",
                "-f",
                "160",
                "-c",
                "mp4",
                "-k",
                "av1",
                "-q",
                "very_high",
                "-a",
                "default_output",
                "-o",
                "/tmp/rec/out.mp4",
            ]
        );

        let langs = parse_tesseract_list_langs(
            "List of available languages in \"/usr/share/tessdata/\" (3):\nchi_sim\neng\nosd\n",
        );
        assert_eq!(langs, vec!["chi_sim", "eng", "osd"]);
        assert_eq!(
            resolve_ocr_language_spec(Some("chi_sim+eng"), &langs),
            "chi_sim+eng"
        );

        // When `chi_sim` is NOT installed, must fall back cleanly to `eng`!
        let eng_only = vec!["eng".to_string(), "osd".to_string()];
        assert_eq!(
            resolve_ocr_language_spec(Some("chi_sim+eng"), &eng_only),
            "eng"
        );
    }

    #[test]
    fn color_swatches_ring_buffer_caps_at_24_and_syncs_json() {
        let store = StateStore::open_in_memory().unwrap();
        let tmp_json = env::temp_dir().join(format!(
            "selandia-swatches-{}-{}.json",
            std::process::id(),
            current_unix_ms()
        ));

        for idx in 0..30_u8 {
            let swatch =
                record_picked_color_swatch(&store, Some(&tmp_json), idx, 197, 187, 255).unwrap();
            assert_eq!(swatch.info.r, idx);
        }

        let stored = list_picked_color_swatches(&store).unwrap();
        assert_eq!(stored.len(), 24, "ring buffer must cap at exactly 24 swatches");
        // Newest color (`r = 29` -> `#1DC5BB`) is first; oldest `0..6` were pruned.
        assert_eq!(stored[0].info.hex, "#1DC5BB");
        assert_eq!(stored[23].info.hex, "#06C5BB");

        let json_loaded = load_swatches_json(&tmp_json);
        assert_eq!(json_loaded.len(), 24);
        assert_eq!(json_loaded[0].info.hex, "#1DC5BB");

        let _ = fs::remove_file(&tmp_json);
    }

    #[test]
    fn unique_capture_path_avoids_collisions_and_atomic_write_leaves_zero_tmp_residue() {
        let dir = env::temp_dir().join(format!(
            "selandia-cap-unique-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = unique_capture_path(&dir, "Screenshot", "png");
        write_bytes_atomic(&p1, b"png-1").unwrap();
        let p2 = unique_capture_path(&dir, "Screenshot", "png");
        write_bytes_atomic(&p2, b"png-2").unwrap();
        assert_ne!(p1, p2);
        assert_eq!(fs::read(&p1).unwrap(), b"png-1");
        assert_eq!(fs::read(&p2).unwrap(), b"png-2");

        let leftover_tmps = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftover_tmps, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn selandia_capture_cli_args_and_json_contract_handle_region_edit_ocr_and_cancel() {
        let planned = Path::new("/tmp/Shots/Screenshot_1.png");
        assert_eq!(
            build_selandia_capture_region_args(planned, false),
            vec!["region", "--save", "/tmp/Shots/Screenshot_1.png", "--copy", "--json"]
        );
        assert_eq!(
            build_selandia_capture_region_args(planned, true),
            vec![
                "region",
                "--save",
                "/tmp/Shots/Screenshot_1.png",
                "--copy",
                "--annotate",
                "--json"
            ]
        );
        assert_eq!(
            build_selandia_capture_edit_args(Path::new("/tmp/in.png"), None),
            vec!["edit", "/tmp/in.png", "--copy"]
        );
        assert_eq!(
            build_selandia_capture_edit_args(
                Path::new("/tmp/in.png"),
                Some(Path::new("/tmp/out.png"))
            ),
            vec!["edit", "/tmp/in.png", "--output", "/tmp/out.png", "--copy"]
        );
        assert_eq!(
            build_selandia_capture_ocr_args(Some("chi_sim+eng")),
            vec!["region", "--ocr", "--lang", "chi_sim+eng", "--json"]
        );
        assert_eq!(
            build_selandia_capture_ocr_args(None),
            vec!["region", "--ocr", "--json"]
        );

        let region_json = br#"{
            "mode": "region",
            "geometry": { "x": 120, "y": 240, "width": 800, "height": 450 },
            "physical_size": { "width": 1000, "height": 563 },
            "saved_path": "/tmp/Shots/Screenshot_1.png",
            "copied_image": true,
            "ocr_text": null,
            "ocr_language": null,
            "copied_ocr_text": false,
            "annotations_count": 2,
            "cancelled": false
        }"#;
        let outcome = parse_selandia_capture_region_output(region_json, b"", true, planned, true)
            .expect("parse region capture outcome");
        assert_eq!(outcome.geometry, "120,240 800x450");
        assert_eq!(outcome.saved_path, PathBuf::from("/tmp/Shots/Screenshot_1.png"));
        assert!(outcome.opened_in_satty);
        assert!(outcome.copied_to_clipboard);

        // Cancelled JSON with non-zero exit code MUST map to `CaptureError::Cancelled`!
        let cancelled_json = br#"{"mode":"region","cancelled":true}"#;
        assert!(matches!(
            parse_selandia_capture_region_output(cancelled_json, b"", false, planned, false),
            Err(CaptureError::Cancelled)
        ));
        assert!(matches!(
            parse_selandia_capture_ocr_output(cancelled_json, b"", false, Some("chi_sim+eng")),
            Err(CaptureError::Cancelled)
        ));

        // OCR JSON with leading noise line parses cleanly
        let ocr_json = br#"warning: benign log
{
            "mode": "region",
            "geometry": { "x": 0, "y": 0, "width": 400, "height": 100 },
            "saved_path": null,
            "copied_image": false,
            "ocr_text": "  Selandia Nyx 2026  ",
            "ocr_language": "chi_sim+eng",
            "copied_ocr_text": true,
            "annotations_count": 0,
            "cancelled": false
        }"#;
        let ocr = parse_selandia_capture_ocr_output(ocr_json, b"", true, Some("chi_sim+eng"))
            .expect("parse OCR JSON");
        assert_eq!(ocr.text, "Selandia Nyx 2026");
        assert_eq!(ocr.language_used, "chi_sim+eng");
        assert!(ocr.copied_to_clipboard);

        // Hard error with non-JSON stdout and stderr returns `CommandFailed`
        assert!(matches!(
            parse_selandia_capture_region_output(b"", b"Wayland display closed", false, planned, false),
            Err(CaptureError::CommandFailed(msg)) if msg.contains("Wayland display closed")
        ));
    }
}
