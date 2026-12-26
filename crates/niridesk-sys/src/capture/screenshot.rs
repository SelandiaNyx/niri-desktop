//! Native `niridesk-capture` screenshot CLI orchestration, JSON contract parsing, and Niri IPC
//! zero-copy screenshot actions.
//!
//! Does NOT own screen recording ([`super::recorder`]) or OCR/color swatches ([`super::ocr_and_color`]).

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::cmd_env::{SAFE_SYSTEM_PATH, resolve_abs_bin_in_path};
use crate::fs_safe;
use crate::niri::{NiriAction, NiriClient};
use crate::polkit::{PkexecError, run_command_output_bounded_async};

use super::ocr_and_color::OcrOutcome;
use super::{
    CAPTURE_INTERACTIVE_TIMEOUT, CaptureError, default_screenshots_dir, unique_capture_path,
};

/// Resolve the native `niridesk-capture` binary (sibling to `current_exe()` first, then `$PATH`
/// and `SAFE_SYSTEM_PATH`).
pub fn resolve_niridesk_capture_binary() -> Option<PathBuf> {
    crate::wallpaper_engine::resolve_suite_binary("niridesk-capture")
        .or_else(|| resolve_abs_bin_in_path("niridesk-capture"))
}

/// Validated absolute path keys forwarded to `niridesk-capture` (and its child `ffmpeg`/`tesseract`).
const CAPTURE_ABS_PATH_ENV_KEYS: &[&str] = &[
    "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME",
    "XDG_PICTURES_DIR", "XDG_VIDEOS_DIR", "TMPDIR", "TESSDATA_PREFIX",
    "PIPEWIRE_RUNTIME_DIR", "LIBVA_DRIVERS_PATH", "XAUTHORITY",
];

/// Validated non-path runtime/GPU/locale/media keys forwarded to `niridesk-capture`.
const CAPTURE_SESSION_ENV_KEYS: &[&str] = &[
    "XDG_DATA_DIRS", "XDG_CONFIG_DIRS", "LANG", "LC_ALL", "LC_CTYPE", "LC_MESSAGES",
    "PULSE_SERVER", "PULSE_COOKIE", "PIPEWIRE_REMOTE",
    "LIBVA_DRIVER_NAME", "VDPAU_DRIVER", "NVIDIA_DRIVER_CAPABILITIES", "DISPLAY",
    "GSK_RENDERER", "GDK_BACKEND", "GTK_THEME", "GTK_ICON_THEME",
    "XCURSOR_THEME", "XCURSOR_SIZE", "DRI_PRIME", "MESA_LOADER_DRIVER_OVERRIDE",
    "__GLX_VENDOR_LIBRARY_NAME", "__NV_PRIME_RENDER_OFFLOAD", "__VK_LAYER_NV_optimus",
];

// Mirrors `cmd_env.rs` private validators (kept local until `cmd_env` exposes an abs-path helper).
fn has_no_control_bytes(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val.to_str().is_none_or(|s| !s.chars().any(char::is_control))
}

fn is_valid_abs_env_path(val: &OsStr) -> bool {
    has_no_control_bytes(val) && Path::new(val).is_absolute()
}

pub(super) fn is_valid_abs_no_parent_env_path(val: &OsStr) -> bool {
    is_valid_abs_env_path(val)
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn is_valid_wayland_display(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    has_no_control_bytes(val)
        && !bytes.contains(&b'/')
        && !bytes.contains(&b'\\')
        && bytes != b"."
        && !bytes.windows(2).any(|w| w == b"..")
}

fn is_valid_session_type(val: &OsStr) -> bool {
    matches!(
        val.as_bytes(),
        b"wayland" | b"x11" | b"tty" | b"mir" | b"unspecified"
    )
}

fn resolve_trusted_home_dir() -> Option<OsString> {
    if let Ok(home) = fs_safe::resolve_home_dir_trusted()
        && is_valid_abs_env_path(home.as_os_str())
    {
        return Some(home.into_os_string());
    }
    fs_safe::lookup_effective_user_passwd()
        .ok()
        .map(|info| info.home_dir)
        .filter(|p| is_valid_abs_env_path(p.as_os_str()))
        .map(PathBuf::into_os_string)
}

fn validated_niridesk_capture_bin() -> Result<PathBuf, CaptureError> {
    let bin = resolve_niridesk_capture_binary()
        .ok_or_else(|| CaptureError::MissingTool("niridesk-capture".into()))?;
    let valid_path = is_valid_abs_no_parent_env_path(bin.as_os_str());
    let executable =
        fs::metadata(&bin).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0);
    if !valid_path || !executable {
        return Err(CaptureError::CommandFailed(
            "rejected unsafe niridesk-capture binary path".into(),
        ));
    }
    Ok(bin)
}

fn collect_niridesk_capture_env() -> Vec<(&'static str, OsString)> {
    // Allowlist after `env_clear()` drops `LD_*`/`BASH_ENV`/`ENV`/`FFREPORT` and leaked secrets
    // while keeping Wayland, Niri IPC, DBus, XDG, locale, audio, and GPU encoder vars working.
    let mut vars = vec![
        ("PATH", OsString::from(SAFE_SYSTEM_PATH)),
        ("NO_COLOR", OsString::from("1")),
    ];
    if let Some(home) = resolve_trusted_home_dir() {
        vars.push(("HOME", home));
    }
    if let Some(val) = env::var_os("XDG_RUNTIME_DIR").filter(|v| is_valid_abs_env_path(v)) {
        vars.push(("XDG_RUNTIME_DIR", val));
    }
    if let Some(val) = env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| has_no_control_bytes(v)) {
        vars.push(("DBUS_SESSION_BUS_ADDRESS", val));
    }
    if let Some(val) = env::var_os("WAYLAND_DISPLAY").filter(|v| is_valid_wayland_display(v)) {
        vars.push(("WAYLAND_DISPLAY", val));
    }
    if let Some(val) = env::var_os("XDG_SESSION_TYPE").filter(|v| is_valid_session_type(v)) {
        vars.push(("XDG_SESSION_TYPE", val));
    }
    if let Some(val) = env::var_os("NIRI_SOCKET").filter(|v| is_valid_abs_env_path(v)) {
        vars.push(("NIRI_SOCKET", val));
    }
    for &key in CAPTURE_ABS_PATH_ENV_KEYS {
        if let Some(val) = env::var_os(key).filter(|v| is_valid_abs_no_parent_env_path(v)) {
            vars.push((key, val));
        }
    }
    for &key in CAPTURE_SESSION_ENV_KEYS {
        if let Some(val) = env::var_os(key).filter(|v| has_no_control_bytes(v)) {
            vars.push((key, val));
        }
    }
    vars
}

/// Build a sanitized Tokio `Command` for `niridesk-capture` preserving sibling-first resolution.
pub(super) fn sanitized_niridesk_capture_tokio_command() -> Result<Command, CaptureError> {
    let bin = validated_niridesk_capture_bin()?;
    let mut cmd = Command::new(bin);
    cmd.env_clear().stdin(Stdio::null()).kill_on_drop(true);
    for (key, val) in collect_niridesk_capture_env() {
        cmd.env(key, val);
    }
    Ok(cmd)
}

/// Build a sanitized `std::process::Command` for `niridesk-capture` preserving sibling-first lookup.
pub(super) fn sanitized_niridesk_capture_std_command()
-> Result<std::process::Command, CaptureError> {
    let bin = validated_niridesk_capture_bin()?;
    let mut cmd = std::process::Command::new(bin);
    cmd.env_clear().stdin(Stdio::null());
    for (key, val) in collect_niridesk_capture_env() {
        cmd.env(key, val);
    }
    Ok(cmd)
}

/// Return `true` when the native `niridesk-capture` binary is installed or built alongside `current_exe()`.
pub fn is_niridesk_capture_available() -> bool {
    resolve_niridesk_capture_binary().is_some()
}

/// Logical geometry payload emitted by `niridesk-capture --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriDeskCaptureGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl NiriDeskCaptureGeometry {
    pub fn to_slurp_string(self) -> String {
        format!("{},{} {}x{}", self.x, self.y, self.width, self.height)
    }
}

/// Physical pixel dimensions payload emitted by `niridesk-capture --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriDeskCaptureDimensions {
    pub width: u32,
    pub height: u32,
}

/// Structured JSON output emitted by `niridesk-capture ... --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriDeskCaptureJson {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub geometry: Option<NiriDeskCaptureGeometry>,
    #[serde(default)]
    pub physical_size: Option<NiriDeskCaptureDimensions>,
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

/// Build CLI arguments for `niridesk-capture region` screenshot capture.
pub fn build_niridesk_capture_region_args(saved_path: &Path, annotate: bool) -> Vec<String> {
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

/// Build CLI arguments for `niridesk-capture edit <path>`.
pub fn build_niridesk_capture_edit_args(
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

/// Build CLI arguments for `niridesk-capture region --ocr --json`.
///
/// NOTE: `niridesk-capture region --ocr` copies recognized OCR text to the Wayland clipboard
/// automatically without `--copy` (passing `--copy` alongside `--ocr` would copy the cropped PNG
/// afterward and overwrite the OCR text on the clipboard).
pub fn build_niridesk_capture_ocr_args(preferred_lang: Option<&str>) -> Vec<String> {
    let mut args = vec!["region".to_string(), "--ocr".to_string()];
    if let Some(lang) = preferred_lang.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--lang".to_string());
        args.push(lang.to_string());
    }
    args.push("--json".to_string());
    args
}

/// Parse `niridesk-capture --json` stdout into [`NiriDeskCaptureJson`].
pub fn parse_niridesk_capture_json(stdout: &[u8]) -> Result<NiriDeskCaptureJson, serde_json::Error> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if let Ok(parsed) = serde_json::from_str::<NiriDeskCaptureJson>(trimmed) {
        return Ok(parsed);
    }
    if let Some(start) = trimmed.find('{') {
        return serde_json::from_str::<NiriDeskCaptureJson>(&trimmed[start..]);
    }
    serde_json::from_str::<NiriDeskCaptureJson>(trimmed)
}

pub(super) fn parse_niridesk_capture_region_output(
    stdout: &[u8],
    stderr: &[u8],
    status_ok: bool,
    planned_path: &Path,
    annotate: bool,
) -> Result<RegionScreenshotOutcome, CaptureError> {
    match parse_niridesk_capture_json(stdout) {
        Ok(parsed) => {
            if parsed.cancelled {
                return Err(CaptureError::Cancelled);
            }
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "niridesk-capture region exited non-zero".to_string()
                } else {
                    err_msg
                }));
            }
            let geometry = parsed
                .geometry
                .map(NiriDeskCaptureGeometry::to_slurp_string)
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
                    "niridesk-capture region failed".to_string()
                } else {
                    err_msg
                }));
            }
            Err(CaptureError::Json(json_err))
        }
    }
}

pub(super) fn parse_niridesk_capture_ocr_output(
    stdout: &[u8],
    stderr: &[u8],
    status_ok: bool,
    preferred_lang: Option<&str>,
) -> Result<OcrOutcome, CaptureError> {
    match parse_niridesk_capture_json(stdout) {
        Ok(parsed) => {
            if parsed.cancelled {
                return Err(CaptureError::Cancelled);
            }
            if !status_ok {
                let err_msg = String::from_utf8_lossy(stderr).trim().to_string();
                return Err(CaptureError::CommandFailed(if err_msg.is_empty() {
                    "niridesk-capture region --ocr exited non-zero".to_string()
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
                    "niridesk-capture region --ocr failed".to_string()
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

/// Capture a Wayland screen region using native `niridesk-capture`.
pub async fn capture_region_screenshot(
    save_dir: Option<&Path>,
    open_in_satty: bool,
) -> Result<RegionScreenshotOutcome, CaptureError> {
    let target_dir = save_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_screenshots_dir);

    let mut cmd = sanitized_niridesk_capture_tokio_command()?;
    fs::create_dir_all(&target_dir)?;
    let planned_path = unique_capture_path(&target_dir, "Screenshot", "png");
    let args = build_niridesk_capture_region_args(&planned_path, open_in_satty);
    cmd.args(&args);
    let out = run_command_output_bounded_async(
        cmd,
        CAPTURE_INTERACTIVE_TIMEOUT,
        1024 * 1024,
        "niridesk-capture",
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut { .. } => {
            CaptureError::CommandFailed("niridesk-capture timed out".into())
        }
        PkexecError::Io(io_err) => CaptureError::Io(io_err),
        other => CaptureError::CommandFailed(other.to_string()),
    })?;
    parse_niridesk_capture_region_output(
        &out.stdout,
        &out.stderr,
        out.status.success(),
        &planned_path,
        open_in_satty,
    )
}

/// Open an existing image file in native `niridesk-capture edit <path>` (detached, reaps child).
pub fn open_image_in_satty(image_path: &Path, output_path: Option<&Path>) -> Result<u32, CaptureError> {
    let mut cmd = sanitized_niridesk_capture_std_command()?;
    let args = build_niridesk_capture_edit_args(image_path, output_path);
    cmd.args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let _ = std::thread::Builder::new()
        .name("niridesk-capture-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(pid)
}

/// Alias for [`open_image_in_satty`]: opens `niridesk-capture edit <path>`.
pub fn open_in_satty(image_path: &Path, output_path: Option<&Path>) -> Result<u32, CaptureError> {
    open_image_in_satty(image_path, output_path)
}
