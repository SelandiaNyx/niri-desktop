//! Whitespace-first bounded Bidi/control sanitization and localized feedback formatters for
//! `appearance::identity_account::user_account_card`.
//!
//! - **Owns**: `sanitize_account_display_text`, `format_user_display_name`,
//!   `format_shell_option_label`, `is_admin_group_name`, `sanitize_group_chip`, and pure
//!   dual-locale `chsh` confirmation/status formatters.
//! - **Does NOT own**: GTK widgets, async probing, or Polkit execution.
//! - **Safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking paths.
//!   Collapses whitespace (`\r`, `\n`, `\t`, non-control Unicode whitespace) *before* stripping
//!   Unicode Bidi controls and C0/C1 control characters so adjacent tokens never fuse while
//!   preventing visual order spoofing inside GTK labels and confirmation dialogs.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::greeter_wallpaper::format_shell_display_label;

/// Maximum displayed scalar count (including trailing `'…'`) for user/real-name display.
pub(super) const MAX_ACCOUNT_FIELD_CHARS: usize = 128;

/// Maximum displayed scalar count (including trailing `'…'`) for group badge chips.
pub(super) const MAX_GROUP_CHIP_CHARS: usize = 64;

/// Maximum displayed scalar count (including trailing `'…'`) for login shell paths/labels.
pub(super) const MAX_SHELL_PATH_CHARS: usize = 160;

/// Maximum displayed scalar count (including trailing `'…'`) for Polkit error feedback.
pub(super) const MAX_ERROR_CHARS: usize = 200;

/// Neutral fallback marker when a required display field is empty after sanitization.
const EMPTY_FIELD_FALLBACK: &str = "—";

/// Re-export canonical whitespace-first Bidi/control single-line sanitizer for account fields.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_account_display_text;

/// Format the username and optional real name for the account identity metric cell.
pub(super) fn format_user_display_name(username: &str, real_name: &str) -> String {
    let safe_user = sanitize_account_display_text(username, MAX_ACCOUNT_FIELD_CHARS);
    let safe_real = sanitize_account_display_text(real_name, MAX_ACCOUNT_FIELD_CHARS);
    if safe_user.is_empty() && safe_real.is_empty() {
        return EMPTY_FIELD_FALLBACK.to_string();
    }
    if safe_user.is_empty() {
        return safe_real;
    }
    if !safe_real.is_empty() && safe_real != safe_user {
        format!("{safe_user} ({safe_real})")
    } else {
        safe_user
    }
}

/// Sanitize a single shell path for direct label/tooltip display.
pub(super) fn sanitize_shell_path_display(shell_path: &str) -> String {
    let safe = sanitize_account_display_text(shell_path, MAX_SHELL_PATH_CHARS);
    if safe.is_empty() {
        EMPTY_FIELD_FALLBACK.to_string()
    } else {
        safe
    }
}

/// Format and sanitize a login shell option label (`Fish (/usr/bin/fish)`, etc.) for dropdowns.
pub(super) fn format_shell_option_label(shell_path: &str) -> String {
    let formatted = format_shell_display_label(shell_path);
    let safe = sanitize_account_display_text(&formatted, MAX_SHELL_PATH_CHARS);
    if safe.is_empty() {
        EMPTY_FIELD_FALLBACK.to_string()
    } else {
        safe
    }
}

/// Exact check on raw group name so spoofed whitespace/Bidi suffixes cannot gain admin styling.
pub(super) fn is_admin_group_name(raw_group: &str) -> bool {
    matches!(raw_group, "wheel" | "sudo")
}

/// Sanitize a group name for display as a badge chip; returns `None` if empty after sanitization.
pub(super) fn sanitize_group_chip(raw_group: &str) -> Option<String> {
    let safe = sanitize_account_display_text(raw_group, MAX_GROUP_CHIP_CHARS);
    if safe.is_empty() { None } else { Some(safe) }
}

/// Format the destructive confirmation dialog body for changing a user's default login shell.
pub(super) fn format_shell_confirm_body(
    username: &str,
    target_shell: &str,
    loc: UiLocale,
) -> String {
    let safe_user = {
        let s = sanitize_account_display_text(username, MAX_ACCOUNT_FIELD_CHARS);
        if s.is_empty() {
            EMPTY_FIELD_FALLBACK.to_string()
        } else {
            s
        }
    };
    let safe_shell = sanitize_shell_path_display(target_shell);
    let account = tr(loc, "账户", "Account");
    let target = tr(loc, "目标登录终端", "New login shell");
    format!("{account} {safe_user} · {target} {safe_shell}")
}

/// Format the success status/toast line after `chsh` completes via Polkit.
pub(super) fn format_shell_changed_msg(target_shell: &str, loc: UiLocale) -> String {
    let safe_shell = sanitize_shell_path_display(target_shell);
    let verified = tr(loc, "已核实登录终端", "Verified login shell");
    let when = tr(loc, "下次登录生效。", "Takes effect on your next login.");
    format!("{verified} {safe_shell} · {when}")
}

/// Format the failure status/toast line when `chsh` fails via Polkit.
pub(super) fn format_shell_failed_msg(err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_account_display_text(err, MAX_ERROR_CHARS);
    let action = tr(
        loc,
        "未能确认登录终端修改",
        "Login shell change unconfirmed",
    );
    let detail = if safe_err.is_empty() {
        tr(loc, "未知错误", "unknown error")
    } else {
        &safe_err
    };
    format!("{action} · {detail}")
}
