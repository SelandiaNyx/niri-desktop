//! Pure display sanitization, icon/band classification, and single-language formatters for
//! `network_remote::wifi_interfaces::list_builders`.
//!
//! - **Owns**: Unicode Bidi/control stripping for untrusted NetworkManager display strings, SSID
//!   empty/hidden fallback classification, Wi-Fi signal/band/interface icon mapping, CIDR stripping
//!   for clipboard copy, and localized error/overflow formatters.
//! - **Does NOT own**: GTK widget construction (`interface_list.rs`, `wifi_list.rs`) or async
//!   NetworkManager actions (`wifi_row_actions.rs`).
//! - **Safety**: Display strings never identify D-Bus objects. Failure copy only receives a fixed,
//!   localized issue message. Address copying is separate from wireless authorization.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Maximum number of Wi-Fi access point rows rendered in the inline list.
pub(super) const MAX_VISIBLE_APS: usize = 10;

/// Max visible scalar values for interface device names (`wlan0`, `enp3s0`, etc.).
pub(super) const IFACE_DEVICE_MAX_CHARS: usize = 48;
/// Max visible scalar values for active connection profile badges.
pub(super) const IFACE_CONN_MAX_CHARS: usize = 64;
/// Max visible scalar values for joined IPv4/IPv6/DNS display strings.
pub(super) const IFACE_ADDR_MAX_CHARS: usize = 160;
/// Max visible scalar values for MAC tooltips and gateway labels.
pub(super) const IFACE_META_MAX_CHARS: usize = 96;
/// Max visible scalar values for Wi-Fi SSID labels and confirmation dialog headings.
pub(super) const WIFI_SSID_MAX_CHARS: usize = 64;
/// Max visible scalar values for sanitized backend error messages in feedback labels and toasts.
pub(super) const WIFI_ERROR_MAX_CHARS: usize = 240;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_wifi_display_text;

/// Sanitize an untrusted SSID for display.
///
/// Returns `(display_text, is_real_ssid)`. Only tag the GTK label with `.nd-user-content` when
/// `is_real_ssid` is `true` so the localized fallback label remains covered by strict
/// single-language auditing.
pub(super) fn format_wifi_ssid_display(raw_ssid: &str, locale: UiLocale) -> (String, bool) {
    let sanitized = sanitize_wifi_display_text(raw_ssid, WIFI_SSID_MAX_CHARS);
    if sanitized.is_empty() {
        (tr(locale, "隐藏网络", "Hidden Network").to_string(), false)
    } else {
        (sanitized, true)
    }
}

/// Map a NetworkManager interface kind string to a symbolic GTK icon name.
pub(super) fn interface_icon_name(kind: &str) -> &'static str {
    match kind {
        "wifi" => "network-wireless-symbolic",
        "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
        _ => "network-wired-activated-symbolic",
    }
}

/// Map Wi-Fi signal strength percentage to a symbolic GTK icon name.
pub(super) fn wifi_signal_icon_name(signal_percent: u8) -> &'static str {
    if signal_percent >= 75 {
        "network-wireless-signal-excellent-symbolic"
    } else if signal_percent >= 50 {
        "network-wireless-signal-good-symbolic"
    } else {
        "network-wireless-signal-ok-symbolic"
    }
}

/// Classify a Wi-Fi channel frequency (MHz) into its human-readable band label.
pub(super) fn wifi_band_label(frequency_mhz: u32) -> &'static str {
    if frequency_mhz >= 5900 {
        "6GHz"
    } else if frequency_mhz >= 4900 {
        "5GHz"
    } else {
        "2.4GHz"
    }
}

/// Strip an optional CIDR prefix length (e.g. `/24`) and trim surrounding whitespace for clipboard
/// copy.
pub(super) fn extract_primary_ipv4(raw_addr: &str) -> String {
    raw_addr
        .split('/')
        .next()
        .unwrap_or(raw_addr)
        .trim()
        .to_string()
}

/// Category for localized Wi-Fi action failure messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::network_remote::wifi_interfaces) enum WifiErrorKind {
    Disconnect,
    OpenConnect,
    PskConnect,
}

/// Format a localized Wi-Fi error string with Bidi/control sanitization applied to backend output.
pub(in crate::domains::network_remote::wifi_interfaces) fn format_wifi_error(
    err: &str,
    kind: WifiErrorKind,
    locale: UiLocale,
) -> String {
    let safe_err = sanitize_wifi_display_text(err, WIFI_ERROR_MAX_CHARS);
    let detail = if safe_err.is_empty() {
        tr(locale, "未知错误", "Unknown error")
    } else {
        safe_err.as_str()
    };
    match (kind, locale) {
        (WifiErrorKind::Disconnect, UiLocale::ZhCn) => format!("断开无线网络失败：{detail}"),
        (WifiErrorKind::Disconnect, UiLocale::EnUs) => {
            format!("Failed disconnecting Wi-Fi: {detail}")
        }
        (WifiErrorKind::OpenConnect, UiLocale::ZhCn) => format!("连接失败：{detail}"),
        (WifiErrorKind::OpenConnect, UiLocale::EnUs) => format!("Connection failed: {detail}"),
        (WifiErrorKind::PskConnect, UiLocale::ZhCn) => format!("加密网络连接失败：{detail}"),
        (WifiErrorKind::PskConnect, UiLocale::EnUs) => {
            format!("Secure connection failed: {detail}")
        }
    }
}

/// Format the footer caption shown when more Wi-Fi APs exist than [`MAX_VISIBLE_APS`].
pub(super) fn format_wifi_overflow_caption(extra: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            format!("已按信号强度显示前 {MAX_VISIBLE_APS} 个热点，另有 {extra} 个较弱热点未展开。")
        }
        UiLocale::EnUs => {
            format!(
                "Showing strongest {MAX_VISIBLE_APS} networks (+{extra} more out of range/weaker)."
            )
        }
    }
}
