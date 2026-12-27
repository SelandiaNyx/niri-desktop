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
//! - Strips Unicode Bidi format/isolate/override chars, ANSI CSI/OSC/DCS/SOS/PM/APC/non-CSI escapes,
//!   and control characters from error/status strings, and strips Bidi/non-layout controls from OCR text.
//!
//! # Non-Responsibilities
//! - Does NOT decode image files or manage filesystem temp dirs.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TESSERACT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_STATUS_TEXT_CHARS: usize = 512;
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

/// RAII guard ensuring spawned subprocesses are killed (entire process group) and reaped on
/// timeout, I/O error, or unexpected unwind, while allowing `disarm()` after clean exit (required
/// so `wl-copy`'s forked clipboard daemon survives normal exit `0`).
struct ChildReapGuard {
    child: Option<Child>,
}

impl ChildReapGuard {
    fn new(child: Child) -> Self { Self { child: Some(child) } }
    fn as_mut(&mut self) -> Option<&mut Child> { self.child.as_mut() }
    fn disarm(&mut self) { self.child = None; }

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
pub(super) fn read_pipe_capped_and_drain<R: Read>(mut reader: R, cap: usize) -> std::io::Result<Vec<u8>> {
    let (mut kept, mut scratch) = (Vec::new(), [0_u8; 4096]);
    loop {
        let n = reader.read(&mut scratch)?;
        if n == 0 { break; }
        let rem = cap.saturating_sub(kept.len());
        if rem > 0 { kept.extend_from_slice(&scratch[..n.min(rem)]); }
    }
    Ok(kept)
}

type PipeJoin = Option<thread::JoinHandle<std::io::Result<Vec<u8>>>>;

fn join_pipe(handle: PipeJoin) -> Vec<u8> {
    handle.and_then(|h| h.join().ok()).and_then(Result::ok).unwrap_or_default()
}

fn run_subprocess_with_timeout(
    exe: &Path,
    label: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: Option<usize>,
    forward_wayland: bool,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let exe_bytes = exe.as_os_str().as_bytes();
    if !exe_bytes.starts_with(b"/") || exe_bytes.contains(&0) || has_dot_segment(exe_bytes) {
        return Err(CaptureError::CommandFailed(format!(
            "rejected unsafe command name: {}",
            sanitize_status_text(label, 64)
        )));
    }
    let pipe_io = max_stdout.is_some();
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(if pipe_io { Stdio::piped() } else { Stdio::null() })
        .stderr(if pipe_io { Stdio::piped() } else { Stdio::null() })
        .process_group(0);
    if forward_wayland {
        if let Some(wd) = env::var_os("WAYLAND_DISPLAY") && is_safe_wayland_display(&wd) {
            cmd.env("WAYLAND_DISPLAY", wd);
        }
        if let Some(rt) = env::var_os("XDG_RUNTIME_DIR") && is_safe_abs_env_path(&rt) {
            cmd.env("XDG_RUNTIME_DIR", rt);
        }
    }
    let child = cmd.spawn()?;
    let mut guard = ChildReapGuard::new(child);

    let writer_handle = stdin_bytes.and_then(|data| {
        let owned = data.to_vec();
        guard.as_mut().and_then(|c| c.stdin.take()).and_then(|mut stdin| {
            thread::Builder::new().name("niridesk-capture-stdin".to_string())
                .spawn(move || { let _ = stdin.write_all(&owned); }).ok()
        })
    });
    let stdout_handle = max_stdout.and_then(|cap| {
        guard.as_mut().and_then(|c| c.stdout.take()).and_then(|out| {
            thread::Builder::new().name("niridesk-capture-stdout".to_string())
                .spawn(move || read_pipe_capped_and_drain(out, cap)).ok()
        })
    });
    let stderr_handle = pipe_io.then(|| {
        guard.as_mut().and_then(|c| c.stderr.take()).and_then(|err| {
            thread::Builder::new().name("niridesk-capture-stderr".to_string())
                .spawn(move || read_pipe_capped_and_drain(err, 64 * 1024)).ok()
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
                    sanitize_status_text(label, 64),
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

#[cfg(test)]
pub(super) fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let exe = resolve_program(program)?;
    run_subprocess_with_timeout(&exe, program, args, stdin_bytes, timeout, Some(max_stdout), false)
}

/// Run a stdin-only helper (such as `wl-copy`) with `stdout`/`stderr` strictly redirected to
/// `/dev/null` so a forked clipboard daemon inheriting `fd 2` can never deadlock pipe joins.
#[cfg(test)]
pub(super) fn run_stdin_only_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<std::process::ExitStatus, CaptureError> {
    let exe = resolve_program(program)?;
    run_subprocess_with_timeout(&exe, program, args, Some(stdin_bytes), timeout, None, false)
        .map(|(st, _, _)| st)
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
    let status = run_subprocess_with_timeout(
        &wl_copy_bin, "wl-copy", &[type_arg.as_str()], Some(bytes), WL_COPY_TIMEOUT, None, true,
    ).map(|(st, _, _)| st)?;
    if status.success() { Ok(()) } else {
        Err(CaptureError::CommandFailed(format!("wl-copy {type_arg} exited with status {status}")))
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
    for line in stdout.lines().map(str::trim) {
        if is_valid_tesseract_lang_token(line) && !langs.iter().any(|l| l == line) {
            langs.push(line.to_string());
        }
    }
    langs
}

fn list_installed_tesseract_langs_at(tesseract_bin: &Path) -> Result<Vec<String>, CaptureError> {
    let (_, stdout, stderr) = run_subprocess_with_timeout(
        tesseract_bin, "tesseract", &["--list-langs"], None, TESSERACT_LIST_TIMEOUT, Some(256 * 1024), false,
    )?;
    let combined = format!("{}\n{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
    Ok(parse_tesseract_list_langs(&combined))
}

/// Query installed Tesseract traineddata packs on the host with bounded timeout.
pub fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    let Some(tesseract_bin) = resolve_bin_in_abs_path("tesseract") else {
        return Err(CaptureError::MissingTool("tesseract".into()));
    };
    list_installed_tesseract_langs_at(&tesseract_bin)
}

fn is_valid_tesseract_lang_token(part: &str) -> bool {
    !part.is_empty() && part.len() <= 32 && !part.starts_with('-')
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Resolve the optimal `-l` language spec (`"chi_sim+eng"` when available, automatically falling
/// back to `"eng"` or the first installed non-OSD pack if `chi_sim` is absent).
/// Rejects tokens containing flags (`-`), path separators, or non-identifier characters even when
/// `installed` is empty.
pub fn resolve_ocr_language_spec(preferred: Option<&str>, installed: &[String]) -> String {
    let has_lang = |code: &str| installed.iter().any(|l| l == code);

    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        let valid_parts: Vec<&str> = pref.split('+').map(str::trim)
            .filter(|part| is_valid_tesseract_lang_token(part) && (installed.is_empty() || has_lang(part)))
            .collect();
        if !valid_parts.is_empty() { return valid_parts.join("+"); }
    }

    if has_lang("chi_sim") && has_lang("eng") {
        "chi_sim+eng".to_string()
    } else if has_lang("chi_sim") {
        "chi_sim".to_string()
    } else if has_lang("eng") || installed.is_empty() {
        "eng".to_string()
    } else {
        installed.iter().find(|l| l.as_str() != "osd").cloned().unwrap_or_else(|| "eng".to_string())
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
    let installed = list_installed_tesseract_langs_at(&tesseract_bin)?;
    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed);
    let (status, stdout, stderr) = run_subprocess_with_timeout(
        &tesseract_bin, "tesseract", &["stdin", "stdout", "-l", &lang_spec],
        Some(png_bytes), TESSERACT_OCR_TIMEOUT, Some(MAX_TESSERACT_OUTPUT_BYTES), false,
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
