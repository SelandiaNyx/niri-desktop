//! Display-only Unicode Bidi/control sanitization and localized formatting helpers for
//! `snapper_coredump_ui`.
//!
//! - **What this file owns**:
//!   - Whitespace-first single-line sanitization for Snapper descriptions, paths, config names,
//!     coredump `comm` names, and backend error strings.
//!   - Multiline Bidi/control sanitization for `coredumpctl info` clipboard payloads (preserving
//!     `\n` line structure while removing Trojan-Source overrides, ANSI ESC, and NUL/control bytes).
//!   - Localized formatting helpers for stat tiles, diff headers, and confirmation dialog bodies.
//! - **Explicitly does NOT own**: GTK widgets, Polkit execution, or path security validation
//!   (delegated to `niridesk-sys::os_convergence::snapper_coredump`).
//! - **Safety & degradation boundaries**: Pure, host-independent helpers with zero panics or
//!   byte-index slicing; all truncation respects UTF-8 scalar boundaries.

use niridesk_ipc::UiLocale;

/// Maximum characters shown in toast/header error strings.
pub(super) const ERROR_DISPLAY_MAX_CHARS: usize = 200;
/// Maximum characters rendered for untrusted snapshot/file display labels.
pub(super) const LABEL_DISPLAY_MAX_CHARS: usize = 160;
/// Maximum characters kept in a sanitized `coredumpctl info` clipboard payload.
pub(super) const COREDUMP_CLIPBOARD_MAX_CHARS: usize = 32 * 1024;

/// Return `true` for Unicode Bidi overrides, isolates, directional marks, and invisible
/// zero-width format characters that can spoof visual order in UI labels or copied reports.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Truncate `text` to at most `max_chars` Unicode scalar values, appending `'…'` when cut.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return prefix;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = prefix.chars().take(max_chars - 1).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Sanitize untrusted single-line text for safe display in GTK labels and dialogs.
///
/// Whitespace collapsing intentionally runs *before* `is_control()` so `\t`, `\r`, and `\n`
/// become single word-separating spaces instead of gluing adjacent tokens together.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    truncate_chars(&out, max_chars)
}

/// Sanitize multiline `coredumpctl info` text copied to the clipboard.
///
/// Normalizes `\r\n`/`\r` to `\n`, preserves horizontal tabs, strips Unicode Bidi overrides,
/// zero-width format characters, and all other C0/C1 control bytes, then bounds length.
pub(super) fn sanitize_multiline_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_cr = false;

    for ch in raw.chars() {
        if ch == '\r' {
            out.push('\n');
            prev_cr = true;
            continue;
        }
        if ch == '\n' {
            if !prev_cr {
                out.push('\n');
            }
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
    }

    truncate_chars(out.trim_end(), max_chars)
}

/// Sanitize backend error text for toast notifications and diff headers.
pub(super) fn format_error_toast(raw: &str, loc: UiLocale) -> String {
    let cleaned = sanitize_display_text(raw, ERROR_DISPLAY_MAX_CHARS);
    if cleaned.is_empty() {
        match loc {
            UiLocale::ZhCn => "操作失败（无详细信息）。".to_string(),
            UiLocale::EnUs => "Operation failed (no details).".to_string(),
        }
    } else {
        cleaned
    }
}

/// Format the Snapper stat tile summary with a sanitized config name.
pub(super) fn format_snapper_tile(loc: UiLocale, cfg: &str, count: usize) -> String {
    let safe_cfg = sanitize_display_text(cfg, 64);
    match loc {
        UiLocale::ZhCn => format!("{safe_cfg} · {count} 个快照"),
        UiLocale::EnUs => format!("{safe_cfg} · {count} snapshots"),
    }
}

/// Format the coredump stat tile summary.
pub(super) fn format_coredump_tile(loc: UiLocale, count: usize, size_label: &str) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 个 · {size_label}"),
        UiLocale::EnUs => format!("{count} dumps · {size_label}"),
    }
}

/// Format the snapshot diff list header for a given snapshot id and change count.
pub(super) fn format_diff_header(loc: UiLocale, snap_id: u32, count: usize) -> String {
    match loc {
        UiLocale::ZhCn => {
            format!("快照 #{snap_id} 差异：共 {count} 项变更（最多显示前 30 项）")
        }
        UiLocale::EnUs => {
            format!("Snapshot #{snap_id} diff: {count} changed files (showing up to 30)")
        }
    }
}

/// Format the destructive confirmation dialog body with a Bidi-sanitized restore path.
pub(super) fn format_restore_confirm_body(loc: UiLocale, snap_id: u32, path: &str) -> String {
    let safe_path = sanitize_display_text(path, LABEL_DISPLAY_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("将先备份当前文件，再从快照 #{snap_id} 恢复：{safe_path}"),
        UiLocale::EnUs => {
            format!("Back up the live file and restore from snapshot #{snap_id}: {safe_path}")
        }
    }
}
