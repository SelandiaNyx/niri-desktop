//! Pure single-language copy formatters and Bidi/control-char display sanitization for
//! `"kernel-modules"` (`modules_card::view_build`).
//!
//! What this file owns:
//! - Localized badge, confirmation, validation, protected-module warning, and probe-error copy.
//! - [`sanitize_display_text`] for untrusted or dynamic single-line GTK labels, dialogs, and toasts.
//!
//! What this file does NOT own: GTK widget construction (`widgets.rs`), signal wiring (`wiring.rs`),
//! async `/proc/modules` probing (`probe.rs`), or Polkit execution (`polkit_exec.rs`).
//!
//! Safety: pure and side-effect-free. Collapses whitespace (`\r`/`\n`/`\t`/Unicode whitespace)
//! before stripping remaining C0/C1 controls so adjacent tokens never merge, and unconditionally
//! strips Unicode Bidi overrides, isolates, and directional marks.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for probe error strings.
pub(in crate::domains::configs_audit::kernel_modules::modules_card) const MODULE_ERROR_MAX_CHARS: usize = 240;

/// Maximum displayed character count (including trailing `'…'`) for drop-in path captions.
pub(super) const MODULE_PATH_MAX_CHARS: usize = 256;

/// Returns `true` for Unicode Bidi overrides, isolates, directional marks, and invisible format
/// chars that can spoof visual ordering inside GTK labels, tooltips, dialogs, or toast
/// notifications.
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

/// Sanitize dynamic or external text before displaying it in single-line GTK labels or toasts.
///
/// Order matters: `\r`, `\n`, `\t`, and non-control whitespace collapse to a single ASCII space
/// **before** `c.is_control()` drops remaining C0/C1 controls so tokens never glue together.
/// Unicode Bidi controls are stripped unconditionally. Truncation caps at `max_chars` Unicode
/// scalar values ending with `'…'`, trimming any trailing space before `'…'`.
pub(in crate::domains::configs_audit::kernel_modules::modules_card) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is skipped without an extra trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    if max_chars == 1 {
        return "…".to_string();
    }

    let mut truncated: String = cleaned.chars().take(max_chars - 1).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

pub(super) fn initial_count_badge(loc: UiLocale) -> &'static str {
    if loc.is_zh() { "0 项" } else { "0" }
}

pub(super) fn initial_visible_badge(loc: UiLocale) -> &'static str {
    if loc.is_zh() { "0 项" } else { "0 Items" }
}

pub(super) fn protected_module_hint_msg(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "核心引导、磁盘文件系统与 USB/HID 输入设备关键内核模块受安全锁保护，禁止加入黑名单。",
        "Critical boot, storage, and input modules (ext4, btrfs, nvme, usbcore, hid, evdev, etc.) are protected against accidental blacklisting.",
    )
}

pub(super) fn invalid_module_name_msg(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "模块名称无效：请填写 1 至 64 个字母、数字、下划线或连字符。",
        "Invalid module name: expected 1..=64 characters matching [a-zA-Z0-9_-].",
    )
}

pub(super) fn protected_module_blocked_msg(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "已拦截：核心引导、存储或输入设备模块受安全锁保护，禁止加入黑名单。",
        "Blocked: critical boot, storage, or input module cannot be blacklisted.",
    )
}

pub(super) fn format_autoload_confirm_body(valid_name: &str, loc: UiLocale) -> String {
    let safe_name = sanitize_display_text(valid_name, 64);
    let safe_path = sanitize_display_text(niridesk_sys::MODULES_LOAD_STUDIO_PATH, MODULE_PATH_MAX_CHARS);
    if loc.is_zh() {
        format!("将把内核模块“{safe_name}”添加到 {safe_path} 并备份原有文件。是否继续？")
    } else {
        format!("Add module {safe_name} to {safe_path} via Polkit?")
    }
}

pub(super) fn format_blacklist_confirm_body(valid_name: &str, loc: UiLocale) -> String {
    let safe_name = sanitize_display_text(valid_name, 64);
    let safe_path = sanitize_display_text(
        niridesk_sys::MODPROBE_BLACKLIST_STUDIO_PATH,
        MODULE_PATH_MAX_CHARS,
    );
    if loc.is_zh() {
        format!("将把模块“{safe_name}”添加到 {safe_path} 禁止开机加载并备份原有文件。是否继续？")
    } else {
        format!("Add module {safe_name} to {safe_path} via Polkit?")
    }
}

pub(super) fn format_probe_error_msg(raw_err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_display_text(raw_err, MODULE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("读取内核模块列表失败：{safe_err}"),
        UiLocale::EnUs => format!("Failed probing kernel modules: {safe_err}"),
    }
}
