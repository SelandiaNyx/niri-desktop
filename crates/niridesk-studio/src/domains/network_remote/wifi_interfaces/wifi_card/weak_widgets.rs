//! Weak Wi-Fi controls and sanitized labels. DNS uses snapshots of an
//! explicitly selected device and has its own generation and lifetime.

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::domains::{BadgeKind, set_badge_state};
use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NetworkStatus;

const MAX_NM_DISPLAY_CHARS: usize = 64;
const MAX_NM_ERROR_CHARS: usize = 200;

/// Strip control and Unicode Bidi/invisible format chars, collapse whitespace runs (checking
/// `ch.is_whitespace()` before `ch.is_control()` so `\r`, `\n`, `\t`, VT, FF, and NEL also collapse
/// to a single space), and cap length for display without appending an ellipsis. Never use on raw
/// identifiers passed back to NetworkManager D-Bus APIs.
fn sanitize_nm_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        // Check is_whitespace() BEFORE is_control() because Rust classifies CR, LF, TAB, VT, FF,
        // and NEL as control characters.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(ch) || ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn sanitize_nm_display_name(raw: &str) -> String {
    sanitize_nm_text(raw, MAX_NM_DISPLAY_CHARS)
}

pub(in crate::domains::network_remote::wifi_interfaces) fn sanitize_nm_error_text(
    raw: &str,
) -> String {
    sanitize_nm_text(raw, MAX_NM_ERROR_CHARS)
}

pub(super) fn format_wifi_hardware_subtitle(
    hw_enabled: bool,
    ap_count: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!(
            "无线硬件：{} · 可见热点：{} 个",
            if hw_enabled {
                "已就绪"
            } else {
                "硬件锁定"
            },
            ap_count
        ),
        UiLocale::EnUs => format!(
            "Wi-Fi Hardware: {} · Visible Networks: {}",
            if hw_enabled { "Ready" } else { "Blocked" },
            ap_count
        ),
    }
}

#[derive(Clone)]
pub(in crate::domains::network_remote::wifi_interfaces) struct WeakWifiWidgets {
    pub hero_badge: glib::WeakRef<gtk4::Label>,
    pub net_primary_lbl: glib::WeakRef<gtk4::Label>,
    pub net_sub_lbl: glib::WeakRef<gtk4::Label>,
    pub vpn_badge: glib::WeakRef<gtk4::Label>,
    pub wifi_switch: glib::WeakRef<gtk4::Switch>,
    pub disconnect_btn: glib::WeakRef<gtk4::Button>,
    pub conn_list: glib::WeakRef<gtk4::Box>,
    pub feedback_lbl: glib::WeakRef<gtk4::Label>,
    pub scan: glib::WeakRef<gtk4::Button>,
    pub refresh: glib::WeakRef<gtk4::Button>,
    pub undo: glib::WeakRef<gtk4::Button>,
}

impl WeakWifiWidgets {
    pub fn mapped(&self) -> bool {
        self.refresh.upgrade().is_some_and(|w| w.is_mapped())
    }
    pub fn lock(&self, locked: bool) {
        if let Some(list) = self.conn_list.upgrade() {
            list.set_sensitive(!locked);
        }
        if let Some(btn) = self.refresh.upgrade() {
            btn.set_sensitive(!locked);
        }
        if locked && let Some(btn) = self.undo.upgrade() {
            btn.set_sensitive(false);
        }
    }

    pub fn status(&self, st: Option<&NetworkStatus>, count: Option<usize>, loc: UiLocale) {
        let (Some(hero), Some(primary), Some(secondary), Some(vpn)) = (
            self.hero_badge.upgrade(),
            self.net_primary_lbl.upgrade(),
            self.net_sub_lbl.upgrade(),
            self.vpn_badge.upgrade(),
        ) else {
            return;
        };
        primary.remove_css_class("nd-user-content");
        let Some(st) = st else {
            set_badge_state(
                &hero,
                BadgeKind::Warn,
                tr(loc, "网络状态未知", "Network state unknown"),
            );
            set_badge_state(
                &vpn,
                BadgeKind::Warn,
                tr(loc, "隧道状态未知", "Tunnel state unknown"),
            );
            primary.set_text(tr(loc, "未能读取网络状态", "Network state unavailable"));
            secondary.set_text(tr(loc, "可刷新重试", "Refresh to try again"));
            return;
        };
        let (kind, label) = if st.connected {
            (BadgeKind::Ok, tr(loc, "网络已连接", "Network connected"))
        } else if matches!(st.nm_state, 30 | 40) {
            (
                BadgeKind::Warn,
                tr(loc, "连接正在切换", "Connection changing"),
            )
        } else {
            (BadgeKind::Neutral, tr(loc, "未连接网络", "Disconnected"))
        };
        set_badge_state(&hero, kind, label);
        if let Some(name) = st.active_ssid.as_deref() {
            primary.add_css_class("nd-user-content");
            primary.set_text(&sanitize_nm_display_name(name));
        } else {
            primary.set_text(label);
        }
        if let Some(count) = count {
            secondary.set_text(&format_wifi_hardware_subtitle(
                st.wifi_hardware_enabled,
                count,
                loc,
            ));
        } else {
            secondary.set_text(tr(
                loc,
                "热点列表尚未核实",
                "Access point list not verified",
            ));
        }
        if st.vpn_active {
            set_badge_state(&vpn, BadgeKind::Ok, tr(loc, "隧道已启用", "Tunnel active"));
        } else {
            set_badge_state(
                &vpn,
                BadgeKind::Neutral,
                tr(loc, "未确认有活动隧道", "No confirmed tunnel"),
            );
        }
    }
}
