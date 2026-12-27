//! Pure Bidi-safe display sanitization and localized single-language copy formatters for
//! `network_remote::wifi_interfaces::saved_profiles`.
//!
//! - **Owns**: Whitespace-first bounded Unicode Bidi/format/control sanitization for untrusted
//!   NetworkManager profile names, device names, UUID tooltips, and backend error messages, plus
//!   pure `tr()` / locale-aware toast and confirmation dialog formatters.
//! - **Does NOT own**: GTK widget creation (`row.rs`, `mod.rs`) or async D-Bus calls (`actions.rs`).
//! - **Safety & fault-isolation boundaries**: Pure functions with zero I/O, zero `unsafe`, and zero
//!   panicking paths. Never pass sanitized strings back to NetworkManager D-Bus APIs; keep raw
//!   UUIDs and connection names strictly for backend calls.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum visible Unicode scalar values for saved profile display names.
pub(super) const PROFILE_NAME_MAX_CHARS: usize = 64;
/// Maximum visible Unicode scalar values for profile UUID tooltips.
pub(super) const PROFILE_UUID_MAX_CHARS: usize = 64;
/// Maximum visible Unicode scalar values for bound network device names.
pub(super) const PROFILE_DEVICE_MAX_CHARS: usize = 48;
/// Maximum visible Unicode scalar values for sanitized backend error messages in toasts.
pub(super) const PROFILE_ERROR_MAX_CHARS: usize = 240;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_profile_display_text;

/// Sanitize a saved profile name for display.
///
/// Returns `(display_name, is_real_name)`. Only tag the GTK label with `.nd-user-content` when
/// `is_real_name` is `true`, keeping the localized fallback strictly under single-language audits.
pub(super) fn format_profile_name_display(raw_name: &str, loc: UiLocale) -> (String, bool) {
    let cleaned = sanitize_profile_display_text(raw_name, PROFILE_NAME_MAX_CHARS);
    if cleaned.is_empty() {
        (tr(loc, "未命名配置", "Unnamed Profile").to_string(), false)
    } else {
        (cleaned, true)
    }
}

/// Sanitize a bound network device name (e.g. `wlan0`, `enp3s0`) for display.
pub(super) fn format_profile_device_display(raw_device: &str) -> String {
    sanitize_profile_display_text(raw_device, PROFILE_DEVICE_MAX_CHARS)
}

/// Sanitize a saved profile UUID for tooltip display.
pub(super) fn format_profile_uuid_tooltip(raw_uuid: &str) -> String {
    sanitize_profile_display_text(raw_uuid, PROFILE_UUID_MAX_CHARS)
}

/// Format toast text after toggling a profile's autoconnect flag.
pub(super) fn format_autoconnect_toast(display_name: &str, enabled: bool, loc: UiLocale) -> String {
    match (enabled, loc) {
        (true, UiLocale::ZhCn) => format!("已为“{display_name}”开启自动连接。"),
        (false, UiLocale::ZhCn) => format!("已关闭“{display_name}”的自动连接。"),
        (true, UiLocale::EnUs) => format!("Enabled autoconnect for \"{display_name}\"."),
        (false, UiLocale::EnUs) => format!("Disabled autoconnect for \"{display_name}\"."),
    }
}

/// Format toast text after activating or disconnecting a saved profile.
pub(super) fn format_toggle_toast(display_name: &str, connected: bool, loc: UiLocale) -> String {
    match (connected, loc) {
        (true, UiLocale::ZhCn) => format!("已连接网络配置“{display_name}”。"),
        (false, UiLocale::ZhCn) => format!("已断开网络配置“{display_name}”。"),
        (true, UiLocale::EnUs) => format!("Connected \"{display_name}\"."),
        (false, UiLocale::EnUs) => format!("Disconnected \"{display_name}\"."),
    }
}

/// Format toast text after deleting a saved profile.
pub(super) fn format_delete_toast(display_name: &str, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("已删除网络配置“{display_name}”。"),
        UiLocale::EnUs => format!("Deleted profile \"{display_name}\"."),
    }
}

/// Format confirmation dialog heading when disconnecting an active profile.
pub(super) fn format_disconnect_heading(display_name: &str, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("断开网络配置“{display_name}”？"),
        UiLocale::EnUs => format!("Disconnect Profile \"{display_name}\"?"),
    }
}

/// Format confirmation dialog heading when deleting a saved profile.
pub(super) fn format_delete_heading(display_name: &str, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("删除网络配置“{display_name}”？"),
        UiLocale::EnUs => format!("Delete Saved Profile \"{display_name}\"?"),
    }
}

/// Category for localized saved-profile action failure messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProfileActionErrorKind {
    Autoconnect,
    Toggle,
    Delete,
}

/// Format a localized saved-profile error toast with Bidi/control sanitization on backend output.
/// Omits the trailing separator when the sanitized error detail is empty.
pub(super) fn format_profile_error(
    err: &str,
    kind: ProfileActionErrorKind,
    loc: UiLocale,
) -> String {
    let prefix = match (kind, loc) {
        (ProfileActionErrorKind::Autoconnect, UiLocale::ZhCn) => "修改自动连接失败",
        (ProfileActionErrorKind::Autoconnect, UiLocale::EnUs) => "Failed updating autoconnect",
        (ProfileActionErrorKind::Toggle, UiLocale::ZhCn) => "切换连接状态失败",
        (ProfileActionErrorKind::Toggle, UiLocale::EnUs) => "Failed toggling connection",
        (ProfileActionErrorKind::Delete, UiLocale::ZhCn) => "删除网络配置失败",
        (ProfileActionErrorKind::Delete, UiLocale::EnUs) => "Failed deleting profile",
    };
    let safe_err = sanitize_profile_display_text(err, PROFILE_ERROR_MAX_CHARS);
    if safe_err.is_empty() {
        return prefix.to_string();
    }
    match loc {
        UiLocale::ZhCn => format!("{prefix}：{safe_err}"),
        UiLocale::EnUs => format!("{prefix}: {safe_err}"),
    }
}
