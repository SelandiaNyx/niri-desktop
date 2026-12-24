//! Bounded subprocess runners, `wl-copy` Wayland clipboard helpers, and offline Tesseract OCR.
//!
//! # Responsibilities
//! - Streams child pipes via [`read_pipe_capped_and_drain`] (zero premature `SIGPIPE`, bounded RAM)
//!   with explicit timeout kill + thread joins on every exit path.
//! - Keeps `wl-copy` `stdout`/`stderr` redirected to `/dev/null` so forked clipboard daemons never
//!   block pipe joins.
//! - Validates preferred Tesseract `-l` tokens strictly against ASCII `[A-Za-z0-9_-]` without
//!   leading `-` so CLI `--ocr-lang` can never inject flags or path separators.
//!
//! # Non-Responsibilities
//! - Does NOT decode image files or manage filesystem temp dirs.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

use super::paths_and_io::command_in_path;

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TESSERACT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// Result of offline Tesseract OCR execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrResult {
    pub text: String,
    pub language_used: String,
    pub copied_to_clipboard: bool,
}

/// Read up to `cap` bytes from a pipe while draining the remainder into a 4 KiB scratch buffer
/// so verbose producers never abort with premature `SIGPIPE` and memory stays strictly bounded.
pub(super) fn read_pipe_capped_and_drain<R: Read>(
    mut reader: R,
    cap: usize,
) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut scratch = [0_u8; 4096];
    loop {
        let n = reader.read(&mut scratch)?;
        if n == 0 {
            break;
        }
        let rem = cap.saturating_sub(kept.len());
        if rem > 0 {
            kept.extend_from_slice(&scratch[..n.min(rem)]);
        }
    }
    Ok(kept)
}

fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let writer_handle = if let Some(data) = stdin_bytes {
        let owned = data.to_vec();
        child.stdin.take().and_then(|mut stdin| {
            thread::Builder::new()
                .name("niridesk-capture-stdin".to_string())
                .spawn(move || {
                    let _ = stdin.write_all(&owned);
                })
                .ok()
        })
    } else {
        None
    };

    let stdout_handle = child.stdout.take().and_then(|stdout| {
        thread::Builder::new()
            .name("niridesk-capture-stdout".to_string())
            .spawn(move || read_pipe_capped_and_drain(stdout, max_stdout))
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-stderr".to_string())
            .spawn(move || read_pipe_capped_and_drain(stderr, 64 * 1024))
            .ok()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "{program} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer_handle {
                    let _ = h.join();
                }
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    Ok((status, stdout, stderr))
}

/// Run a stdin-only helper (such as `wl-copy`) with `stdout`/`stderr` strictly redirected to
/// `/dev/null` so a forked clipboard daemon inheriting `fd 2` can never deadlock pipe joins.
fn run_stdin_only_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<std::process::ExitStatus, CaptureError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let writer_handle = {
        let owned = stdin_bytes.to_vec();
        child.stdin.take().and_then(|mut stdin| {
            thread::Builder::new()
                .name("niridesk-capture-wlcopy-stdin".to_string())
                .spawn(move || {
                    let _ = stdin.write_all(&owned);
                })
                .ok()
        })
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "{program} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    Ok(status)
}

/// Publish raw bytes with `mime_type` to the Wayland clipboard via `wl-copy` with bounded timeout.
pub fn copy_bytes_to_wl_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), CaptureError> {
    if !command_in_path("wl-copy") {
        return Err(CaptureError::MissingTool("wl-copy".into()));
    }
    let status = run_stdin_only_with_timeout(
        "wl-copy",
        &["--type", mime_type],
        bytes,
        WL_COPY_TIMEOUT,
    )?;
    if status.success() {
        Ok(())
    } else {
        Err(CaptureError::CommandFailed(format!(
            "wl-copy --type {mime_type} exited with status {status}"
        )))
    }
}

/// Copy a PNG image directly to the Wayland clipboard (`wl-copy --type image/png`).
pub fn copy_png_to_clipboard(png_bytes: &[u8]) -> Result<(), CaptureError> {
    copy_bytes_to_wl_clipboard("image/png", png_bytes)
}

/// Copy UTF-8 text directly to the Wayland clipboard (`wl-copy --type text/plain;charset=utf-8`).
pub fn copy_text_to_clipboard(text: &str) -> Result<(), CaptureError> {
    copy_bytes_to_wl_clipboard("text/plain;charset=utf-8", text.as_bytes())
}

/// Parse `tesseract --list-langs` output into installed language codes (e.g. `["chi_sim", "eng", "osd"]`).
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

/// Query installed Tesseract traineddata packs on the host with bounded timeout.
pub fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    if !command_in_path("tesseract") {
        return Err(CaptureError::MissingTool("tesseract".into()));
    }
    let (_, stdout, stderr) = run_command_with_timeout(
        "tesseract",
        &["--list-langs"],
        None,
        TESSERACT_LIST_TIMEOUT,
        256 * 1024,
    )?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    Ok(parse_tesseract_list_langs(&combined))
}

fn is_valid_tesseract_lang_token(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 32
        && !part.starts_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Resolve the optimal `-l` language spec (`"chi_sim+eng"` when available, automatically falling
/// back to `"eng"` or the first installed non-OSD pack if `chi_sim` is absent).
/// Rejects tokens containing flags (`-`), path separators, or non-identifier characters even when
/// `installed` is empty.
pub fn resolve_ocr_language_spec(preferred: Option<&str>, installed: &[String]) -> String {
    let has_lang = |code: &str| installed.iter().any(|l| l == code);

    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        let valid_parts: Vec<&str> = pref
            .split('+')
            .map(str::trim)
            .filter(|part| {
                is_valid_tesseract_lang_token(part) && (installed.is_empty() || has_lang(part))
            })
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

/// Run offline Tesseract OCR on in-memory PNG bytes (`tesseract stdin stdout -l <lang>`)
/// with bounded timeout and output cap, optionally copying recognized text to the clipboard.
pub fn run_ocr_on_png_bytes(
    png_bytes: &[u8],
    preferred_lang: Option<&str>,
    copy_text: bool,
) -> Result<OcrResult, CaptureError> {
    let installed = list_installed_tesseract_langs()?;
    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed);

    let (status, stdout, stderr) = run_command_with_timeout(
        "tesseract",
        &["stdin", "stdout", "-l", &lang_spec],
        Some(png_bytes),
        TESSERACT_OCR_TIMEOUT,
        MAX_TESSERACT_OUTPUT_BYTES,
    )?;
    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "tesseract -l {lang_spec} failed: {stderr_str}"
        )));
    }

    let text = String::from_utf8_lossy(&stdout).trim().to_string();
    let mut copied_to_clipboard = false;
    if copy_text && !text.is_empty() {
        copied_to_clipboard = copy_text_to_clipboard(&text).is_ok();
    }

    Ok(OcrResult {
        text,
        language_used: lang_spec,
        copied_to_clipboard,
    })
}
