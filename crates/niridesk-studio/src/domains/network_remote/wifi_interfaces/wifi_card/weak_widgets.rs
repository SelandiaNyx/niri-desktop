//! Weak Wi-Fi controls and sanitized labels. DNS uses snapshots of an
//! explicitly selected device and has its own generation and lifetime.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NetworkStatus,WifiAccessPoint};

use super::super::super::NetSyncHooks;
use super::super::helpers::NetUiRendererWeakSlot;
use super::super::list_builders::rebuild_wifi_list;
use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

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
            if hw_enabled { "已就绪" } else { "硬件锁定" },
            ap_count
        ),
        UiLocale::EnUs => format!(
            "Wi-Fi Hardware: {} · Visible Networks: {}",
            if hw_enabled { "Ready" } else { "Blocked" },
            ap_count
        ),
    }
}

pub(super) struct WeakWifiWidgets {
    pub(super) hero_badge: glib::WeakRef<gtk4::Label>,
    pub(super) net_primary_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) net_sub_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) vpn_badge: glib::WeakRef<gtk4::Label>,
    pub(super) wifi_switch: glib::WeakRef<gtk4::Switch>,
    pub(super) disconnect_btn: glib::WeakRef<gtk4::Button>,
    pub(super) conn_list: glib::WeakRef<gtk4::Box>,
    pub(super) feedback_lbl: glib::WeakRef<gtk4::Label>,
}

// Single internal call site (`wifi_card::mod`); passes 9 distinct widget/status/runtime/hook handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_net_state(
    w: &WeakWifiWidgets,
    status_opt: Option<&NetworkStatus>,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    suppress_nm: &Rc<Cell<bool>>,
    net_slot_w: &NetUiRendererWeakSlot,
    hooks: &NetSyncHooks,
    loc: UiLocale,
) {
    let (
        Some(hero_badge),
        Some(net_primary_lbl),
        Some(net_sub_lbl),
        Some(vpn_badge),
        Some(wifi_switch),
        Some(disconnect_btn),
        Some(conn_list),
        Some(feedback_lbl),
    ) = (
        w.hero_badge.upgrade(),
        w.net_primary_lbl.upgrade(),
        w.net_sub_lbl.upgrade(),
        w.vpn_badge.upgrade(),
        w.wifi_switch.upgrade(),
        w.disconnect_btn.upgrade(),
        w.conn_list.upgrade(),
        w.feedback_lbl.upgrade(),
    )
    else {
        return;
    };

    if let Some(st) = status_opt {
        suppress_nm.set(true);
        wifi_switch.set_sensitive(!rt.read_only_mode);
        wifi_switch.set_active(st.wifi_enabled);
        wifi_switch.set_state(st.wifi_enabled);
        suppress_nm.set(false);
        disconnect_btn.set_sensitive(!rt.read_only_mode && st.connected && st.wifi_enabled);

        if st.connected {
            net_primary_lbl.set_text(tr(loc, "主干互联网连接正常", "Internet Connection Active"));
            set_badge_state(
                &hero_badge,
                BadgeKind::Ok,
                tr(loc, "网络已连通", "Connected"),
            );
        } else {
            net_primary_lbl.set_text(tr(loc, "当前未连接网络", "Network Disconnected"));
            set_badge_state(&hero_badge, BadgeKind::Warn, tr(loc, "离线", "Offline"));
        }

        net_sub_lbl.set_text(&format_wifi_hardware_subtitle(
            st.wifi_hardware_enabled,
            aps.len(),
            loc,
        ));

        if st.vpn_active {
            set_badge_state(
                &vpn_badge,
                BadgeKind::Ok,
                tr(loc, "VPN：已连接", "VPN: Active"),
            );
        } else {
            set_badge_state(
                &vpn_badge,
                BadgeKind::Neutral,
                tr(loc, "VPN：待命", "VPN: Standby"),
            );
        }
    } else {
        suppress_nm.set(true);
        wifi_switch.set_active(false);
        wifi_switch.set_state(false);
        wifi_switch.set_sensitive(false);
        suppress_nm.set(false);
        disconnect_btn.set_sensitive(false);
        set_badge_state(
            &hero_badge,
            BadgeKind::Warn,
            tr(loc, "网络服务未连接", "NetworkManager Unavailable"),
        );
        net_primary_lbl.set_text(tr(
            loc,
            "未检测到 NetworkManager 服务",
            "NetworkManager Unavailable",
        ));
        net_sub_lbl.set_text(tr(
            loc,
            "未连接到系统 NetworkManager D-Bus 服务，无法管理在线网络。",
            "Not connected to NetworkManager system bus.",
        ));
    }

    rebuild_wifi_list(
        &conn_list,
        aps,
        rt,
        &feedback_lbl,
        coord,
        net_slot_w,
        hooks,
        loc,
    );
}
