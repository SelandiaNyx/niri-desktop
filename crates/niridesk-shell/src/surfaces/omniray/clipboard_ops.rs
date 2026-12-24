//! Clipboard 2.0 pure-Rust local paste transforms, strict `http(s)` URL launcher, and
//! hardened offline Tesseract inline image OCR runner for Omni-Ray.
//!
//! ## What This Module Owns
//! - Pure-Rust local transforms on selected text clips:
//!   - [`transform_to_plain_text`]: strips `<script>`/`<style>` blocks and basic HTML tags,
//!     decodes common HTML entities, drops non-whitespace ASCII control bytes, and collapses
//!     whitespace runs.
//!   - [`format_json_pretty`]: returns pretty-printed JSON only when valid and size-bounded.
//!   - [`extract_safe_http_url`] & [`open_http_url_detached`]: strictly allows `http://` /
//!     `https://` only and spawns detached `xdg-open -- <url>` (or `gio open -- <url>`) off
//!     the GTK main thread.
//! - Hardened inline image OCR:
//!   - [`run_inline_tesseract_ocr`]: runs `tesseract stdin stdout -l chi_sim+eng` (with `eng`
//!     or installed-pack fallback) using `env_clear()`, `process_group(0)`, bounded wall-clock
//!     timeout (`<= 5s`), process-group `SIGKILL` + `wait()` on timeout, and bounded `64 KiB`
//!     stdout/stderr capture.
//!
//! ## What This Module Does NOT Own
//! - SQLite storage or category definitions (`niridesk_sys::db`).
//! - Screen-region selection OCR (`niridesk-capture` / `niridesk_sys::capture`).
//! - GTK4 widget construction (`list_rendering.rs`) or event wiring (`mod.rs`).
//!
//! ## Safety & Resource Invariants
//! - Zero shell interpolation anywhere (`Command::new` with direct `OsStr` argv and `--`).
//! - Never keeps ambient environment variables in OCR subprocesses (`env_clear()`).
//! - Always reaps timed-out OCR process groups (`kill(-pid, SIGKILL)` with `pid > 1` guard
//!   followed by `child.wait()`) and never reads more than `MAX_OCR_OUTPUT_BYTES + 1` bytes.

use std::ffi::OsStr;
#[cfg(test)]
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use niridesk_sys::{parse_tesseract_list_langs, resolve_ocr_language_spec};

pub use niridesk_sys::db::extract_safe_http_url;

/// Hard wall-clock deadline for inline clipboard image OCR (`<= 5s`).
pub(crate) const INLINE_OCR_TIMEOUT: Duration = Duration::from_secs(5);
/// Short timeout for probing `tesseract --list-langs`.
const INLINE_OCR_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard cap on captured OCR stdout/stderr bytes (`64 KiB`).
pub(crate) const MAX_OCR_OUTPUT_BYTES: usize = 64 * 1024;
/// Maximum clipboard image size accepted for inline OCR (`8 MiB`).
pub(crate) const MAX_OCR_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum text size accepted for local plain-text HTML stripping (`1 MiB`).
const MAX_PLAIN_TEXT_INPUT_BYTES: usize = 1024 * 1024;
/// Maximum JSON size accepted for local pretty-printing (`256 KiB`).
const MAX_JSON_TRANSFORM_BYTES: usize = 256 * 1024;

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

/// Strip `<script>`/`<style>` blocks and basic HTML tags, decode common entities, remove
/// non-whitespace control characters, and collapse whitespace runs into single spaces.
pub(crate) fn transform_to_plain_text(raw: &str) -> String {
    let slice = truncate_utf8_boundary(raw, MAX_PLAIN_TEXT_INPUT_BYTES);
    let without_blocks = strip_ignored_html_blocks(slice);
    let without_tags = strip_html_tags(&without_blocks);
    let decoded = decode_basic_html_entities(&without_tags);

    let mut out = String::with_capacity(decoded.len().min(4096));
    let mut pending_space = false;
    for ch in decoded.chars() {
        if ch.is_whitespace() || ch == '\u{00a0}' {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Pretty-print JSON when `raw` is a bounded, syntactically valid JSON value.
/// Returns `None` for prose, empty strings, oversized blobs, or invalid JSON.
pub(crate) fn format_json_pretty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_JSON_TRANSFORM_BYTES {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if first != b'{' && first != b'[' {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

/// Build ordered detached URL open attempts (`gio open` first, falling back to `xdg-open`),
/// always placing `--` immediately before `safe_url`.
pub(crate) fn build_open_url_attempts(safe_url: &str) -> [(&'static str, Vec<String>); 2] {
    [
        ("gio", vec!["open".into(), "--".into(), safe_url.into()]),
        ("xdg-open", vec!["--".into(), safe_url.into()]),
    ]
}

/// Launch a validated `http://` or `https://` URL detached via `gio open --` (falling back
/// to `xdg-open --`) on a dedicated reaper thread so long-lived browsers never pin a GLib
/// `GTask` thread-pool slot. Silently ignores any non-`http(s)` input.
pub(crate) fn open_http_url_detached(raw_url: String) {
    let Some(safe_url) = extract_safe_http_url(&raw_url) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("niridesk-url-reap".to_string())
        .spawn(move || {
            use std::os::unix::process::CommandExt;

            for (bin, args) in build_open_url_attempts(&safe_url) {
                let mut cmd = Command::new(bin);
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // SAFETY: `libc::setsid()` is async-signal-safe and detaches the launched browser
                // handler into its own session so restarting `niridesk-shell` never signals it.
                unsafe {
                    cmd.pre_exec(|| {
                        let _ = libc::setsid();
                        Ok(())
                    });
                }
                if let Ok(mut child) = cmd.spawn()
                    && child.wait().is_ok_and(|st| st.success())
                {
                    break;
                }
            }
        });
}

/// Run offline Tesseract OCR on in-memory image bytes with strict sandboxing:
/// `env_clear()`, `process_group(0)`, bounded wall-clock timeout, process-group `SIGKILL`
/// + `wait()` on timeout, and bounded `64 KiB` stdout/stderr capture.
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
    let env_path = path_override
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let Some(tesseract_bin) = find_executable_in_path("tesseract", &env_path) else {
        return Err(InlineOcrError::MissingTool);
    };

    let tessdata_prefix = std::env::var_os("TESSDATA_PREFIX")
        .filter(|p| !p.is_empty() && PathBuf::from(p).is_dir());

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

    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed_langs);
    let out = run_isolated_command(
        &tesseract_bin,
        &["stdin", "stdout", "-l", &lang_spec],
        Some(image_bytes),
        &env_path,
        tessdata_prefix.as_deref(),
        eff_timeout,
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

struct BoundedCmdOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
}

fn find_executable_in_path(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    if path_var.is_empty() {
        return None;
    }
    for dir in std::env::split_paths(path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &std::path::Path) -> bool {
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

fn run_isolated_command(
    exe: &std::path::Path,
    args: &[&str],
    stdin_payload: Option<&[u8]>,
    env_path: &OsStr,
    tessdata_prefix: Option<&OsStr>,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<BoundedCmdOutput, InlineOcrError> {
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new(exe);
    cmd.env_clear();
    if !env_path.is_empty() {
        cmd.env("PATH", env_path);
    }
    cmd.env("LC_ALL", "C.UTF-8");
    if let Some(tp) = tessdata_prefix {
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

    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            InlineOcrError::MissingTool
        } else {
            InlineOcrError::SpawnFailed(err.to_string())
        }
    })?;

    let stdout_handle = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || read_stream_bounded(s, max_output_bytes)));
    let stderr_handle = child
        .stderr
        .take()
        .map(|s| std::thread::spawn(move || read_stream_bounded(s, max_output_bytes)));

    // Write stdin on a helper thread so large PNGs cannot deadlock if the child exits early or hangs.
    let writer_handle = stdin_payload.and_then(|bytes| {
        let mut stdin = child.stdin.take()?;
        let owned = bytes.to_vec();
        Some(std::thread::spawn(move || {
            let _ = stdin.write_all(&owned);
            let _ = stdin.flush();
            drop(stdin);
        }))
    });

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

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn strip_ignored_html_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    let lower = input.to_ascii_lowercase();
    while pos < input.len() {
        let rem = &lower[pos..];
        let next_script = rem.find("<script").map(|i| (i, "script"));
        let next_style = rem.find("<style").map(|i| (i, "style"));
        let next = match (next_script, next_style) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some((rel_start, tag)) = next else {
            out.push_str(&input[pos..]);
            break;
        };
        let start = pos + rel_start;
        out.push_str(&input[pos..start]);
        let close_needle = format!("</{tag}");
        if let Some(rel_close) = lower[start..].find(&close_needle) {
            let after_close_tag = start + rel_close;
            if let Some(gt) = lower[after_close_tag..].find('>') {
                out.push(' ');
                pos = after_close_tag + gt + 1;
                continue;
            }
        }
        // Unclosed `<script>`/`<style>` drops the remainder safely.
        break;
    }
    out
}

fn is_block_html_tag(tag_raw: &str) -> bool {
    let trimmed = tag_raw.trim().trim_start_matches('/');
    let name: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(
        name.as_str(),
        "br" | "p"
            | "div"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "td"
            | "th"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "blockquote"
            | "pre"
    )
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut quote: Option<char> = None;
    let mut tag_buf = String::new();
    for ch in input.chars() {
        if in_tag {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                tag_buf.push(ch);
            } else if ch == '"' || ch == '\'' {
                quote = Some(ch);
                tag_buf.push(ch);
            } else if ch == '>' {
                in_tag = false;
                if is_block_html_tag(&tag_buf) {
                    out.push(' ');
                }
                tag_buf.clear();
            } else {
                tag_buf.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            quote = None;
            tag_buf.clear();
        } else {
            out.push(ch);
        }
    }
    out
}

fn decode_basic_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let Some(semi) = after.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[..=semi];
        match entity {
            "&amp;" => out.push('&'),
            "&lt;" => out.push('<'),
            "&gt;" => out.push('>'),
            "&quot;" => out.push('"'),
            "&#39;" | "&apos;" => out.push('\''),
            "&nbsp;" => out.push(' '),
            _ => out.push_str(entity),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
fn os_path(s: &str) -> OsString {
    OsString::from(s)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn transform_to_plain_text_strips_html_entities_control_chars_and_collapses_whitespace() {
        let html = "  <div>Hello&nbsp;<b>World</b>!<br/>line\t\t2\n\n  </div> ";
        assert_eq!(transform_to_plain_text(html), "Hello World! line 2");

        let with_scripts = "<p>Keep</p><script>alert('xss')</script><style>.a{color:red}</style><p>This &amp; That &lt;ok&gt;</p>";
        assert_eq!(transform_to_plain_text(with_scripts), "Keep This & That <ok>");

        let with_ctrl = "中文\x00\x07  测试\r\n\t内容";
        assert_eq!(transform_to_plain_text(with_ctrl), "中文 测试 内容");

        let quoted_attr = "<a title=\"a > b\">Click</a>";
        assert_eq!(transform_to_plain_text(quoted_attr), "Click");

        assert_eq!(transform_to_plain_text("   \n\t  "), "");
    }

    #[test]
    fn format_json_pretty_handles_valid_invalid_prose_and_size_limit() {
        assert_eq!(
            format_json_pretty(r#"{"a":1,"b":[2,3]}"#),
            Some("{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}".to_string())
        );
        assert_eq!(format_json_pretty("[1, 2]"), Some("[\n  1,\n  2\n]".to_string()));
        assert_eq!(format_json_pretty("{not json}"), None);
        assert_eq!(format_json_pretty("plain text"), None);
        assert_eq!(format_json_pretty("12345"), None);
        assert_eq!(format_json_pretty(""), None);

        let huge = format!("\"{}\"", "x".repeat(MAX_JSON_TRANSFORM_BYTES + 16));
        assert_eq!(format_json_pretty(&huge), None);
    }

    #[test]
    fn inline_ocr_returns_missing_tool_when_path_is_nonexistent() {
        let missing = os_path("/nonexistent");
        let res = run_inline_tesseract_ocr(
            b"\x89PNG\r\n\x1a\nfake",
            Some("chi_sim+eng"),
            Some(&missing),
            Duration::from_secs(2),
        );
        assert_eq!(res, Err(InlineOcrError::MissingTool));

        assert_eq!(
            run_inline_tesseract_ocr(b"", None, Some(&missing), Duration::from_secs(1)),
            Err(InlineOcrError::EmptyInput)
        );
    }

    #[test]
    fn isolated_command_enforces_timeout_output_cap_and_env_clear() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-clip-ocr-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Timeout + process-group kill
        let sleeper = dir.join("hang.sh");
        std::fs::write(&sleeper, "#!/bin/sh\nsleep 10\n").unwrap();
        let mut perms = std::fs::metadata(&sleeper).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&sleeper, perms).unwrap();

        let started = Instant::now();
        let res = run_isolated_command(
            &sleeper,
            &[],
            None,
            OsStr::new("/usr/bin:/bin"),
            None,
            Duration::from_millis(120),
            MAX_OCR_OUTPUT_BYTES,
        );
        assert!(matches!(res, Err(InlineOcrError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(2));

        // 2. Output cap strictly bounds stdout to MAX_OCR_OUTPUT_BYTES (64 KiB)
        let noisy = dir.join("noisy.sh");
        std::fs::write(&noisy, "#!/bin/sh\nhead -c 200000 /dev/zero | tr '\\0' 'A'\n").unwrap();
        let mut perms2 = std::fs::metadata(&noisy).unwrap().permissions();
        perms2.set_mode(0o755);
        std::fs::set_permissions(&noisy, perms2).unwrap();

        let out = run_isolated_command(
            &noisy,
            &[],
            None,
            OsStr::new("/usr/bin:/bin"),
            None,
            Duration::from_secs(2),
            MAX_OCR_OUTPUT_BYTES,
        )
        .expect("noisy command should return bounded capture");
        // Note: the writer may receive SIGPIPE once our bounded reader stops at 64 KiB + 1.
        assert!(out.stdout_truncated);
        assert_eq!(out.stdout.len(), MAX_OCR_OUTPUT_BYTES);

        // 3. env_clear() strips ambient environment, leaving only PATH and LC_ALL
        let env_check = dir.join("envcheck.sh");
        std::fs::write(&env_check, "#!/bin/sh\nenv | cut -d= -f1 | sort\n").unwrap();
        let mut perms3 = std::fs::metadata(&env_check).unwrap().permissions();
        perms3.set_mode(0o755);
        std::fs::set_permissions(&env_check, perms3).unwrap();

        let env_out = run_isolated_command(
            &env_check,
            &[],
            None,
            OsStr::new("/usr/bin:/bin"),
            None,
            Duration::from_secs(2),
            MAX_OCR_OUTPUT_BYTES,
        )
        .expect("env check command should succeed");
        let vars: Vec<&str> = std::str::from_utf8(&env_out.stdout)
            .unwrap()
            .lines()
            .filter(|k| *k != "PWD" && *k != "SHLVL" && *k != "_")
            .collect();
        assert_eq!(vars, vec!["LC_ALL", "PATH"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_ocr_stub_runs_with_lang_fallback_and_strips_env() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-clip-ocr-stub-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let fake_tess = dir.join("tesseract");
        std::fs::write(
            &fake_tess,
            "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then\n  printf 'List of available languages (1):\\neng\\n'\n  exit 0\nfi\nprintf 'OCR:%s:%s' \"$4\" \"$(cat | wc -c | tr -d ' ')\"\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_tess).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_tess, perms).unwrap();

        let path_val = format!("{}:/usr/bin:/bin", dir.display());
        let outcome = run_inline_tesseract_ocr(
            b"12345678",
            Some("chi_sim+eng"),
            Some(OsStr::new(&path_val)),
            Duration::from_secs(2),
        )
        .expect("stub tesseract should succeed");
        assert_eq!(outcome.language_used, "eng");
        assert_eq!(outcome.text, "OCR:eng:8");
        assert!(!outcome.truncated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transform_to_plain_text_strips_unclosed_script_and_decodes_entities() {
        assert_eq!(
            transform_to_plain_text("Lead<script>secret()"),
            "Lead"
        );
        assert_eq!(
            transform_to_plain_text("a&quot;b&apos;c&#39;d&amp;e&lt;f&gt;g"),
            "a\"b'c'd&e<f>g"
        );
        assert_eq!(
            transform_to_plain_text("keep &unknown; token & bare"),
            "keep &unknown; token & bare"
        );
    }

    #[test]
    fn inline_ocr_rejects_oversized_image_payload_before_spawning() {
        let missing = os_path("/nonexistent");
        let oversized = vec![0_u8; MAX_OCR_IMAGE_BYTES + 1];
        assert_eq!(
            run_inline_tesseract_ocr(&oversized, Some("eng"), Some(&missing), Duration::from_secs(1)),
            Err(InlineOcrError::PayloadTooLarge)
        );
    }

    #[test]
    fn truncate_utf8_boundary_never_splits_multibyte_chars() {
        let sample = "空间NiriDesk";
        assert_eq!(truncate_utf8_boundary(sample, 100), sample);
        assert_eq!(truncate_utf8_boundary(sample, 4), "空");
        assert_eq!(truncate_utf8_boundary(sample, 3), "空");
        assert_eq!(truncate_utf8_boundary(sample, 2), "");
    }

    #[test]
    fn build_open_url_attempts_prefers_gio_and_separates_url_with_double_dash() {
        let url = "https://example.org/docs?a=1";
        let attempts = build_open_url_attempts(url);
        assert_eq!(attempts[0].0, "gio");
        assert_eq!(attempts[0].1, vec!["open", "--", url]);
        assert_eq!(attempts[1].0, "xdg-open");
        assert_eq!(attempts[1].1, vec!["--", url]);
    }
}
