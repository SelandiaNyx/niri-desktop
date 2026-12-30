//! Connectivity & Wireless Peripheral Batteries Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Bento Row 0 Wi-Fi review tile + inline access point cache and explicit scan (`drawers.rs`).
//! - Bento Row 0 Bluetooth power tile + inline paired device connect/disconnect drawer (`drawers.rs`).
//! - Glanceable Wireless Peripheral Batteries card (`wireless_batteries.rs`) displaying UPower,
//!   kernel HID, BlueZ, and Razer `hidraw` peripheral battery levels with udev quick-fix CTA.
//! - One-click deep-jump buttons routing directly into Studio's `NetworkRemote` (`"net-wifi"`,
//!   `"net-bluetooth"`) and `PerformanceGaming` (`"perf-wireless-battery"`) cards.
//!
//! ## What This Module Does NOT Own
//! - NetworkManager / BlueZ D-Bus mutations or hidraw battery probing (`niridesk-sys` / `backend/`).
//!
//! ## Fault-isolation & UI safety invariants
//! - Change-detection signatures use `Cell<Option<u64>>` so hash `0` never aliases an empty slot.
//! - Untrusted SSID / peripheral names are sanitized against control and Unicode Bidi chars and
//!   marked `.nd-user-content` without tagging localized chrome labels.

mod drawers;
mod wireless_batteries;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wifi_tests;

use std::cell::Cell;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::StudioTab;
use tokio::sync::mpsc::UnboundedSender;

use super::{
    apply_expander_pair, build_studio_jump_button, send_open_studio_card, set_accessible_tooltip,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::resolve_first_available_icon;

#[cfg(test)]
pub(super) use drawers::{
    format_bluetooth_device_row, format_bluetooth_tile_subtitle, format_wifi_tile_subtitle,
};
#[cfg(test)]
pub(super) use wireless_batteries::compute_wireless_batteries_signature;

/// Wi-Fi, Bluetooth, and Wireless Peripheral Battery controls & inline drawers.
pub(super) struct ConnectivitySection {
    pub wifi_card: gtk4::Box,
    pub wifi_toggle_btn: gtk4::Button,
    wifi_title: gtk4::Label,
    wifi_subtitle: gtk4::Label,
    pub wifi_expand_btn: gtk4::Button,
    pub wifi_studio_btn: gtk4::Button,
    pub wifi_revealer: gtk4::Revealer,
    wifi_list_box: gtk4::Box,
    pub bt_card: gtk4::Box,
    pub bt_toggle_btn: gtk4::Button,
    bt_title: gtk4::Label,
    bt_subtitle: gtk4::Label,
    pub bt_expand_btn: gtk4::Button,
    pub bt_studio_btn: gtk4::Button,
    pub bt_revealer: gtk4::Revealer,
    bt_list_box: gtk4::Box,
    pub wireless_card: gtk4::Box,
    pub wireless_title: gtk4::Label,
    pub wireless_refresh_btn: gtk4::Button,
    pub wireless_manage_btn: gtk4::Button,
    pub wireless_list_box: gtk4::Box,
    wifi_sig: Cell<Option<u64>>,
    bt_sig: Cell<Option<u64>>,
    wireless_sig: Cell<Option<u64>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl ConnectivitySection {
    pub(super) fn build(
        model: &ShellModel,
        bento_grid: &gtk4::Grid,
        sub_gap: i32,
        jump_icon: &str,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let rev_dur = if model.theme.reduced_motion { 0 } else { 150 };

        // Tile (0,0): Wi-Fi & Tile (1,0): Bluetooth via shared bento connectivity tile helper
        let wifi = build_connectivity_tile(
            tr(loc, "无线网络", "Wi-Fi"),
            rev_dur,
            jump_icon,
            "net-wifi",
            None,
            &ui_tx,
        );
        bento_grid.attach(&wifi.card, 0, 0, 1, 1);

        let bt = build_connectivity_tile(
            tr(loc, "蓝牙设备", "Bluetooth"),
            rev_dur,
            jump_icon,
            "net-bluetooth",
            Some(UiEvent::ToggleBluetoothPower),
            &ui_tx,
        );
        bento_grid.attach(&bt.card, 1, 0, 1, 1);

        // Glanceable Wireless Peripheral Batteries Card (auto-visible when non-empty)
        let wireless_card = gtk4::Box::new(gtk4::Orientation::Vertical, sub_gap);
        wireless_card.add_css_class("nd-bento-card");
        wireless_card.set_visible(false);

        let wireless_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let wireless_title = gtk4::Label::new(Some(tr(
            loc,
            "无线外设电量",
            "Wireless Batteries",
        )));
        wireless_title.set_halign(gtk4::Align::Start);
        wireless_title.set_xalign(0.0);
        wireless_title.set_hexpand(true);

        let wireless_refresh_btn = gtk4::Button::from_icon_name(resolve_first_available_icon(&[
            "view-refresh-symbolic",
            "system-reboot-symbolic",
        ]));
        wireless_refresh_btn.add_css_class("nd-icon-btn");
        wireless_refresh_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            wireless_refresh_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::RefreshWirelessBatteries);
            });
        }

        let wireless_manage_btn = gtk4::Button::with_label(tr(loc, "管理", "Manage"));
        wireless_manage_btn.add_css_class("nd-chip");
        wireless_manage_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            wireless_manage_btn.connect_clicked(move |_| {
                send_open_studio_card(&tx, StudioTab::PerformanceGaming, "perf-wireless-battery");
            });
        }

        wireless_hdr_row.append(&wireless_title);
        wireless_hdr_row.append(&wireless_refresh_btn);
        wireless_hdr_row.append(&wireless_manage_btn);
        wireless_card.append(&wireless_hdr_row);

        let wireless_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        wireless_card.append(&wireless_list_box);

        Self {
            wifi_card: wifi.card,
            wifi_toggle_btn: wifi.toggle_btn,
            wifi_title: wifi.title,
            wifi_subtitle: wifi.subtitle,
            wifi_expand_btn: wifi.expand_btn,
            wifi_studio_btn: wifi.studio_btn,
            wifi_revealer: wifi.revealer,
            wifi_list_box: wifi.list_box,
            bt_card: bt.card,
            bt_toggle_btn: bt.toggle_btn,
            bt_title: bt.title,
            bt_subtitle: bt.subtitle,
            bt_expand_btn: bt.expand_btn,
            bt_studio_btn: bt.studio_btn,
            bt_revealer: bt.revealer,
            bt_list_box: bt.list_box,
            wireless_card,
            wireless_title,
            wireless_refresh_btn,
            wireless_manage_btn,
            wireless_list_box,
            wifi_sig: Cell::new(None),
            bt_sig: Cell::new(None),
            wireless_sig: Cell::new(None),
            ui_tx,
        }
    }

    pub(super) fn set_spacing(&self, sub_gap: i32) {
        self.wireless_card.set_spacing(sub_gap);
    }

    pub(super) fn set_reduced_motion(&self, reduced_motion: bool) {
        let rev_dur = if reduced_motion { 0 } else { 150 };
        self.wifi_revealer.set_transition_duration(rev_dur);
        self.bt_revealer.set_transition_duration(rev_dur);
    }

    pub(super) fn set_wifi_expanded(&self, open: bool) {
        apply_expander_pair(&self.wifi_revealer, &self.wifi_expand_btn, open);
    }

    pub(super) fn set_bt_expanded(&self, open: bool) {
        apply_expander_pair(&self.bt_revealer, &self.bt_expand_btn, open);
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.set_reduced_motion(model.theme.reduced_motion);

        self.wifi_title.set_text(tr(loc, "无线网络", "Wi-Fi"));
        set_accessible_tooltip(
            &self.wifi_toggle_btn,
            tr(loc, "在设置中管理无线网络", "Manage Wi-Fi in Studio"),
        );
        set_accessible_tooltip(
            &self.wifi_expand_btn,
            tr(
                loc,
                "展开或收起无线热点缓存",
                "Expand or collapse cached Wi-Fi networks",
            ),
        );
        set_accessible_tooltip(
            &self.wifi_studio_btn,
            tr(
                loc,
                "前往 Studio 无线网络与 DNS 设置",
                "Open Studio Wi-Fi & DNS Settings",
            ),
        );

        self.bt_title.set_text(tr(loc, "蓝牙设备", "Bluetooth"));
        set_accessible_tooltip(
            &self.bt_toggle_btn,
            tr(loc, "点击切换蓝牙开关", "Click to toggle Bluetooth"),
        );
        set_accessible_tooltip(
            &self.bt_expand_btn,
            tr(
                loc,
                "展开或收起已配对蓝牙外设列表",
                "Expand or collapse paired Bluetooth devices",
            ),
        );
        set_accessible_tooltip(
            &self.bt_studio_btn,
            tr(
                loc,
                "前往 Studio 蓝牙配对与设备管理",
                "Open Studio Bluetooth Devices",
            ),
        );

        self.wireless_title
            .set_text(tr(loc, "无线外设电量", "Wireless Batteries"));
        set_accessible_tooltip(
            &self.wireless_refresh_btn,
            tr(loc, "刷新无线外设电量", "Refresh Wireless Batteries"),
        );
        self.wireless_manage_btn
            .set_label(tr(loc, "管理", "Manage"));
        set_accessible_tooltip(
            &self.wireless_manage_btn,
            tr(
                loc,
                "前往 Studio 外设与电源管理",
                "Open Studio Peripherals & Power",
            ),
        );

        self.sync_wifi_drawer(model, loc);
        self.sync_bluetooth_drawer(model, loc);
        self.sync_wireless_batteries(model, loc);
    }
}

struct ConnectivityTileWidgets {
    card: gtk4::Box,
    toggle_btn: gtk4::Button,
    title: gtk4::Label,
    subtitle: gtk4::Label,
    expand_btn: gtk4::Button,
    studio_btn: gtk4::Button,
    revealer: gtk4::Revealer,
    list_box: gtk4::Box,
}

fn build_connectivity_tile(
    title_text: &str,
    rev_dur: u32,
    jump_icon: &str,
    studio_card_id: &'static str,
    toggle_event: Option<UiEvent>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> ConnectivityTileWidgets {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    card.add_css_class("nd-bento-card");
    let toggle_btn = gtk4::Button::new();
    toggle_btn.add_css_class("nd-icon-btn");
    toggle_btn.set_hexpand(true);
    toggle_btn.set_cursor_from_name(Some("pointer"));
    let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    let title = gtk4::Label::new(Some(title_text));
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let subtitle = gtk4::Label::new(None);
    subtitle.add_css_class("nd-caption");
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.set_ellipsize(pango::EllipsizeMode::End);
    txt_col.append(&title);
    txt_col.append(&subtitle);
    toggle_btn.set_child(Some(&txt_col));
    {
        let tx = ui_tx.clone();
        toggle_btn.connect_clicked(move |_| {
            if let Some(event) = &toggle_event {
                let _ = tx.send(event.clone());
            } else {
                send_open_studio_card(&tx, StudioTab::NetworkRemote, studio_card_id);
            }
        });
    }

    let expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
    expand_btn.add_css_class("nd-icon-btn");
    expand_btn.set_valign(gtk4::Align::Center);
    expand_btn.set_cursor_from_name(Some("pointer"));

    let studio_btn =
        build_studio_jump_button(jump_icon, StudioTab::NetworkRemote, studio_card_id, ui_tx);

    let revealer = gtk4::Revealer::new();
    revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(rev_dur);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    list_box.add_css_class("nd-bento-card");
    revealer.set_child(Some(&list_box));

    card.append(&toggle_btn);
    card.append(&expand_btn);
    card.append(&studio_btn);
    ConnectivityTileWidgets {
        card,
        toggle_btn,
        title,
        subtitle,
        expand_btn,
        studio_btn,
        revealer,
        list_box,
    }
}
