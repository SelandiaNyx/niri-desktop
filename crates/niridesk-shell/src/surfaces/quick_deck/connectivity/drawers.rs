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
use niridesk_sys::text_sanitize::sanitize_single_line;
use niridesk_sys::{BluetoothDeviceInfo, NetworkStatus};

use super::ConnectivitySection;
use crate::state::{ShellModel, UiEvent, WifiCache, wifi_review_label};
use crate::surfaces::clear_box_children;
use crate::surfaces::quick_deck::{
    make_ellipsized_list_row, send_open_studio_card, set_accessible_tooltip, set_active_class,
};

pub(super) fn sanitize_device_display_name(raw: &str) -> String {
    sanitize_single_line(raw, usize::MAX)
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
    lbl.set_wrap(true);
    lbl.set_max_width_chars(35);
    lbl.set_xalign(0.0);
    lbl.set_halign(gtk4::Align::Start);
    list_box.append(&lbl);
}

impl ConnectivitySection {
    pub(super) fn sync_wifi_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let wifi_on = model
            .network_status
            .as_ref()
            .is_some_and(|s| s.wifi_enabled && s.wifi_hardware_enabled)
            && model.wifi_cache != WifiCache::NoAdapter;
        set_active_class(&self.wifi_card, wifi_on);
        let has_ssid = model.network_status.as_ref().is_some_and(|s| {
            s.wifi_enabled
                && s.connected
                && s.active_ssid
                    .as_deref()
                    .is_some_and(|ssid| !sanitize_device_display_name(ssid).is_empty())
        });
        set_user_content_class(&self.wifi_subtitle, has_ssid);
        let wifi_sub = if model.wifi_cache == WifiCache::NoAdapter {
            tr(loc, "未检测到网卡", "No Wi-Fi adapter").into()
        } else if model.wifi_cache == WifiCache::Unavailable {
            tr(loc, "服务不可用", "Service unavailable").into()
        } else {
            format_wifi_tile_subtitle(model.network_status.as_ref(), loc)
        };
        self.wifi_subtitle.set_text(&wifi_sub);

        let wifi_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            wifi_on.hash(&mut h);
            model
                .network_status
                .as_ref()
                .map(|s| s.wifi_hardware_enabled)
                .hash(&mut h);
            model.wifi_scanning.hash(&mut h);
            model.wifi_cache.hash(&mut h);
            model.wifi_scan_failed.hash(&mut h);
            model.wifi_scan_revision().hash(&mut h);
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

        // A passive catalog is not proof that a fresh scan completed.
        // Report incomplete results and outages independently from radio state.
        let caption = match model.wifi_cache {
            WifiCache::Unavailable => tr(loc, "网络服务不可用", "Network service unavailable"),
            WifiCache::NoAdapter => tr(loc, "未检测到无线网卡", "No Wi-Fi adapter detected"),
            _ if model.wifi_scanning => tr(loc, "正在扫描…", "Scanning…"),
            WifiCache::Pending | WifiCache::StatusOnly => {
                tr(loc, "正在读取缓存…", "Reading cached networks…")
            }
            _ if model
                .network_status
                .as_ref()
                .is_some_and(|s| !s.wifi_hardware_enabled) =>
            {
                tr(loc, "无线硬件已锁定", "Wi-Fi is hardware blocked")
            }
            _ if !wifi_on => tr(loc, "无线网络已关闭", "Wi-Fi is off"),
            _ if model.wifi_scan_failed => tr(
                loc,
                "扫描未确认，仅显示缓存",
                "Scan unverified. Showing cached networks.",
            ),
            WifiCache::Read { partial: true, .. } => tr(
                loc,
                "仅显示部分缓存",
                "Only part of the cache is available.",
            ),
            _ if model.wifi_aps.is_empty() => tr(loc, "缓存中没有热点", "No cached networks"),
            _ => tr(
                loc,
                "缓存的热点 · 在设置中选择",
                "Cached networks · Choose in Studio",
            ),
        };
        append_drawer_caption(&self.wifi_list_box, caption);
        if matches!(model.wifi_cache, WifiCache::Read { .. }) && wifi_on && !model.wifi_scanning {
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
                if let Some(label) = b.child() {
                    label.add_css_class("nd-user-content");
                }
                set_active_class(&b, ap.active);
                set_accessible_tooltip(&b, &wifi_review_label(loc, &ap.ssid));
                let tx = self.ui_tx.clone();
                // Duplicate SSIDs do not identify a device, hotspot or
                // saved profile. Only Studio may bind a reviewed target.
                b.connect_clicked(move |_| {
                    send_open_studio_card(&tx, StudioTab::NetworkRemote, "net-wifi");
                });
                self.wifi_list_box.append(&b);
            }
        }

        let scan = gtk4::Button::with_label(tr(loc, "扫描附近热点", "Scan nearby networks"));
        scan.add_css_class("nd-menu-row");
        scan.set_cursor_from_name(Some("pointer"));
        let revision = model.wifi_scan_revision();
        scan.set_sensitive(revision.is_some());
        set_accessible_tooltip(
            &scan,
            if revision.is_some() {
                tr(
                    loc,
                    "使用无线网卡扫描附近热点",
                    "Ask Wi-Fi adapters to scan nearby networks",
                )
            } else if model.wifi_scanning {
                tr(loc, "正在扫描…", "Scanning…")
            } else {
                tr(
                    loc,
                    "暂时无法扫描，请在设置中查看网卡状态",
                    "Scanning unavailable. Check adapters in Studio.",
                )
            },
        );
        let tx = self.ui_tx.clone();
        scan.connect_clicked(move |_| {
            if let Some(revision) = revision {
                let _ = tx.send(UiEvent::RefreshWifiScan(revision));
            }
        });
        self.wifi_list_box.append(&scan);
    }

    pub(super) fn sync_bluetooth_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let snapshot = &model.bluetooth;
        let power = snapshot.powered();
        let bt_on = power == Some(true);
        set_active_class(&self.bt_card, bt_on);
        let has_connected_dev = bt_on
            && model
                .bluetooth
                .devices
                .iter()
                .find(|d| d.connected)
                .is_some_and(|d| !sanitize_device_display_name(&d.name).is_empty());
        set_user_content_class(&self.bt_subtitle, has_connected_dev);
        let bt_sub = match power {
            Some(on) => format_bluetooth_tile_subtitle(on, &snapshot.devices, loc),
            None if snapshot.incomplete => tr(loc, "状态不完整", "Partial status").into(),
            None => tr(loc, "暂不可用", "Unavailable").into(),
        };
        self.bt_subtitle.set_text(&bt_sub);

        let bt_sig = {
            let mut h = DefaultHasher::new();
            loc.as_code().hash(&mut h);
            power.hash(&mut h);
            snapshot.incomplete.hash(&mut h);
            for adapter in &snapshot.adapters {
                adapter.object_path.hash(&mut h);
                adapter.address.hash(&mut h);
            }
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

        if snapshot.incomplete || snapshot.devices.is_empty() {
            let caption = match power {
                Some(true) => tr(loc, "无已配对蓝牙外设", "No paired Bluetooth devices"),
                Some(false) => tr(loc, "蓝牙适配器已关闭", "Bluetooth is turned off"),
                None if snapshot.incomplete => tr(
                    loc,
                    "部分设备的状态不可用",
                    "Some device details are unavailable",
                ),
                None => tr(loc, "未检测到可用适配器", "No adapter available"),
            };
            append_drawer_caption(&self.bt_list_box, caption);
        }
        let manage = tr(loc, "在设置中管理蓝牙设备", "Manage Bluetooth in Studio");
        for dev in snapshot.devices.iter().take(6) {
            let mut row_text = format_bluetooth_device_row(dev, loc);
            // A peer can be visible from more than one radio. Show its
            // controller in the drawer, but never forward a cached path.
            if snapshot.adapters.len() > 1
                && let Some((path, _)) = dev.object_path.rsplit_once('/')
                && let Some(adapter) = snapshot.adapters.iter().find(|a| a.object_path == path)
            {
                row_text.push_str(" · ");
                row_text.push_str(&sanitize_device_display_name(&adapter.address));
            }
            let row = make_ellipsized_list_row(&row_text);
            row.add_css_class("nd-user-content");
            if let Some(label) = row.child() {
                label.add_css_class("nd-user-content");
            }
            set_active_class(&row, dev.connected);
            set_accessible_tooltip(&row, manage);
            let tx = self.ui_tx.clone();
            row.connect_clicked(move |_| {
                send_open_studio_card(&tx, StudioTab::NetworkRemote, "net-bluetooth");
            });
            self.bt_list_box.append(&row);
        }
        let jump = make_ellipsized_list_row(manage);
        let tx = self.ui_tx.clone();
        jump.connect_clicked(move |_| {
            send_open_studio_card(&tx, StudioTab::NetworkRemote, "net-bluetooth");
        });
        self.bt_list_box.append(&jump);
    }
}

pub(in crate::surfaces::quick_deck) fn format_wifi_tile_subtitle(
    status: Option<&NetworkStatus>,
    loc: UiLocale,
) -> String {
    match status {
        Some(st) if !st.wifi_enabled => tr(loc, "无线已关闭", "Wi-Fi Off").to_string(),
        Some(st) if !st.connected => tr(loc, "未连接", "Disconnected").to_string(),
        Some(st) => st
            .active_ssid
            .as_deref()
            .map(sanitize_device_display_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if st.primary_connection_type.contains("ethernet") {
                    tr(loc, "有线网络在线", "Wired Connected").into()
                } else {
                    tr(loc, "已连接", "Connected").into()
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
    if !powered {
        return tr(loc, "已关闭", "Off").to_string();
    }
    if let Some(dev) = devices.iter().find(|d| d.connected) {
        let name = sanitize_device_display_name(&dev.name);
        let label = if name.is_empty() {
            tr(loc, "已连接", "Connected")
        } else {
            &name
        };
        match dev.battery_percent {
            Some(bat) => format!("{label} · {}%", bat.min(100)),
            None => label.to_string(),
        }
    } else {
        tr(loc, "已开启 · 未连接", "On · Idle").to_string()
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
    format!(
        "{}{}{}",
        if dev.connected { "● " } else { "○ " },
        name,
        bat_suffix
    )
}
