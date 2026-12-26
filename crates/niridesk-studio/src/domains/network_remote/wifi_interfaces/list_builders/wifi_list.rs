//! Wi-Fi access point card list builder for `network_remote::wifi_interfaces::list_builders`.
//!
//! - **Owns**: Rebuilding the inline list of visible Wi-Fi networks (signal icon/band badge,
//!   security badge, action button, expandable PSK entry, and overflow caption).
//! - **Does NOT own**: Per-row async click handler logic (`wifi_row_actions.rs`) or active network
//!   interface rows (`interface_list.rs`).
//! - **Safety**: Sanitizes untrusted SSIDs via [`format_wifi_ssid_display`], tags only real SSIDs
//!   with `.nd-user-content`, keeps `read_only_mode` controls insensitive with localized tooltips,
//!   and passes raw `ap.ssid` only to D-Bus connect actions.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WifiAccessPoint, WifiSecurity};

use super::helpers::{
    MAX_VISIBLE_APS, format_wifi_overflow_caption, format_wifi_ssid_display, wifi_band_label,
    wifi_signal_icon_name,
};
use super::wifi_row_actions::{WifiRowContext, wire_wifi_row_actions};
use crate::domains::network_remote::NetSyncHooks;
use crate::domains::network_remote::wifi_interfaces::helpers::{
    NetUiRendererWeakSlot, clear_list_after, security_badge_str,
};
use crate::domains::{DomainCoordinator, configure_ellipsize, set_pointer};
use crate::runtime::StudioRuntime;

// Single internal call site (`wifi_card::weak_widgets`); passes 8 distinct list/runtime/hook handles directly.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::network_remote::wifi_interfaces) fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    net_slot: &NetUiRendererWeakSlot,
    hooks: &NetSyncHooks,
    locale: UiLocale,
) {
    clear_list_after(container, 2);
    if aps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前无可见 Wi-Fi 热点（正使用有线网络或无线开关已关闭）。",
            "No visible Wi-Fi networks (wired Ethernet active or Wi-Fi radio off).",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_hexpand(true);
        lbl.set_tooltip_text(Some(&lbl.text()));
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for ap in aps.iter().take(MAX_VISIBLE_APS) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-row");
        if ap.active {
            card.add_css_class("selected");
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let sig_icon = gtk4::Image::from_icon_name(wifi_signal_icon_name(ap.signal_percent));
        sig_icon.set_pixel_size(16);
        sig_icon.add_css_class("nd-nav-icon");

        // Sanitize Bidi/control chars for display while preserving real Wi-Fi SSIDs with
        // `.nd-user-content` so strict single-language auditing permits real network names.
        let (ssid_disp, is_real_ssid) = format_wifi_ssid_display(&ap.ssid, locale);
        let ssid_lbl = gtk4::Label::new(Some(&ssid_disp));
        ssid_lbl.add_css_class("nd-row-title");
        if is_real_ssid {
            ssid_lbl.add_css_class("nd-user-content");
        }
        ssid_lbl.set_halign(gtk4::Align::Start);
        ssid_lbl.set_hexpand(true);
        configure_ellipsize(&ssid_lbl, 36);

        let band = wifi_band_label(ap.frequency_mhz);
        let sig_badge = gtk4::Label::new(Some(&format!("{}% · {band}", ap.signal_percent)));
        sig_badge.add_css_class("nd-badge");
        sig_badge.add_css_class("nd-tabular");

        let sec_badge = gtk4::Label::new(Some(security_badge_str(ap.security, locale)));
        sec_badge.add_css_class("nd-badge");

        let action_btn = gtk4::Button::with_label(if ap.active {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if ap.active {
            action_btn.add_css_class("nd-action-danger");
        } else {
            action_btn.add_css_class("nd-pill-btn");
        }
        if rt.read_only_mode {
            action_btn.set_sensitive(false);
            action_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&action_btn);

        row.append(&sig_icon);
        row.append(&ssid_lbl);
        row.append(&sig_badge);
        row.append(&sec_badge);
        row.append(&action_btn);
        card.append(&row);

        let pass_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let pass_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let pass_entry = gtk4::PasswordEntry::builder()
            .placeholder_text(tr(
                locale,
                "输入 Wi-Fi 密码（已保存网络可留空直接确认）…",
                "Enter Wi-Fi passphrase (leave blank if already saved)...",
            ))
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        pass_entry.update_property(&[gtk4::accessible::Property::Label(tr(
            locale,
            "Wi-Fi 连接密码",
            "Wi-Fi passphrase",
        ))]);
        let confirm_conn_btn = gtk4::Button::with_label(tr(locale, "确认连接", "Connect Now"));
        confirm_conn_btn.add_css_class("nd-action-primary");
        if rt.read_only_mode {
            confirm_conn_btn.set_sensitive(false);
            confirm_conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&confirm_conn_btn);
        {
            let btn_enter_w = confirm_conn_btn.downgrade();
            pass_entry.connect_activate(move |_| {
                if let Some(btn_enter) = btn_enter_w.upgrade()
                    && btn_enter.is_sensitive()
                {
                    btn_enter.emit_clicked();
                }
            });
        }
        pass_row.append(&pass_entry);
        pass_row.append(&confirm_conn_btn);
        pass_revealer.set_child(Some(&pass_row));
        card.append(&pass_revealer);

        wire_wifi_row_actions(WifiRowContext {
            action_btn: &action_btn,
            confirm_conn_btn: &confirm_conn_btn,
            pass_revealer: &pass_revealer,
            pass_entry: &pass_entry,
            feedback_lbl,
            rt,
            coord,
            net_slot,
            hooks,
            is_active: ap.active,
            is_open: ap.security == WifiSecurity::Open,
            ssid_raw: &ap.ssid,
            ssid_title: &ssid_disp,
            locale,
        });

        container.append(&card);
    }

    if aps.len() > MAX_VISIBLE_APS {
        let extra = aps.len() - MAX_VISIBLE_APS;
        let more_lbl = gtk4::Label::new(Some(&format_wifi_overflow_caption(extra, locale)));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}
