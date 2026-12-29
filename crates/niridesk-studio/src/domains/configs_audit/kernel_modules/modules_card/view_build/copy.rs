//! Pure single-language copy formatters and Bidi/control-char display sanitization for
//! `"kernel-modules"` (`modules_card::view_build`).
//!
//! What this file owns:
//! - Localized badge, confirmation, validation, protected-module warning, and probe-error copy.
//! - [`sanitize_display_text`] for untrusted or dynamic single-line GTK labels, dialogs, and toasts.
//!
//! What this file does NOT own: GTK widget construction (`widgets.rs`), signal wiring (`wiring.rs`),
//! async `/proc/modules` probing (`probe.rs`), or Polkit execution (`review.rs`).
//!
//! Safety: pure and side-effect-free. Collapses whitespace (`\r`/`\n`/`\t`/Unicode whitespace)
//! before stripping remaining C0/C1 controls so adjacent tokens never merge, and unconditionally
//! strips Unicode Bidi overrides, isolates, and directional marks.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for probe error strings.
pub(in crate::domains::configs_audit::kernel_modules::modules_card) const MODULE_ERROR_MAX_CHARS:
    usize = 240;

/// Maximum displayed character count (including trailing `'…'`) for drop-in path captions.
pub(super) const MODULE_PATH_MAX_CHARS: usize = 256;

/// Re-exported canonical single-line sanitizer for dynamic or external GTK labels and toasts.
pub(in crate::domains::configs_audit::kernel_modules::modules_card) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

pub(super) fn initial_count_badge(loc: UiLocale) -> &'static str {
    if loc.is_zh() { "0 项" } else { "0" }
}

pub(super) fn initial_visible_badge(loc: UiLocale) -> &'static str {
    if loc.is_zh() { "0 项" } else { "0 Items" }
}

pub(super) fn protected_module_hint_msg(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "引导、存储和输入所需的关键模块以及正在使用的模块不可加入黑名单。",
        "Critical boot, storage and input modules and modules in use are protected from blacklisting.",
    )
}

pub(super) fn invalid_module_name_msg(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "名称须为 1 至 55 个英文字母、数字、下划线或连字符，首位不能用连字符。",
        "Use 1 to 55 ASCII letters, numbers, underscores or hyphens. Start without a hyphen.",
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
    let safe_path = sanitize_display_text(
        niridesk_sys::MODULES_LOAD_STUDIO_PATH,
        MODULE_PATH_MAX_CHARS,
    );
    if loc.is_zh() {
        format!("将把内核模块“{safe_name}”添加到 {safe_path} 并备份原有文件。是否继续？")
    } else {
        format!("Add module {safe_name} to {safe_path} and back up any existing file via Polkit?")
    }
}

pub(super) fn format_blacklist_confirm_body(valid_name: &str, loc: UiLocale) -> String {
    let safe_name = sanitize_display_text(valid_name, 64);
    let safe_path = sanitize_display_text(
        niridesk_sys::MODPROBE_BLACKLIST_STUDIO_PATH,
        MODULE_PATH_MAX_CHARS,
    );
    if loc.is_zh() {
        format!(
            "将把模块“{safe_name}”添加到 {safe_path}，限制开机自动加载并备份原有文件。直接加载仍有可能。是否继续？"
        )
    } else {
        format!(
            "Blacklist module {safe_name} in {safe_path} to limit automatic loading at boot? Authorization creates a backup. Direct loads may still succeed."
        )
    }
}

pub(super) fn format_probe_error_msg(raw_err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_display_text(raw_err, MODULE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("读取内核模块列表失败：{safe_err}"),
        UiLocale::EnUs => format!("Failed probing kernel modules: {safe_err}"),
    }
}

/// Never surface the low-level text returned by the privileged writer.
/// It may contain local paths, untranslated errors or untrusted content.
pub(super) fn error_text(loc: UiLocale, error: niridesk_sys::ModuleError) -> &'static str {
    use niridesk_sys::ModuleError::*;
    match error {
        RuntimeUnavailable => tr(
            loc,
            "无法核对模块占用情况，已暂停新增黑名单项。请刷新重试。",
            "Cannot verify module usage. Blacklist additions are paused. Refresh to retry.",
        ),
        Unreadable => tr(
            loc,
            "无法安全读取此文件。请刷新重试。",
            "Cannot safely read this file. Refresh to retry.",
        ),
        Unsupported => tr(
            loc,
            "文件含无法安全修改的规则，已保留原文。请在配置编辑器中核对。",
            "The file contains unsupported rules. Its contents were preserved. Review them in the configuration editor.",
        ),
        InvalidName => invalid_module_name_msg(loc),
        Protected => protected_module_blocked_msg(loc),
        InUse => tr(
            loc,
            "该模块正在使用或被其他模块依赖，已阻止加入黑名单。",
            "This module is in use or required by another module. Blacklisting is blocked.",
        ),
        Conflict => tr(
            loc,
            "另一份启动规则已包含这个模块。请先移除冲突项。",
            "The other boot policy already contains this module. Remove that entry first.",
        ),
        NoChange => tr(
            loc,
            "当前已是所选状态。",
            "The requested setting is already in effect.",
        ),
        Limit => tr(
            loc,
            "此修改会超出规则数量或文件大小限制。",
            "This change exceeds the entry or file size limit.",
        ),
        ReadOnly => tr(
            loc,
            "此文件只可查看。为保留其权限和归属，已停用修改。",
            "This file is read-only to preserve its permissions and ownership.",
        ),
        NoUndo => tr(loc, "暂无可撤销的变更。", "No change is available to undo."),
    }
}
