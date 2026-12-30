//! Offline Tesseract OCR (`chi_sim+eng` / `eng`) and persistent 24-color picked swatch ring
//! buffer (SQLite WAL + atomic `color_swatches.json` mirror).
//!
//! Does NOT own screenshot capture CLI/JSON ([`super::screenshot`]) or screen recording
//! ([`super::recorder`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::apps_and_store::{ColorSwatchInfo, eval_omni_expression};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::db::{ColorSwatchRow, MAX_COLOR_SWATCHES, StateStore, state_root_dir};
use crate::niri::NiriClient;
use crate::polkit::{PkexecError, read_async_stream_bounded, run_command_output_bounded_async};

use super::screenshot::{
    build_niridesk_capture_ocr_args, is_valid_abs_no_parent_env_path,
    parse_niridesk_capture_ocr_output, sanitized_niridesk_capture_tokio_command,
};
use super::{
    CAPTURE_INTERACTIVE_TIMEOUT, CAPTURE_OCR_TIMEOUT, CAPTURE_TOOL_TIMEOUT, CaptureError,
    current_unix_ms,
};

const MAX_TESSERACT_LIST_LANGS_BYTES: usize = 512 * 1024;
const MAX_NIRIDESK_CAPTURE_OCR_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_OCR_PNG_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_OCR_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_OCR_STDERR_BYTES: usize = 256 * 1024;
pub(super) const MAX_TESSERACT_LANG_SPEC_LEN: usize = 64;
const OCR_REAP_GRACE: Duration = Duration::from_millis(200);

fn map_bounded_cmd_error(err: PkexecError) -> CaptureError {
    match err {
        PkexecError::Io(io_err) => CaptureError::Io(io_err),
        other => CaptureError::CommandFailed(other.to_string()),
    }
}

/// Validate a Tesseract `-l` language specification against flag injection, empty `+` segments,
/// leading `-` segments, and excessive length.
pub(super) fn is_safe_tesseract_lang_spec(spec: &str) -> bool {
    !spec.is_empty()
        && spec.len() <= MAX_TESSERACT_LANG_SPEC_LEN
        && spec.split('+').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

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

fn build_tesseract_command() -> Result<Command, CaptureError> {
    let mut cmd = match sanitized_tokio_command("tesseract", SessionEnvScope::Minimal) {
        Ok(cmd) => cmd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CaptureError::MissingTool("tesseract".into()));
        }
        Err(err) => return Err(CaptureError::Io(err)),
    };
    if let Some(prefix) = std::env::var_os("TESSDATA_PREFIX")
        && is_valid_abs_no_parent_env_path(&prefix)
    {
        cmd.env("TESSDATA_PREFIX", prefix);
    }
    Ok(cmd)
}

/// Query installed Tesseract language packs on the system.
pub async fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    let mut cmd = build_tesseract_command()?;
    cmd.arg("--list-langs");
    let out = run_command_output_bounded_async(
        cmd,
        CAPTURE_TOOL_TIMEOUT,
        MAX_TESSERACT_LIST_LANGS_BYTES,
        "tesseract --list-langs",
    )
    .await
    .map_err(map_bounded_cmd_error)?;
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
            .filter(|part| {
                !part.is_empty()
                    && is_safe_tesseract_lang_spec(part)
                    && (installed.is_empty() || has_lang(part))
            })
            .collect();
        if !valid_parts.is_empty() {
            let joined = valid_parts.join("+");
            if is_safe_tesseract_lang_spec(&joined) {
                return joined;
            }
        }
    }

    let resolved = if has_lang("chi_sim") && has_lang("eng") {
        "chi_sim+eng".to_string()
    } else if has_lang("chi_sim") {
        "chi_sim".to_string()
    } else if has_lang("eng") || installed.is_empty() {
        "eng".to_string()
    } else {
        installed
            .iter()
            .find(|l| l.as_str() != "osd" && is_safe_tesseract_lang_spec(l))
            .cloned()
            .unwrap_or_else(|| "eng".to_string())
    };
    if is_safe_tesseract_lang_spec(&resolved) {
        resolved
    } else {
        "eng".to_string()
    }
}

/// Run offline Tesseract OCR on in-memory PNG bytes (`tesseract stdin stdout -l <lang>`).
pub async fn run_png_bytes_ocr(
    png_bytes: &[u8],
    preferred_lang: Option<&str>,
) -> Result<OcrOutcome, CaptureError> {
    if png_bytes.is_empty() {
        return Err(CaptureError::CommandFailed(
            "OCR PNG input is empty".into(),
        ));
    }
    if png_bytes.len() > MAX_OCR_PNG_INPUT_BYTES {
        return Err(CaptureError::CommandFailed(format!(
            "OCR PNG input exceeds {MAX_OCR_PNG_INPUT_BYTES} byte limit (got {} bytes)",
            png_bytes.len()
        )));
    }
    if preferred_lang
        .map(str::trim)
        .is_some_and(|lang| !lang.is_empty() && !is_safe_tesseract_lang_spec(lang))
    {
        return Err(CaptureError::CommandFailed(
            "rejected unsafe OCR language specification".into(),
        ));
    }

    let installed = list_installed_tesseract_langs().await?;
    let candidate_lang = resolve_ocr_language_spec(preferred_lang, &installed);
    let lang_spec = if is_safe_tesseract_lang_spec(&candidate_lang) {
        candidate_lang
    } else {
        "eng".to_string()
    };

    let mut cmd = build_tesseract_command()?;
    let mut child = cmd
        .args(["stdin", "stdout", "-l", &lang_spec])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;

    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    // Drive stdin write, bounded stdout/stderr draining, and child exit concurrently so large
    // PNG inputs or verbose OCR output cannot deadlock pipes or trigger SIGPIPE.
    let ocr_fut = async {
        let write_stdin_fut = async {
            if let Some(mut stdin) = stdin_pipe {
                let res = stdin.write_all(png_bytes).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
                res
            } else {
                Ok(())
            }
        };
        let stdout_fut = async {
            match stdout_pipe {
                Some(r) => read_async_stream_bounded(r, MAX_OCR_STDOUT_BYTES).await,
                None => Vec::new(),
            }
        };
        let stderr_fut = async {
            match stderr_pipe {
                Some(r) => read_async_stream_bounded(r, MAX_OCR_STDERR_BYTES).await,
                None => Vec::new(),
            }
        };
        tokio::join!(write_stdin_fut, stdout_fut, stderr_fut, child.wait())
    };

    let (stdin_res, stdout, stderr, status_res) =
        match tokio::time::timeout(CAPTURE_OCR_TIMEOUT, ocr_fut).await {
            Ok(res) => res,
            Err(_) => {
                let _ = child.start_kill();
                if tokio::time::timeout(OCR_REAP_GRACE, child.wait())
                    .await
                    .is_err()
                {
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                    });
                }
                return Err(CaptureError::CommandFailed("tesseract timed out".into()));
            }
        };

    let status = status_res?;
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "tesseract -l {lang_spec} failed: {stderr_text}"
        )));
    }
    stdin_res?;

    let recognized = String::from_utf8_lossy(&stdout).trim().to_string();
    Ok(OcrOutcome {
        text: recognized,
        language_used: lang_spec,
        copied_to_clipboard: false,
    })
}

/// Interactive screen OCR via native `niridesk-capture region --ocr --json`.
pub async fn run_screen_ocr(
    preferred_lang: Option<&str>,
    copy_to_clipboard: bool,
) -> Result<OcrOutcome, CaptureError> {
    if preferred_lang
        .map(str::trim)
        .is_some_and(|lang| !lang.is_empty() && !is_safe_tesseract_lang_spec(lang))
    {
        return Err(CaptureError::CommandFailed(
            "rejected unsafe OCR language specification".into(),
        ));
    }
    // An old capture helper always copies. The explicit opt-out must cross
    // the process boundary and is never retried as a legacy OCR command.
    if !copy_to_clipboard {
        return super::recognition::no_copy_ocr(preferred_lang).await;
    }
    let mut cmd = sanitized_niridesk_capture_tokio_command()?;
    let args = build_niridesk_capture_ocr_args(preferred_lang);
    cmd.args(&args);
    let out = run_command_output_bounded_async(
        cmd,
        CAPTURE_INTERACTIVE_TIMEOUT,
        MAX_NIRIDESK_CAPTURE_OCR_BYTES,
        "niridesk-capture region --ocr",
    )
    .await
    .map_err(map_bounded_cmd_error)?;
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
