//! Pure display sanitization, icon/band classification, and single-language formatters for
//! `network_remote::wifi_interfaces::list_builders`.
//!
//! - **Owns**: Unicode Bidi/control stripping for untrusted NetworkManager display strings, SSID
//!   empty/hidden fallback classification, Wi-Fi signal/band/interface icon mapping, CIDR stripping
//!   for clipboard copy, and localized error/overflow formatters.
//! - **Does NOT own**: GTK widget construction (`interface_list.rs`, `wifi_list.rs`) or async
//!   NetworkManager actions (`wifi_row_actions.rs`).
//! - **Safety**: Never apply [`sanitize_wifi_display_text`] to raw SSIDs passed to
//!   `NetworkManagerClient::connect_wifi` or to raw IP addresses written to the clipboard. Pure,
//!   zero `unsafe`, zero panicking paths.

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

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format controls that
/// bypass `char::is_control()` and can spoof visual order inside GTK labels, tooltips,
/// confirmation dialogs, or toast notifications.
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

/// Sanitize untrusted NetworkManager / Wi-Fi text before rendering in GTK widgets, tooltips,
/// dialogs, or toasts.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `char::is_control()` so embedded newlines/tabs separate tokens instead of
///   gluing them together.
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and all remaining C0/C1 control
///   characters.
/// - Trims leading/trailing spaces and caps length to `max_chars` scalar values, trimming any
///   trailing space immediately before appending `'…'`.
pub(super) fn sanitize_wifi_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is skipped without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace *before* checking is_control(), because Rust
        // classifies '\r', '\n', and '\t' as control characters.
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

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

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
pub(super) enum WifiErrorKind {
    Disconnect,
    OpenConnect,
    PskConnect,
}

/// Format a localized Wi-Fi error string with Bidi/control sanitization applied to backend output.
pub(super) fn format_wifi_error(err: &str, kind: WifiErrorKind, locale: UiLocale) -> String {
    let safe_err = sanitize_wifi_display_text(err, WIFI_ERROR_MAX_CHARS);
    match (kind, locale) {
        (WifiErrorKind::Disconnect, UiLocale::ZhCn) => format!("断开无线网络失败：{safe_err}"),
        (WifiErrorKind::Disconnect, UiLocale::EnUs) => {
            format!("Failed disconnecting Wi-Fi: {safe_err}")
        }
        (WifiErrorKind::OpenConnect, UiLocale::ZhCn) => format!("连接失败：{safe_err}"),
        (WifiErrorKind::OpenConnect, UiLocale::EnUs) => format!("Connection failed: {safe_err}"),
        (WifiErrorKind::PskConnect, UiLocale::ZhCn) => format!("无线认证失败：{safe_err}"),
        (WifiErrorKind::PskConnect, UiLocale::EnUs) => {
            format!("Authentication failed: {safe_err}")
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
            format!("Showing strongest {MAX_VISIBLE_APS} networks (+{extra} more out of range/weaker).")
        }
    }
}
