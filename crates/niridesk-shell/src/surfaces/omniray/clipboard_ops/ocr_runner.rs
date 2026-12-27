//! Hardened offline Tesseract inline clipboard image OCR subprocess runner for Omni-Ray.
//!
//! - **What this file owns**: `run_inline_tesseract_ocr`, `run_isolated_command`, bounded pipe
//!   readers, `process_group(0)` timeout reaper, and shared wall-clock deadline tracking.
//! - **Explicitly does NOT touch**: Clipboard text transforms (`transforms.rs`) or GTK4 UI.
//! - **Safety invariants**: `env_clear()`, direct `OsStr` argv, single overall timeout budget
//!   shared between `--list-langs` and OCR, named helper threads with spawn-failure cleanup
//!   (no panicking `std::thread::spawn`), `kill(-pid, SIGKILL)` + `wait()`, and `64 KiB` output cap.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use niridesk_sys::{parse_tesseract_list_langs, resolve_ocr_language_spec};

use super::transforms::truncate_utf8_boundary;

/// Hard wall-clock deadline for inline clipboard image OCR (`<= 5s`).
pub(crate) const INLINE_OCR_TIMEOUT: Duration = Duration::from_secs(5);
/// Short timeout for probing `tesseract --list-langs`.
const INLINE_OCR_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard cap on captured OCR stdout/stderr bytes (`64 KiB`).
pub(crate) const MAX_OCR_OUTPUT_BYTES: usize = 64 * 1024;
/// Maximum clipboard image size accepted for inline OCR (`8 MiB`).
pub(crate) const MAX_OCR_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Structured outcome of inline clipboard image OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineOcrResult {
    pub text: String,
    pub language_used: String,
    pub truncated: bool,
}

/// Failure modes reported cleanly to the UI without panicking or leaking raw internals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InlineOcrError {
    MissingTool,
    Timeout,
    EmptyInput,
    PayloadTooLarge,
    SpawnFailed(String),
    Failed(String),
}

/// Run offline Tesseract OCR on in-memory image bytes with strict sandboxing:
/// `env_clear()`, `process_group(0)`, single shared wall-clock budget across probe and OCR,
/// process-group `SIGKILL` + `wait()` on timeout, and bounded `64 KiB` stdout/stderr capture.
///
/// Passing `path_override = Some(OsStr::new("/nonexistent"))` tests the missing-tool fallback
/// deterministically without mutating process-global environment variables.
pub(crate) fn run_inline_tesseract_ocr(
    image_bytes: &[u8],
    preferred_lang: Option<&str>,
    path_override: Option<&OsStr>,
    timeout: Duration,
) -> Result<InlineOcrResult, InlineOcrError> {
    if image_bytes.is_empty() {
        return Err(InlineOcrError::EmptyInput);
    }
    if image_bytes.len() > MAX_OCR_IMAGE_BYTES {
        return Err(InlineOcrError::PayloadTooLarge);
    }

    let eff_timeout = timeout.min(INLINE_OCR_TIMEOUT).max(Duration::from_millis(50));
    let overall_deadline = Instant::now() + eff_timeout;
    let env_path = path_override
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let Some(tesseract_bin) = find_executable_in_path("tesseract", &env_path) else {
        return Err(InlineOcrError::MissingTool);
    };

    let tessdata_prefix = std::env::var_os("TESSDATA_PREFIX").filter(|p| {
        let dir = Path::new(p);
        is_safe_abs_dir_entry(dir) && dir.is_dir()
    });

    // Probe installed packs with the same bounded, env-cleared runner.
    let probe_timeout = eff_timeout.min(INLINE_OCR_PROBE_TIMEOUT);
    let installed_langs = match run_isolated_command(
        &tesseract_bin,
        &["--list-langs"],
        None,
        &env_path,
        tessdata_prefix.as_deref(),
        probe_timeout,
        MAX_OCR_OUTPUT_BYTES,
    ) {
        Ok(out) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            parse_tesseract_list_langs(&combined)
        }
        Err(InlineOcrError::MissingTool) => return Err(InlineOcrError::MissingTool),
        Err(InlineOcrError::Timeout) => return Err(InlineOcrError::Timeout),
        Err(_) => Vec::new(),
    };

    let remaining = overall_deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(InlineOcrError::Timeout);
    }

    let raw_lang_spec = resolve_ocr_language_spec(preferred_lang, &installed_langs);
    let lang_spec = if is_safe_tesseract_lang_spec(&raw_lang_spec) {
        raw_lang_spec
    } else {
        "eng".to_string()
    };
    let out = run_isolated_command(
        &tesseract_bin,
        &["stdin", "stdout", "-l", &lang_spec],
        Some(image_bytes),
        &env_path,
        tessdata_prefix.as_deref(),
        remaining,
        MAX_OCR_OUTPUT_BYTES,
    )?;

    if !out.success {
        let stderr_msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let detail = if stderr_msg.is_empty() {
            format!("exit {}", out.exit_code.unwrap_or(-1))
        } else {
            truncate_utf8_boundary(&stderr_msg, 240).to_string()
        };
        return Err(InlineOcrError::Failed(detail));
    }

    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(InlineOcrResult {
        text,
        language_used: lang_spec,
        truncated: out.stdout_truncated,
    })
}

pub(super) struct BoundedCmdOutput {
    pub(super) success: bool,
    pub(super) exit_code: Option<i32>,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
    pub(super) stdout_truncated: bool,
}

fn is_safe_tesseract_lang_spec(spec: &str) -> bool {
    !spec.is_empty()
        && spec.len() <= 128
        && !spec.starts_with('-')
        && spec.split('+').all(|part| {
            let mut bytes = part.bytes();
            bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
                && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

fn is_safe_abs_dir_entry(dir: &Path) -> bool {
    let raw = dir.as_os_str().as_encoded_bytes();
    !raw.is_empty()
        && !raw.iter().any(|&b| b < 0x20 || b == 0x7f)
        && dir.is_absolute()
        && !dir.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_abs_executable(path: &Path) -> bool {
    is_safe_abs_dir_entry(path) && is_executable_file(path)
}

fn sanitize_abs_search_path(path_var: &OsStr) -> Option<OsString> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var)
        .filter(|dir| is_safe_abs_dir_entry(dir))
        .collect();
    if dirs.is_empty() {
        None
    } else {
        std::env::join_paths(dirs).ok()
    }
}

pub(super) fn find_executable_in_path(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\0'])
        || name.chars().any(char::is_control)
        || path_var.is_empty()
    {
        return None;
    }
    for dir in std::env::split_paths(path_var) {
        // Require absolute PATH entries without `..` or control bytes so cwd or traversal cannot
        // hijack execution (especially under `env_clear()`).
        if !is_safe_abs_dir_entry(&dir) {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

fn read_stream_bounded(mut reader: impl Read, max_bytes: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    let cap = (max_bytes as u64).saturating_add(1);
    let _ = reader.by_ref().take(cap).read_to_end(&mut buf);
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
        // Drain a bounded tail so children emitting > max_bytes do not immediately
        // fail with exit 141 (SIGPIPE) before the caller receives truncated output.
        let mut sink = [0u8; 4096];
        let mut drained = 0usize;
        let max_drain = 8 * 1024 * 1024usize;
        while drained < max_drain {
            match reader.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(n) => drained = drained.saturating_add(n),
            }
        }
    }
    (buf, truncated)
}

fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = i32::try_from(child.id())
        && pid > 1
    {
        // SAFETY: Child was spawned in its own process group via `process_group(0)` and `pid > 1`.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    } else {
        let _ = child.kill();
    }
    let _ = child.wait();
}

pub(super) fn run_isolated_command(
    exe: &Path,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    env_path: &OsStr,
    tessdata_prefix: Option<&OsStr>,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<BoundedCmdOutput, InlineOcrError> {
    use std::os::unix::process::CommandExt;

    // On Linux, `execvp` consults the *parent* process `PATH` even after `cmd.env_clear()`.
    // Require a validated absolute regular executable path so callers always resolve first.
    if !is_safe_abs_executable(exe) {
        return Err(InlineOcrError::SpawnFailed(format!(
            "refusing to execute invalid or non-executable path under env_clear(): {}",
            exe.display()
        )));
    }

    let mut cmd = Command::new(exe);
    cmd.env_clear();
    if let Some(safe_path) = sanitize_abs_search_path(env_path) {
        cmd.env("PATH", safe_path);
    }
    cmd.env("LC_ALL", "C.UTF-8");
    if let Some(tp) = tessdata_prefix.filter(|p| {
        let dir = Path::new(p);
        is_safe_abs_dir_entry(dir) && dir.is_dir()
    }) {
        cmd.env("TESSDATA_PREFIX", tp);
    }
    cmd.args(args)
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    // Linux returns ETXTBSY if a sibling thread forked between another thread's
    // open-for-write and close, holding the inherited fd briefly until execve().
    let mut attempts_left: u8 = 5;
    let mut child = loop {
        match cmd.spawn() {
            Ok(child) => break child,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(InlineOcrError::MissingTool);
            }
            Err(err)
                if err.raw_os_error() == Some(libc::ETXTBSY) && attempts_left > 0 =>
            {
                attempts_left -= 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                return Err(InlineOcrError::SpawnFailed(err.to_string()));
            }
        }
    };

    let stdout_handle = match child.stdout.take() {
        Some(s) => match std::thread::Builder::new()
            .name("niridesk-ocr-out".to_string())
            .spawn(move || read_stream_bounded(s, max_output_bytes))
        {
            Ok(h) => Some(h),
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                return Err(InlineOcrError::SpawnFailed(err.to_string()));
            }
        },
        None => None,
    };

    let stderr_handle = match child.stderr.take() {
        Some(s) => match std::thread::Builder::new()
            .name("niridesk-ocr-err".to_string())
            .spawn(move || read_stream_bounded(s, max_output_bytes))
        {
            Ok(h) => Some(h),
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                return Err(InlineOcrError::SpawnFailed(err.to_string()));
            }
        },
        None => None,
    };

    // Write stdin on a helper thread so large PNGs cannot deadlock if the child exits early or hangs.
    let writer_handle = match (stdin_payload, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => {
            let owned = bytes.to_vec();
            match std::thread::Builder::new()
                .name("niridesk-ocr-in".to_string())
                .spawn(move || {
                    let _ = stdin.write_all(&owned);
                    let _ = stdin.flush();
                    drop(stdin);
                }) {
                Ok(h) => Some(h),
                Err(err) => {
                    kill_process_group_and_reap(&mut child);
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(InlineOcrError::SpawnFailed(err.to_string()));
                }
            }
        }
        _ => None,
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group_and_reap(&mut child);
                    break Err(InlineOcrError::Timeout);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                break Err(InlineOcrError::Failed(err.to_string()));
            }
        }
    };

    if let Some(wh) = writer_handle {
        // After the child exits or is SIGKILLed, closing the pipe unblocks the writer quickly.
        let _ = wh.join();
    }
    let (stdout, stdout_truncated) = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (stderr, _) = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let st = status?;
    Ok(BoundedCmdOutput {
        success: st.success(),
        exit_code: st.code(),
        stdout,
        stderr,
        stdout_truncated,
    })
}
