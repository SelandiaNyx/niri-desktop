//! Offline OCR and Wayland clipboard handoff. Use sealed input and bounded
//! anonymous results on a worker. Respect a live wl-copy owner only after a
//! complete handoff. Keep language, MIME, environment and text validation
//! independent from child lifetime management in child_group::transfer.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::child_group::transfer;
use crate::error::CaptureError;

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TESSERACT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIAGNOSTICS: usize = 64 * 1024;
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin";

fn is_safe_env_value(val: &OsStr) -> bool {
    let b = val.as_bytes();
    !b.is_empty() && !b.iter().any(u8::is_ascii_control)
}

/// Reject raw `.` / `..` path segments without `Path::components()` normalizing internal `CurDir`.
fn has_dot_segment(bytes: &[u8]) -> bool {
    bytes.split(|&b| b == b'/').any(|seg| seg == b"." || seg == b"..")
}

pub(super) fn is_safe_abs_env_path(val: &OsStr) -> bool {
    let b = val.as_bytes();
    is_safe_env_value(val) && b.starts_with(b"/") && !has_dot_segment(b)
}

fn is_safe_wayland_display(val: &OsStr) -> bool {
    let b = val.as_bytes();
    if !is_safe_env_value(val) { return false; }
    if b.starts_with(b"/") { !has_dot_segment(b) } else { b != b"." && b != b".." && !b.contains(&b'/') }
}

/// Strictly resolve a bare executable name in absolute, dot-segment-free, control-free `path_var`
/// segments so subprocess launches never consult CWD or parent `PATH` after `env_clear()`.
pub(super) fn resolve_bin_in_path_env(bin: &str, path_var: &OsStr) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.starts_with('-') || bin.contains(['/', '\0']) {
        return None;
    }
    env::split_paths(path_var).find_map(|dir| {
        let bytes = dir.as_os_str().as_bytes();
        if bytes.is_empty() || bytes.iter().any(u8::is_ascii_control) || !bytes.starts_with(b"/")
            || has_dot_segment(bytes)
        {
            return None;
        }
        let cand = dir.join(bin);
        fs::metadata(&cand)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(cand)
    })
}

fn resolve_bin_in_abs_path(bin: &str) -> Option<PathBuf> {
    resolve_bin_in_path_env(bin, &env::var_os("PATH")?)
}

#[cfg(test)]
fn resolve_program(program: &str) -> Result<PathBuf, CaptureError> {
    let reject = || CaptureError::CommandFailed(format!(
        "rejected unsafe command name: {}", sanitize_status_text(program, 64)
    ));
    if program.is_empty() || program.starts_with('-') || program.contains('\0') { return Err(reject()); }
    #[cfg(test)]
    if program.starts_with('/') {
        return if has_dot_segment(program.as_bytes()) { Err(reject()) } else { Ok(PathBuf::from(program)) };
    }
    if program.contains('/') { return Err(reject()); }
    resolve_bin_in_abs_path(program).ok_or_else(|| CaptureError::MissingTool(program.into()))
}

/// Consume the payload of a 7-bit `ESC`-initiated sequence (CSI, OSC/DCS/SOS/PM/APC string
/// sequences terminated by BEL/`\x1b\\`/C1 ST, or ECMA-48 intermediate+final non-CSI escapes).
fn skip_escape_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.peek().copied() {
        Some('[') => {
            let _ = chars.next();
            let _ = chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let _ = chars.next();
            while let Some(c) = chars.next() {
                if c == '\x07' || c == '\u{009C}' {
                    break;
                }
                if c == '\x1b' && chars.peek() == Some(&'\\') {
                    let _ = chars.next();
                    break;
                }
            }
        }
        Some(c) if (' '..='~').contains(&c) => {
            while let Some(&nc) = chars.peek() {
                if (' '..='/').contains(&nc) {
                    let _ = chars.next();
                    continue;
                }
                if ('0'..='~').contains(&nc) {
                    let _ = chars.next();
                }
                break;
            }
        }
        _ => {}
    }
}

/// Strip ANSI CSI, OSC, DCS/SOS/PM/APC, and non-CSI escape payloads, Unicode Bidi format chars,
/// and control characters from single-line error/status strings, collapsing whitespace runs and
/// capping length to `max_chars`.
pub(super) fn sanitize_status_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 { return String::new(); }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut chars = raw.chars().peekable();
    let (mut pending_space, mut count) = (false, 0_usize);
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            skip_escape_sequence(&mut chars);
            continue;
        }
        if crate::sanitize::is_bidi_or_invisible_format(ch) { continue; }
        if ch.is_whitespace() { pending_space = !out.is_empty(); continue; }
        if ch.is_control() { continue; }
        if pending_space {
            if count + 1 >= max_chars { break; }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars { break; }
        out.push(ch);
        count += 1;
    }
    out
}

/// Strip ANSI escape sequences, Trojan Source Bidi overrides/isolates, and non-layout control
/// chars from OCR text while preserving normal line breaks (`\n`) and tabs (`\t`).
pub(super) fn sanitize_ocr_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' { skip_escape_sequence(&mut chars); continue; }
        if !crate::sanitize::is_bidi_or_invisible_format(ch)
            && (!ch.is_control() || matches!(ch, '\n' | '\t'))
        {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn is_mime_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+!#$&^~".contains(&b))
}

fn is_mime_param_value(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

/// Validate that `mime_type` is a safe `type/subtype[;key=val]` token without leading `-`,
/// whitespace, control, or Unicode Bidi characters (prevents `wl-copy` flag injection).
pub(super) fn is_valid_mime_type(mime_type: &str) -> bool {
    if mime_type.is_empty() || mime_type.len() > 128 || mime_type.starts_with('-') { return false; }
    let mut sections = mime_type.split(';');
    let Some((top, sub)) = sections.next().and_then(|e| e.split_once('/')) else { return false; };
    if sub.contains('/') || !is_mime_token(top) || !is_mime_token(sub) { return false; }
    sections.all(|p| p.trim().split_once('=').is_some_and(|(k, v)| is_mime_token(k) && is_mime_param_value(v)))
}

/// Result of offline Tesseract OCR execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrResult {
    pub text: String,
    pub language_used: String,
    pub copied_to_clipboard: bool,
}

fn helper(exe: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C");
    cmd
}

#[cfg(test)]
pub(super) fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let exe = resolve_program(program)?;
    let output = transfer::scan(
        &mut helper(&exe, args),
        program,
        stdin_bytes,
        timeout,
        max_stdout,
        64 * 1024,
    )?;
    Ok((output.status, output.stdout, output.stderr))
}

#[cfg(test)]
pub(super) fn run_stdin_only_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<std::process::ExitStatus, CaptureError> {
    let exe = resolve_program(program)?;
    transfer::clipboard(&mut helper(&exe, args), stdin_bytes, timeout)
}

/// Publish raw bytes with `mime_type` to the Wayland clipboard via `wl-copy` with bounded timeout.
pub fn copy_bytes_to_wl_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), CaptureError> {
    if !is_valid_mime_type(mime_type) {
        return Err(CaptureError::CommandFailed(format!(
            "rejected unsafe clipboard MIME type: {}",
            sanitize_status_text(mime_type, 64)
        )));
    }
    let Some(wl_copy_bin) = resolve_bin_in_abs_path("wl-copy") else {
        return Err(CaptureError::MissingTool("wl-copy".into()));
    };
    let type_arg = format!("--type={mime_type}");
    let mut cmd = helper(&wl_copy_bin, &[type_arg.as_str()]);
    // Reject a malformed explicit address instead of silently selecting a
    // different display. With an unset address Wayland uses its default.
    if let Some(wd) = env::var_os("WAYLAND_DISPLAY") {
        if !is_safe_wayland_display(&wd) {
            return Err(CaptureError::CommandFailed(
                "invalid Wayland display".into(),
            ));
        }
        cmd.env("WAYLAND_DISPLAY", wd);
    }
    if let Some(rt) = env::var_os("XDG_RUNTIME_DIR") {
        if !is_safe_abs_env_path(&rt) {
            return Err(CaptureError::CommandFailed(
                "invalid runtime directory".into(),
            ));
        }
        cmd.env("XDG_RUNTIME_DIR", rt);
    }
    let status = transfer::clipboard(&mut cmd, bytes, WL_COPY_TIMEOUT)?;
    if status.success() {
        Ok(())
    } else {
        Err(CaptureError::CommandFailed(format!(
            "wl-copy {type_arg} failed ({status})"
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

/// Parse `tesseract --list-langs` output into validated installed language codes
/// (e.g. `["chi_sim", "eng", "osd"]`), discarding flags, Bidi/control chars, and path tokens.
pub fn parse_tesseract_list_langs(stdout: &str) -> Vec<String> {
    // Even within the byte cap an unexpected helper can return tens of
    // thousands of distinct short tokens. Keep first-seen order in linear time.
    let mut seen = std::collections::HashSet::new();
    let mut langs = Vec::new();
    for line in stdout.lines().map(str::trim) {
        if is_valid_tesseract_lang_token(line) && seen.insert(line) {
            langs.push(line.to_string());
        }
    }
    langs
}

fn list_installed_tesseract_langs_at(tesseract_bin: &Path) -> Result<Vec<String>, CaptureError> {
    let output = transfer::scan(
        &mut helper(tesseract_bin, &["--list-langs"]),
        "tesseract",
        None,
        TESSERACT_LIST_TIMEOUT,
        256 * 1024,
        MAX_DIAGNOSTICS,
    )?
    .complete()?;
    if !output.status.success() {
        return Err(CaptureError::CommandFailed(format!(
            "tesseract language query failed ({})",
            output.status
        )));
    }
    // Some older versions print this list on stderr. A diagnostic must
    // never inject a language into a separate, successfully returned list.
    let mut languages = parse_tesseract_list_langs(&String::from_utf8_lossy(&output.stdout));
    if languages.is_empty() {
        languages = parse_tesseract_list_langs(&String::from_utf8_lossy(&output.stderr));
    }
    Ok(languages)
}

/// Query installed Tesseract traineddata packs on the host with bounded timeout.
pub fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    let Some(tesseract_bin) = resolve_bin_in_abs_path("tesseract") else {
        return Err(CaptureError::MissingTool("tesseract".into()));
    };
    list_installed_tesseract_langs_at(&tesseract_bin)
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

    if let Some(pref) = preferred
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64)
    {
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
    let Some(tesseract_bin) = resolve_bin_in_abs_path("tesseract") else {
        return Err(CaptureError::MissingTool("tesseract".into()));
    };
    super::validate_scan_png(png_bytes)?;
    let installed = list_installed_tesseract_langs_at(&tesseract_bin)?;
    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed);
    let output = transfer::scan(
        &mut helper(&tesseract_bin, &["stdin", "stdout", "-l", &lang_spec]),
        "tesseract",
        Some(png_bytes),
        TESSERACT_OCR_TIMEOUT,
        MAX_TESSERACT_OUTPUT_BYTES,
        MAX_DIAGNOSTICS,
    )?
    .complete()?;
    if !output.status.success() {
        return Err(CaptureError::CommandFailed(format!(
            "tesseract failed ({})",
            output.status
        )));
    }

    let text = sanitize_ocr_text(&String::from_utf8_lossy(&output.stdout));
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
