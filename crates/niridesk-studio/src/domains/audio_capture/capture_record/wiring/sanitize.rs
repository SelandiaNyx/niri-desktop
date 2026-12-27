//! Whitespace-first bounded Bidi/control sanitization and localized feedback formatters for
//! Domain 4 `"capture-center"` wiring.
//!
//! - **Owns**: [`sanitize_error_text`], [`sanitize_path_display`], [`ERROR_TEXT_MAX_CHARS`],
//!   [`PATH_TEXT_MAX_CHARS`], and pure localized error/status message formatters shared by
//!   `screenshots`, `recorder`, and unit tests.
//! - **Does NOT own**: Widget updates, IPC transport, or filesystem path mutations.
//! - **Safety invariants**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Collapses
//!   `\r`, `\n`, `\t`, and all Unicode whitespace **before** filtering `is_control()` in error text
//!   so line-breaking controls become word separators while Bidi spoofing marks, invisible format
//!   characters, and remaining C0/C1/DEL controls are stripped. [`sanitize_path_display`] preserves
//!   literal spaces inside displayed file paths while mapping `\r`/`\n`/`\t` to spaces and stripping
//!   the canonical 17 invisible/Bidi/BOM/ZWSP marks plus C0/C1/DEL controls.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CaptureError;

use crate::domains::sanitize::is_bidi_or_invisible_format;

/// Maximum Unicode scalar values (including trailing `'…'`) allowed in sanitized error text.
pub(super) const ERROR_TEXT_MAX_CHARS: usize = 200;

/// Maximum Unicode scalar values (including trailing `'…'`) allowed in displayed capture paths.
pub(super) const PATH_TEXT_MAX_CHARS: usize = 512;

/// Sanitize untrusted backend/IPC error text for single-line GTK label, tooltip, and toast
/// display:
///
/// 1. Collapses `\r`, `\n`, `\t`, and all Unicode whitespace runs into a single ASCII space
///    **before** filtering `is_control()`, trimming leading and trailing spaces.
/// 2. Strips Bidi overrides/isolates/marks, zero-width/BOM format chars, and remaining C0/C1
///    control characters.
/// 3. Bounds output allocation and length to `max_chars` Unicode scalar values, trimming any
///    trailing space immediately before `'…'` when truncated.
pub(super) fn sanitize_error_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Check whitespace BEFORE `is_control()` so `\r`, `\n`, and `\t` collapse to spaces
        // instead of gluing adjacent tokens together.
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need_space = pending_space && ch != '…';
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }

    if !truncated {
        return out;
    }

    while out_len >= max_chars && out.pop().is_some() {
        out_len -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Sanitize an untrusted filesystem path strictly for GTK label/tooltip display while callers
/// keep the raw `PathBuf` untouched for filesystem and launch operations.
///
/// Maps `\r`, `\n`, and `\t` to ASCII spaces, preserves literal spaces inside paths, strips the
/// canonical 17 invisible/Bidi/BOM/ZWSP marks plus remaining C0/C1/DEL control chars, and bounds
/// output length to [`PATH_TEXT_MAX_CHARS`] Unicode scalar values.
pub(super) fn sanitize_path_display(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(PATH_TEXT_MAX_CHARS.saturating_mul(4)));
    let mut count = 0_usize;
    let mut truncated = false;

    for ch in raw.chars() {
        let mapped = if matches!(ch, '\r' | '\n' | '\t') {
            ' '
        } else if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        } else {
            ch
        };
        if count >= PATH_TEXT_MAX_CHARS {
            truncated = true;
            break;
        }
        out.push(mapped);
        count += 1;
    }

    if truncated {
        out.pop();
        out.push('…');
    }
    out
}

fn sanitize_error_or_fallback(raw: &str, loc: UiLocale) -> String {
    let cleaned = sanitize_error_text(raw, ERROR_TEXT_MAX_CHARS);
    if cleaned.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        cleaned
    }
}

pub(in super::super) fn format_open_folder_error_toast(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法启动文件管理器打开输出目录。",
        "Could not launch file manager for the output folder.",
    )
}

pub(super) fn format_daemon_timeout_error(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法确认桌面守护录屏状态（超时）",
        "Timed out verifying shell recorder state",
    )
}

pub(super) fn format_unexpected_daemon_reply(reply_debug: &str, loc: UiLocale) -> String {
    let safe_reply = sanitize_error_or_fallback(reply_debug, loc);
    match loc {
        UiLocale::ZhCn => format!("未收到录屏状态确认：{safe_reply}"),
        UiLocale::EnUs => format!("unexpected daemon reply: {safe_reply}"),
    }
}

pub(super) fn format_region_capture_error(err: &CaptureError, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => {
            "区域截图未完成，请确认 niridesk-capture 与 Wayland 合成器运行正常。".to_string()
        }
        UiLocale::EnUs => {
            let safe_err = sanitize_error_or_fallback(&err.to_string(), loc);
            format!("Region capture failed: {safe_err}")
        }
    }
}

pub(super) fn format_compositor_screenshot_error(err: &CaptureError, loc: UiLocale) -> String {
    match loc {
        UiLocale::EnUs => {
            let safe_err = sanitize_error_or_fallback(&err.to_string(), loc);
            format!("Compositor screenshot failed: {safe_err}")
        }
        UiLocale::ZhCn => {
            let detail = match err {
                CaptureError::Io(_) => "文件读写异常".to_string(),
                CaptureError::Niri(_) => "合成器通信异常".to_string(),
                CaptureError::Store(_) => "本地存储异常".to_string(),
                CaptureError::Json(_) => "数据解析异常".to_string(),
                CaptureError::Cancelled => "用户已取消操作".to_string(),
                CaptureError::MissingTool(tool) => {
                    format!("缺少截图工具：{}", sanitize_error_or_fallback(tool, loc))
                }
                CaptureError::CommandFailed(raw) => sanitize_error_or_fallback(raw, loc),
            };
            format!("合成器截图失败：{detail}")
        }
    }
}

pub(super) fn format_recorder_error(raw_err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_error_or_fallback(raw_err, loc);
    match loc {
        UiLocale::ZhCn => format!("录屏操作失败：{safe_err}"),
        UiLocale::EnUs => format!("Screen recorder failed: {safe_err}"),
    }
}

pub(super) fn format_recording_started_status(fps: u32, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("硬件录屏已开始 · {fps} FPS"),
        UiLocale::EnUs => format!("Recording started · {fps} FPS"),
    }
}
