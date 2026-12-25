//! Bounded subprocess runners, `wl-copy` Wayland clipboard helpers, and offline Tesseract OCR.
//!
//! # Responsibilities
//! - Streams child pipes via [`read_pipe_capped_and_drain`] (zero premature `SIGPIPE`, bounded RAM)
//!   with explicit timeout kill + thread joins on every exit path.
//! - Keeps `wl-copy` `stdout`/`stderr` redirected to `/dev/null` so forked clipboard daemons never
//!   block pipe joins.
//! - Validates preferred Tesseract `-l` tokens strictly against ASCII `[A-Za-z0-9_-]` without
//!   leading `-` so CLI `--ocr-lang` can never inject flags or path separators, and validates
//!   `wl-copy` MIME types while passing `--type=<mime>`.
//! - Strips Unicode Bidi format/isolate/override chars, ANSI CSI escapes, and control characters
//!   from error/status strings and strips Bidi/non-layout controls from OCR text.
//!
//! # Non-Responsibilities
//! - Does NOT decode image files or manage filesystem temp dirs.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

use super::paths_and_io::command_in_path;

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TESSERACT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_STATUS_TEXT_CHARS: usize = 512;

/// Returns `true` for invisible Unicode format/Bidi scalars that can spoof terminal or UI text.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Strip ANSI CSI escapes, Unicode Bidi format chars, and control characters from single-line
/// error/status strings, collapsing whitespace runs and capping length to `max_chars`.
pub(super) fn sanitize_status_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut chars = raw.chars().peekable();
    let mut pending_space = false;
    let mut count = 0_usize;
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                let _ = chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            continue;
        }
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count + 1 >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Strip Trojan Source Bidi overrides/isolates and non-layout control chars from OCR text while
/// preserving normal line breaks (`\n`) and tabs (`\t`).
pub(super) fn sanitize_ocr_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_control() && !matches!(ch, '\n' | '\t') {
            continue;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

fn is_mime_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || b"-_.+!#$&^~".contains(&b)
        })
}

fn is_mime_param_value(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

/// Validate that `mime_type` is a safe `type/subtype[;key=val]` token without leading `-`,
/// whitespace, control, or Unicode Bidi characters (prevents `wl-copy` flag injection).
pub(super) fn is_valid_mime_type(mime_type: &str) -> bool {
    if mime_type.is_empty() || mime_type.len() > 128 || mime_type.starts_with('-') {
        return false;
    }
    let mut sections = mime_type.split(';');
    let Some(essence) = sections.next() else {
        return false;
    };
    let Some((top, sub)) = essence.split_once('/') else {
        return false;
    };
    if sub.contains('/') || !is_mime_token(top) || !is_mime_token(sub) {
        return false;
    }
    for param in sections {
        let param = param.trim();
        let Some((key, val)) = param.split_once('=') else {
            return false;
        };
        if !is_mime_token(key) || !is_mime_param_value(val) {
            return false;
        }
    }
    true
}

/// RAII guard ensuring spawned subprocesses are killed (entire process group) and reaped on
/// timeout, I/O error, or unexpected unwind, while allowing `disarm()` after clean exit (required
/// so `wl-copy`'s forked clipboard daemon survives normal exit `0`).
struct ChildReapGuard {
    child: Option<Child>,
}

impl ChildReapGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut c) = self.child.take() {
            if let Ok(pid) = libc::pid_t::try_from(c.id()) && pid > 0 {
                // SAFETY: Child was spawned with `.process_group(0)` and `wait()` has not yet
                // completed, so `pid` is still owned as a running/zombie process group leader
                // and cannot be recycled. `-pid` targets only that isolated process group.
                unsafe { libc::kill(-pid, libc::SIGKILL); }
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn disarm(&mut self) {
        self.child = None;
    }
}

impl Drop for ChildReapGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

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

type PipeJoin = Option<thread::JoinHandle<std::io::Result<Vec<u8>>>>;

fn join_pipe(handle: PipeJoin) -> Vec<u8> {
    handle.and_then(|h| h.join().ok()).and_then(Result::ok).unwrap_or_default()
}

fn run_subprocess_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: Option<usize>,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    if program.is_empty() || program.starts_with('-') {
        return Err(CaptureError::CommandFailed(format!(
            "rejected unsafe command name: {}",
            sanitize_status_text(program, 64)
        )));
    }
    let pipe_io = max_stdout.is_some();
    let child = Command::new(program)
        .args(args)
        .stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(if pipe_io { Stdio::piped() } else { Stdio::null() })
        .stderr(if pipe_io { Stdio::piped() } else { Stdio::null() })
        .process_group(0)
        .spawn()?;
    let mut guard = ChildReapGuard::new(child);

    let writer_handle = stdin_bytes.and_then(|data| {
        let owned = data.to_vec();
        guard.as_mut().and_then(|c| c.stdin.take()).and_then(|mut stdin| {
            thread::Builder::new()
                .name("niridesk-capture-stdin".to_string())
                .spawn(move || { let _ = stdin.write_all(&owned); })
                .ok()
        })
    });
    let stdout_handle = max_stdout.and_then(|cap| {
        guard.as_mut().and_then(|c| c.stdout.take()).and_then(|out| {
            thread::Builder::new()
                .name("niridesk-capture-stdout".to_string())
                .spawn(move || read_pipe_capped_and_drain(out, cap))
                .ok()
        })
    });
    let stderr_handle = pipe_io.then(|| {
        guard.as_mut().and_then(|c| c.stderr.take()).and_then(|err| {
            thread::Builder::new()
                .name("niridesk-capture-stderr".to_string())
                .spawn(move || read_pipe_capped_and_drain(err, 64 * 1024))
                .ok()
        })
    }).flatten();

    let deadline = Instant::now().checked_add(timeout);
    let status = loop {
        let Some(c) = guard.as_mut() else {
            return Err(CaptureError::CommandFailed("subprocess handle unavailable".into()));
        };
        match c.try_wait() {
            Ok(Some(st)) => { guard.disarm(); break st; }
            Ok(None) if deadline.is_some_and(|d| Instant::now() >= d) => {
                guard.kill_and_reap();
                if let Some(h) = writer_handle { let _ = h.join(); }
                let _ = join_pipe(stdout_handle);
                let _ = join_pipe(stderr_handle);
                return Err(CaptureError::CommandFailed(format!(
                    "{} timed out after {}ms",
                    sanitize_status_text(program, 64),
                    timeout.as_millis()
                )));
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                guard.kill_and_reap();
                if let Some(h) = writer_handle { let _ = h.join(); }
                let _ = join_pipe(stdout_handle);
                let _ = join_pipe(stderr_handle);
                return Err(CaptureError::Io(err));
            }
        }
    };

    if let Some(h) = writer_handle { let _ = h.join(); }
    Ok((status, join_pipe(stdout_handle), join_pipe(stderr_handle)))
}

pub(super) fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    run_subprocess_with_timeout(program, args, stdin_bytes, timeout, Some(max_stdout))
}

/// Run a stdin-only helper (such as `wl-copy`) with `stdout`/`stderr` strictly redirected to
/// `/dev/null` so a forked clipboard daemon inheriting `fd 2` can never deadlock pipe joins.
pub(super) fn run_stdin_only_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<std::process::ExitStatus, CaptureError> {
    run_subprocess_with_timeout(program, args, Some(stdin_bytes), timeout, None).map(|(st, _, _)| st)
}

/// Publish raw bytes with `mime_type` to the Wayland clipboard via `wl-copy` with bounded timeout.
pub fn copy_bytes_to_wl_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), CaptureError> {
    if !is_valid_mime_type(mime_type) {
        return Err(CaptureError::CommandFailed(format!(
            "rejected unsafe clipboard MIME type: {}",
            sanitize_status_text(mime_type, 64)
        )));
    }
    if !command_in_path("wl-copy") {
        return Err(CaptureError::MissingTool("wl-copy".into()));
    }
    let type_arg = format!("--type={mime_type}");
    let status =
        run_stdin_only_with_timeout("wl-copy", &[type_arg.as_str()], bytes, WL_COPY_TIMEOUT)?;
    if status.success() {
        Ok(())
    } else {
        Err(CaptureError::CommandFailed(format!(
            "wl-copy {type_arg} exited with status {status}"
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
    let mut langs = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if !is_valid_tesseract_lang_token(line) {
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
        let stderr_raw = String::from_utf8_lossy(&stderr);
        let stderr_str = sanitize_status_text(&stderr_raw, MAX_STATUS_TEXT_CHARS);
        return Err(CaptureError::CommandFailed(format!(
            "tesseract -l {lang_spec} failed: {stderr_str}"
        )));
    }

    let text = sanitize_ocr_text(&String::from_utf8_lossy(&stdout));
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
