//! Pure-Rust clipboard text transforms and detached `http(s)` URL launcher for Omni-Ray.
//!
//! - **What this file owns**: `transform_to_plain_text`, `format_json_pretty`,
//!   `build_open_url_attempts`, `open_http_url_detached`, and UTF-8-safe `truncate_utf8_boundary`.
//! - **Explicitly does NOT touch**: Tesseract OCR subprocess execution (`ocr_runner.rs`) or
//!   GTK4 widgets (`list_rendering.rs`).
//! - **Safety invariants**: Zero shell interpolation; URL launcher accepts strictly validated
//!   `http://`/`https://` URLs, passes `--` to `gio open`, and omits `--` on the `xdg-open`
//!   fallback only when the URL does not start with `-`.

use std::process::{Command, Stdio};

use super::super::sanitize::is_bidi_format_char;
use super::extract_safe_http_url;
use super::ocr_runner::find_executable_in_path;

/// Linker and shell startup variables stripped from detached URL-opener children while preserving
/// GUI session variables (`WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`,
/// `HOME`, `NIRI_SOCKET`, `DISPLAY`, `PATH`, etc.).
const STRIPPED_GUI_ENV_VARS: &[&str] = &["LD_PRELOAD", "LD_AUDIT", "BASH_ENV", "ENV", "CDPATH"];

/// Maximum text size accepted for local plain-text HTML stripping (`1 MiB`).
const MAX_PLAIN_TEXT_INPUT_BYTES: usize = 1024 * 1024;
/// Maximum JSON size accepted for local pretty-printing (`256 KiB`).
pub(super) const MAX_JSON_TRANSFORM_BYTES: usize = 256 * 1024;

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
        if is_bidi_format_char(ch) {
            continue;
        }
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

/// Build ordered detached URL open attempts (`gio open --` first, falling back to `xdg-open`).
/// `gio` receives `--` before `safe_url`. Arch Linux `xdg-open` rejects `--` (and any argument
/// starting with `-`) as an unexpected option, so the fallback omits `--` and is only emitted
/// when `safe_url` does not start with `-`.
pub(crate) fn build_open_url_attempts(safe_url: &str) -> Vec<(&'static str, Vec<String>)> {
    let mut attempts = Vec::with_capacity(2);
    attempts.push(("gio", vec!["open".into(), "--".into(), safe_url.into()]));
    if !safe_url.starts_with('-') {
        attempts.push(("xdg-open", vec![safe_url.into()]));
    }
    attempts
}

/// Launch a validated `http://` or `https://` URL detached via `gio open --` (falling back
/// to `xdg-open` without `--`, since Arch Linux `xdg-open` rejects `--`) on a dedicated reaper
/// thread so long-lived browsers never pin a GLib `GTask` thread-pool slot. Resolves each opener
/// strictly from absolute `$PATH` entries, strips hazardous linker/shell vars while keeping GUI
/// session env intact, and silently ignores any non-`http(s)` input.
pub(crate) fn open_http_url_detached(raw_url: String) {
    let Some(safe_url) = extract_safe_http_url(&raw_url) else {
        return;
    };
    if safe_url.chars().any(char::is_control) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("niridesk-url-reap".to_string())
        .spawn(move || {
            use std::os::unix::process::CommandExt;

            let Some(env_path) = std::env::var_os("PATH") else {
                return;
            };
            for (bin, args) in build_open_url_attempts(&safe_url) {
                let Some(exe) = find_executable_in_path(bin, &env_path) else {
                    continue;
                };
                let mut cmd = Command::new(exe);
                for key in STRIPPED_GUI_ENV_VARS {
                    cmd.env_remove(key);
                }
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
                // Wait on the dedicated reaper thread so browsers stay alive and are cleanly reaped.
                if let Ok(mut child) = cmd.spawn()
                    && child.wait().is_ok_and(|st| st.success())
                {
                    break;
                }
            }
        });
}

pub(super) fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_html_tag_delimiter(byte: Option<u8>, allow_slash: bool) -> bool {
    match byte {
        None => true,
        Some(b) => b == b'>' || b.is_ascii_whitespace() || (allow_slash && b == b'/'),
    }
}

/// Scan from right after `<script`/`<style` to the closing `>` of the opening tag, respecting
/// quoted attributes. Returns `Some((after_gt, self_closing))`.
fn scan_open_tag_end(bytes: &[u8], from: usize) -> Option<(usize, bool)> {
    let mut quote: Option<u8> = None;
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            let self_closing = i > from && bytes[i - 1] == b'/';
            return Some((i + 1, self_closing));
        }
        i += 1;
    }
    None
}

fn strip_ignored_html_blocks(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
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
        let open_end = start + 1 + tag.len();
        // Verify tag name boundary so `<StyledButton>` or `<ScriptRunner>` is not treated as
        // an ignored HTML `<style>`/`<script>` block.
        if !is_html_tag_delimiter(lower_bytes.get(open_end).copied(), true) {
            out.push_str(&input[pos..=start]);
            pos = start + 1;
            continue;
        }

        out.push_str(&input[pos..start]);
        let Some((after_open, self_closing)) = scan_open_tag_end(lower_bytes, open_end) else {
            // Unclosed `<script`/`<style` opening tag drops the remainder safely.
            break;
        };
        if self_closing {
            out.push(' ');
            pos = after_open;
            continue;
        }
        let close_needle = format!("</{tag}");
        let mut search_from = after_open;
        let mut closed_at = None;
        while let Some(rel_close) = lower[search_from..].find(&close_needle) {
            let after_close_tag = search_from + rel_close;
            let name_end = after_close_tag + close_needle.len();
            if is_html_tag_delimiter(lower_bytes.get(name_end).copied(), false) {
                if let Some(gt) = lower[name_end..].find('>') {
                    closed_at = Some(name_end + gt + 1);
                }
                break;
            }
            search_from = after_close_tag + 1;
        }
        if let Some(next_pos) = closed_at {
            out.push(' ');
            pos = next_pos;
            continue;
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
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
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
            // Preserve literal `<` in math/code snippets such as `a < b` or `x < 5`.
            let looks_like_tag = chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'));
            if looks_like_tag {
                in_tag = true;
                quote = None;
                tag_buf.clear();
            } else {
                out.push(ch);
            }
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
            "&amp;" | "&#38;" => out.push('&'),
            "&lt;" | "&#60;" => out.push('<'),
            "&gt;" | "&#62;" => out.push('>'),
            "&quot;" | "&#34;" | "&#x22;" | "&#X22;" => out.push('"'),
            "&#39;" | "&apos;" | "&#x27;" | "&#X27;" => out.push('\''),
            "&nbsp;" => out.push(' '),
            _ => out.push_str(entity),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}
