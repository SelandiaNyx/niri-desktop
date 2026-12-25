//! Wi-Fi & Bluetooth inline drawers, Bidi/control sanitization, and `.nd-user-content` tagging.
//!
//! - **What this file owns**: `sanitize_device_display_name`, `sync_wifi_drawer`,
//!   `sync_bluetooth_drawer`, `format_wifi_tile_subtitle`, `format_bluetooth_tile_subtitle`, and
//!   `format_bluetooth_device_row`.
//! - **Safety invariants**: Strips ASCII control chars and Unicode Bidi overrides/isolates from
//!   untrusted SSIDs and Bluetooth names; clamps signal percentages to `<= 100`; only marks dynamic
//!   user/device content widgets with `.nd-user-content`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{BluetoothDeviceInfo, NetworkStatus};

use super::ConnectivitySection;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::clear_box_children;
use crate::surfaces::quick_deck::{
    make_ellipsized_list_row, send_open_studio_card, set_accessible_tooltip, set_active_class,
};

fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

pub(super) fn sanitize_device_display_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_was_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else if !is_bidi_or_control(ch) {
            out.push(ch);
            last_was_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn set_user_content_class(widget: &impl IsA<gtk4::Widget>, is_user_content: bool) {
    if is_user_content {
        widget.as_ref().add_css_class("nd-user-content");
    } else {
        widget.as_ref().remove_css_class("nd-user-content");
    }
}

fn append_drawer_caption(list_box: &gtk4::Box, text: &str) {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    list_box.append(&lbl);
}

impl ConnectivitySection {
    pub(super) fn sync_wifi_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let wifi_on = model
            .network_status
            .as_ref()
            .is_some_and(|s| s.wifi_enabled);
        set_active_class(&self.wifi_card, wifi_on);
        let has_ssid = model.network_status.as_ref().is_some_and(|s| {
            s.wifi_enabled
                && s.active_ssid
                    .as_deref()
                    .is_some_and(|ssid| !sanitize_device_display_name(ssid).is_empty())
        });
        set_user_content_class(&self.wifi_subtitle, has_ssid);
        let wifi_sub = format_wifi_tile_subtitle(model.network_status.as_ref(), loc);
        self.wifi_subtitle.set_text(&wifi_sub);

        let wifi_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            wifi_on.hash(&mut h);
            model.wifi_scanning.hash(&mut h);
            model.wifi_aps.len().hash(&mut h);
            for ap in model.wifi_aps.iter().take(6) {
                ap.ssid.hash(&mut h);
                ap.active.hash(&mut h);
                ap.signal_percent.hash(&mut h);
            }
            h.finish()
        };
        if self.wifi_sig.get() == Some(wifi_sig) {
            return;
        }
        self.wifi_sig.set(Some(wifi_sig));
        clear_box_children(&self.wifi_list_box);

        if model.wifi_scanning {
            append_drawer_caption(&self.wifi_list_box, tr(loc, "正在扫描…", "Scanning…"));
        } else if !wifi_on {
            append_drawer_caption(
                &self.wifi_list_box,
                tr(
                    loc,
                    "无线网络已关闭，开启后自动扫描周边热点",
                    "Wi-Fi is turned off; enable it to scan networks",
                ),
            );
        } else if model.wifi_aps.is_empty() {
            append_drawer_caption(
                &self.wifi_list_box,
                tr(loc, "未发现无线热点", "No access points found"),
            );
        } else {
            for ap in model.wifi_aps.iter().take(6) {
                let clean_ssid = sanitize_device_display_name(&ap.ssid);
                let pct = ap.signal_percent.min(100);
                let row_text = format!(
                    "{}{} · {}%",
                    if ap.active { "● " } else { "" },
                    clean_ssid,
                    pct
                );
                let b = make_ellipsized_list_row(&row_text);
                b.add_css_class("nd-user-content");
                set_active_class(&b, ap.active);
                let ssid = ap.ssid.clone();
                let is_active = ap.active;
                let tx = self.ui_tx.clone();
                b.connect_clicked(move |_| {
                    if is_active {
                        let _ = tx.send(UiEvent::DisconnectWifi);
                    } else {
                        let _ = tx.send(UiEvent::ConnectWifiSsid(ssid.clone()));
                    }
                });
                self.wifi_list_box.append(&b);
            }
        }

        let rescan_btn = gtk4::Button::with_label(if model.wifi_scanning {
            tr(loc, "正在扫描…", "Scanning…")
        } else {
            tr(loc, "重新扫描", "Scan Again")
        });
        rescan_btn.add_css_class("nd-menu-row");
        rescan_btn.set_cursor_from_name(Some("pointer"));
        rescan_btn.set_sensitive(wifi_on && !model.wifi_scanning);
        set_accessible_tooltip(
            &rescan_btn,
            if !wifi_on {
                tr(
                    loc,
                    "请先开启无线网络开关再扫描热点",
                    "Turn on Wi-Fi first to scan networks",
                )
            } else if model.wifi_scanning {
                tr(loc, "正在扫描周边无线热点", "Scanning nearby Wi-Fi networks")
            } else {
                tr(loc, "重新扫描周边无线热点", "Rescan nearby Wi-Fi networks")
            },
        );
        {
            let tx = self.ui_tx.clone();
            rescan_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::RefreshWifiScan);
            });
        }
        self.wifi_list_box.append(&rescan_btn);
    }

    pub(super) fn sync_bluetooth_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let bt_on = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        set_active_class(&self.bt_card, bt_on);
        let has_connected_dev = model.bluetooth.devices.iter().any(|d| d.connected);
        set_user_content_class(&self.bt_subtitle, has_connected_dev);
        let bt_sub = format_bluetooth_tile_subtitle(bt_on, &model.bluetooth.devices, loc);
        self.bt_subtitle.set_text(&bt_sub);

        let bt_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            bt_on.hash(&mut h);
            model.bluetooth.devices.len().hash(&mut h);
            for dev in model.bluetooth.devices.iter().take(6) {
                dev.object_path.hash(&mut h);
                dev.name.hash(&mut h);
                dev.connected.hash(&mut h);
                dev.battery_percent.hash(&mut h);
            }
            h.finish()
        };
        if self.bt_sig.get() == Some(bt_sig) {
            return;
        }
        self.bt_sig.set(Some(bt_sig));
        clear_box_children(&self.bt_list_box);

        if model.bluetooth.devices.is_empty() {
            append_drawer_caption(
                &self.bt_list_box,
                if bt_on {
                    tr(loc, "无已配对蓝牙外设", "No paired Bluetooth devices")
                } else {
                    tr(loc, "蓝牙适配器已关闭", "Bluetooth is turned off")
                },
            );
            let pair_jump = make_ellipsized_list_row(tr(
                loc,
                "前往 Studio 配对与管理蓝牙设备…",
                "Open Bluetooth Pairing in Studio…",
            ));
            let tx = self.ui_tx.clone();
            pair_jump.connect_clicked(move |_| {
                send_open_studio_card(&tx, StudioTab::NetworkRemote, "net-bluetooth");
            });
            self.bt_list_box.append(&pair_jump);
        } else {
            for dev in model.bluetooth.devices.iter().take(6) {
                let row_text = format_bluetooth_device_row(dev, loc);
                let b = make_ellipsized_list_row(&row_text);
                b.add_css_class("nd-user-content");
                set_active_class(&b, dev.connected);
                let path = dev.object_path.clone();
                let next_conn = !dev.connected;
                let tx = self.ui_tx.clone();
                b.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::ToggleBluetoothDevice {
                        object_path: path.clone(),
                        connect: next_conn,
                    });
                });
                self.bt_list_box.append(&b);
            }
        }
    }
}

pub(in crate::surfaces::quick_deck) fn format_wifi_tile_subtitle(
    status: Option<&NetworkStatus>,
    loc: UiLocale,
) -> String {
    match status {
        Some(st) if !st.wifi_enabled => tr(loc, "无线已关闭", "Wi-Fi Off").to_string(),
        Some(st) => st
            .active_ssid
            .as_deref()
            .map(sanitize_device_display_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if st.connected {
                    tr(loc, "有线网络在线", "Wired Connected").into()
                } else {
                    tr(loc, "未连接", "Disconnected").into()
                }
            }),
        None => tr(loc, "正在检测…", "Detecting…").to_string(),
    }
}

pub(in crate::surfaces::quick_deck) fn format_bluetooth_tile_subtitle(
    powered: bool,
    devices: &[BluetoothDeviceInfo],
    loc: UiLocale,
) -> String {
    if let Some(dev) = devices.iter().find(|d| d.connected) {
        let name = sanitize_device_display_name(&dev.name);
        match dev.battery_percent {
            Some(bat) => format!("{name} · {}%", bat.min(100)),
            None => name,
        }
    } else if powered {
        tr(loc, "已开启 · 未连接", "On · Idle").to_string()
    } else {
        tr(loc, "已关闭", "Off").to_string()
    }
}

pub(in crate::surfaces::quick_deck) fn format_bluetooth_device_row(
    dev: &BluetoothDeviceInfo,
    loc: UiLocale,
) -> String {
    let name = sanitize_device_display_name(&dev.name);
    let bat_suffix = dev
        .battery_percent
        .map(|p| {
            let p = p.min(100);
            match loc {
                UiLocale::ZhCn => format!(" · 电量 {p}%"),
                UiLocale::EnUs => format!(" · {p}%"),
            }
        })
        .unwrap_or_default();
    format!("{}{}{}", if dev.connected { "● " } else { "○ " }, name, bat_suffix)
}
