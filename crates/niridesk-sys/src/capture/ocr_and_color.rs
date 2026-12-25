//! Offline Tesseract OCR (`chi_sim+eng` / `eng`) and persistent 24-color picked swatch ring
//! buffer (SQLite WAL + atomic `color_swatches.json` mirror).
//!
//! Does NOT own screenshot capture CLI/JSON ([`super::screenshot`]) or screen recording
//! ([`super::recorder`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::apps_and_store::{ColorSwatchInfo, eval_omni_expression};
use crate::db::{ColorSwatchRow, MAX_COLOR_SWATCHES, StateStore, state_root_dir};
use crate::niri::NiriClient;

use super::screenshot::{
    build_niridesk_capture_ocr_args, parse_niridesk_capture_ocr_output,
    resolve_niridesk_capture_binary,
};
use super::{
    CAPTURE_INTERACTIVE_TIMEOUT, CAPTURE_OCR_TIMEOUT, CAPTURE_TOOL_TIMEOUT, CaptureError,
    command_in_path, current_unix_ms,
};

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

/// Interactive screen OCR via native `niridesk-capture region --ocr --json`.
pub async fn run_screen_ocr(
    preferred_lang: Option<&str>,
    _copy_to_clipboard: bool,
) -> Result<OcrOutcome, CaptureError> {
    let bin = resolve_niridesk_capture_binary()
        .ok_or_else(|| CaptureError::MissingTool("niridesk-capture".into()))?;
    let args = build_niridesk_capture_ocr_args(preferred_lang);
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
    .map_err(|_| CaptureError::CommandFailed("niridesk-capture OCR timed out".into()))??;
    parse_niridesk_capture_ocr_output(
        &out.stdout,
        &out.stderr,
        out.status.success(),
        preferred_lang,
    )
}

/// Alias for [`run_screen_ocr`]: interactive region OCR preferring native `niridesk-capture`.
pub async fn capture_region_ocr(
    preferred_lang: Option<&str>,
    copy_to_clipboard: bool,
) -> Result<OcrOutcome, CaptureError> {
    run_screen_ocr(preferred_lang, copy_to_clipboard).await
}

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
    let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(path, 256 * 1024, true) else {
        return Vec::new();
    };
    let mut list: Vec<PickedColorSwatch> = serde_json::from_slice(&bytes).unwrap_or_default();
    list.truncate(MAX_COLOR_SWATCHES);
    list
}

fn save_swatches_json_atomic(path: &Path, swatches: &[PickedColorSwatch]) -> Result<(), CaptureError> {
    let mut bytes = serde_json::to_vec_pretty(swatches)?;
    bytes.push(b'\n');
    crate::fs_safe::atomic_write_bytes_strict(path, &bytes, 0o600, true)?;
    Ok(())
}

/// Interactive Niri color picker (`NiriClient::pick_color()`): records the picked color into
/// the 24-color SQLite/JSON ring buffer. Clipboard writing is performed by the GTK/Wayland caller
/// so `niridesk-sys` stays free of external `wl-copy` subprocesses.
pub async fn pick_screen_color_and_store(
    client: &NiriClient,
    store: &StateStore,
    _copy_to_clipboard: bool,
) -> Result<Option<PickedColorSwatch>, CaptureError> {
    let Some((r, g, b)) = client.pick_color().await? else {
        return Ok(None);
    };
    let json_path = default_color_swatches_json_path();
    let swatch = record_picked_color_swatch(store, Some(&json_path), r, g, b, 255)?;
    Ok(Some(swatch))
}
