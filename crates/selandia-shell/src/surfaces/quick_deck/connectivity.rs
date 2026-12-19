//! Connectivity & Wireless Peripheral Batteries Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Bento Row 0 Wi-Fi toggle tile + inline SSID scanner/connector drawer (`wifi_revealer`).
//! - Bento Row 0 Bluetooth power tile + inline paired device connect/disconnect drawer (`bt_revealer`).
//! - Glanceable Wireless Peripheral Batteries card (`wireless_card`) displaying UPower, kernel HID,
//!   BlueZ, and Razer `hidraw` peripheral battery levels with udev permission quick-fix CTA.
//! - One-click deep-jump buttons routing directly into Studio's `NetworkRemote` (`"net-wifi"`,
//!   `"net-bluetooth"`) and `PerformanceGaming` (`"perf-wireless-battery"`) cards.
//!
//! ## What This Module Does NOT Own
//! - NetworkManager / BlueZ D-Bus mutations or hidraw battery probing (`selandia-sys` / `backend/`).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    BluetoothDeviceInfo, NetworkStatus, WirelessBatteryDevice, WirelessChargingState,
};
use tokio::sync::mpsc::UnboundedSender;

use super::{
    apply_expander_pair, build_studio_jump_button, make_ellipsized_list_row, send_open_studio_card,
    set_accessible_tooltip, set_active_class,
};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{clear_box_children, resolve_first_available_icon};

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
    wifi_sig: Cell<u64>,
    bt_sig: Cell<u64>,
    wireless_sig: Cell<u64>,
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
            UiEvent::ToggleWifiRadio,
            &ui_tx,
        );
        bento_grid.attach(&wifi.card, 0, 0, 1, 1);

        let bt = build_connectivity_tile(
            tr(loc, "蓝牙设备", "Bluetooth"),
            rev_dur,
            jump_icon,
            "net-bluetooth",
            UiEvent::ToggleBluetoothPower,
            &ui_tx,
        );
        bento_grid.attach(&bt.card, 1, 0, 1, 1);

        // Glanceable Wireless Peripheral Batteries Card (auto-visible when non-empty)
        let wireless_card = gtk4::Box::new(gtk4::Orientation::Vertical, sub_gap);
        wireless_card.add_css_class("nyx-bento-card");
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
        wireless_refresh_btn.add_css_class("nyx-icon-btn");
        wireless_refresh_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            wireless_refresh_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::RefreshWirelessBatteries);
            });
        }

        let wireless_manage_btn = gtk4::Button::with_label(tr(loc, "管理", "Manage"));
        wireless_manage_btn.add_css_class("nyx-chip");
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
            wifi_sig: Cell::new(0),
            bt_sig: Cell::new(0),
            wireless_sig: Cell::new(0),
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
            tr(loc, "点击切换无线开关", "Click to toggle Wi-Fi"),
        );
        set_accessible_tooltip(
            &self.wifi_expand_btn,
            tr(
                loc,
                "展开或收起 Wi-Fi 热点扫描列表",
                "Expand or collapse Wi-Fi network drawer",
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

    fn sync_wifi_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let wifi_on = model
            .network_status
            .as_ref()
            .is_some_and(|s| s.wifi_enabled);
        set_active_class(&self.wifi_card, wifi_on);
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
        if self.wifi_sig.get() == wifi_sig {
            return;
        }
        self.wifi_sig.set(wifi_sig);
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
                let row_text = format!(
                    "{}{} · {}%",
                    if ap.active { "● " } else { "" },
                    ap.ssid,
                    ap.signal_percent
                );
                let b = make_ellipsized_list_row(&row_text);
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
        rescan_btn.add_css_class("nyx-menu-row");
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

    fn sync_bluetooth_drawer(&self, model: &ShellModel, loc: UiLocale) {
        let bt_on = model
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.powered);
        set_active_class(&self.bt_card, bt_on);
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
        if self.bt_sig.get() == bt_sig {
            return;
        }
        self.bt_sig.set(bt_sig);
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

    fn sync_wireless_batteries(&self, model: &ShellModel, loc: UiLocale) {
        let devices = &model.wireless_batteries.devices;
        self.wireless_card.set_visible(!devices.is_empty());
        if devices.is_empty() {
            if self.wireless_sig.get() != 0 {
                self.wireless_sig.set(0);
                clear_box_children(&self.wireless_list_box);
            }
            return;
        }

        let wireless_sig = compute_wireless_batteries_signature(devices, loc);
        if self.wireless_sig.get() != wireless_sig {
            self.wireless_sig.set(wireless_sig);
            clear_box_children(&self.wireless_list_box);
            for dev in devices {
                self.wireless_list_box
                    .append(&build_wireless_battery_device_row(dev, loc, &self.ui_tx));
            }
        }
    }
}

pub(super) fn format_wifi_tile_subtitle(
    status: Option<&NetworkStatus>,
    loc: UiLocale,
) -> String {
    match status {
        Some(st) if !st.wifi_enabled => tr(loc, "无线已关闭", "Wi-Fi Off").to_string(),
        Some(st) => st.active_ssid.clone().unwrap_or_else(|| {
            if st.connected {
                tr(loc, "有线网络在线", "Wired Connected").into()
            } else {
                tr(loc, "未连接", "Disconnected").into()
            }
        }),
        None => tr(loc, "正在检测…", "Detecting…").to_string(),
    }
}

pub(super) fn format_bluetooth_tile_subtitle(
    powered: bool,
    devices: &[BluetoothDeviceInfo],
    loc: UiLocale,
) -> String {
    if let Some(dev) = devices.iter().find(|d| d.connected) {
        match dev.battery_percent {
            Some(bat) => format!("{} · {bat}%", dev.name),
            None => dev.name.clone(),
        }
    } else if powered {
        tr(loc, "已开启 · 未连接", "On · Idle").to_string()
    } else {
        tr(loc, "已关闭", "Off").to_string()
    }
}

pub(super) fn format_bluetooth_device_row(dev: &BluetoothDeviceInfo, loc: UiLocale) -> String {
    let bat_suffix = dev
        .battery_percent
        .map(|p| match loc {
            UiLocale::ZhCn => format!(" · 电量 {p}%"),
            UiLocale::EnUs => format!(" · {p}%"),
        })
        .unwrap_or_default();
    format!(
        "{}{}{}",
        if dev.connected { "● " } else { "○ " },
        dev.name,
        bat_suffix
    )
}

pub(super) fn compute_wireless_batteries_signature(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    devices.len().hash(&mut h);
    for dev in devices {
        dev.id.hash(&mut h);
        dev.name.hash(&mut h);
        dev.kind.hash(&mut h);
        dev.source.hash(&mut h);
        dev.percent.hash(&mut h);
        dev.charging_state.hash(&mut h);
        dev.needs_udev_permission.hash(&mut h);
    }
    h.finish()
}

fn wireless_charging_badge_label(
    state: WirelessChargingState,
    loc: UiLocale,
) -> Option<&'static str> {
    match state {
        WirelessChargingState::Charging => Some(tr(loc, "充电中", "Charging")),
        WirelessChargingState::Full => Some(tr(loc, "已充满", "Full")),
        WirelessChargingState::Discharging
        | WirelessChargingState::NotCharging
        | WirelessChargingState::Unknown => None,
    }
}

fn build_wireless_battery_device_row(
    dev: &WirelessBatteryDevice,
    loc: UiLocale,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        dev.kind.icon_name(),
        "battery-good-symbolic",
    ]));
    icon.set_pixel_size(16);
    icon.set_valign(gtk4::Align::Center);
    top.append(&icon);

    let name_lbl = gtk4::Label::new(Some(&dev.name));
    name_lbl.add_css_class("nyx-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_xalign(0.0);
    name_lbl.set_hexpand(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    name_lbl.set_max_width_chars(24);
    name_lbl.set_tooltip_text(Some(&dev.name));
    top.append(&name_lbl);

    if let Some(pct) = dev.percent {
        if let Some(badge_txt) = wireless_charging_badge_label(dev.charging_state, loc) {
            let badge = gtk4::Label::new(Some(badge_txt));
            badge.add_css_class("nyx-keycap");
            badge.set_valign(gtk4::Align::Center);
            top.append(&badge);
        }

        let pct_lbl = gtk4::Label::new(Some(&format!("{pct}%")));
        pct_lbl.add_css_class("nyx-tabular");
        pct_lbl.add_css_class("nyx-telemetry-value");
        pct_lbl.set_valign(gtk4::Align::Center);
        if pct <= 10 {
            pct_lbl.add_css_class("nyx-caption");
            pct_lbl.add_css_class("error");
        } else if pct <= 20 {
            pct_lbl.add_css_class("nyx-badge-warn");
        }
        top.append(&pct_lbl);
        row.append(&top);

        let bar = gtk4::ProgressBar::new();
        bar.set_fraction(f64::from(pct.min(100)) / 100.0);
        bar.set_hexpand(true);
        row.append(&bar);
    } else if dev.needs_udev_permission {
        let perm_btn = gtk4::Button::with_label(tr(
            loc,
            "需要权限 · 一键授权",
            "Needs Access · Fix",
        ));
        perm_btn.add_css_class("nyx-action-btn");
        perm_btn.add_css_class("nyx-caps-banner");
        perm_btn.set_cursor_from_name(Some("pointer"));
        perm_btn.set_valign(gtk4::Align::Center);
        set_accessible_tooltip(
            &perm_btn,
            tr(
                loc,
                "前往 Studio 一键安装外设读取权限规则",
                "Open Studio to grant peripheral access",
            ),
        );
        {
            let tx = ui_tx.clone();
            perm_btn.connect_clicked(move |_| {
                send_open_studio_card(&tx, StudioTab::PerformanceGaming, "perf-wireless-battery");
            });
        }
        top.append(&perm_btn);
        row.append(&top);
    } else {
        let unk_lbl = gtk4::Label::new(Some("--%"));
        unk_lbl.add_css_class("nyx-caption");
        unk_lbl.add_css_class("nyx-tabular");
        unk_lbl.set_valign(gtk4::Align::Center);
        top.append(&unk_lbl);
        row.append(&top);
    }

    if !dev.needs_udev_permission {
        row.set_cursor_from_name(Some("pointer"));
        row.set_focusable(true);
        set_accessible_tooltip(
            &row,
            tr(
                loc,
                "点击前往 Studio 查看无线外设电量与权限设置",
                "Click to view peripheral battery and permissions in Studio",
            ),
        );
        let tx = ui_tx.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_released(move |_, _, _, _| {
            send_open_studio_card(&tx, StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
        row.add_controller(click);
        let tx_key = ui_tx.clone();
        let key_ctl = gtk4::EventControllerKey::new();
        key_ctl.connect_key_pressed(move |_, keyval, _, _| {
            if matches!(
                keyval,
                gdk4::Key::Return | gdk4::Key::KP_Enter | gdk4::Key::space
            ) {
                send_open_studio_card(
                    &tx_key,
                    StudioTab::PerformanceGaming,
                    "perf-wireless-battery",
                );
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        row.add_controller(key_ctl);
    }

    row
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

fn append_drawer_caption(list_box: &gtk4::Box, text: &str) {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nyx-caption");
    lbl.set_halign(gtk4::Align::Start);
    list_box.append(&lbl);
}

fn build_connectivity_tile(
    title_text: &str,
    rev_dur: u32,
    jump_icon: &str,
    studio_card_id: &'static str,
    toggle_event: UiEvent,
    ui_tx: &UnboundedSender<UiEvent>,
) -> ConnectivityTileWidgets {
    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    card.add_css_class("nyx-bento-card");
    let toggle_btn = gtk4::Button::new();
    toggle_btn.add_css_class("nyx-icon-btn");
    toggle_btn.set_hexpand(true);
    toggle_btn.set_cursor_from_name(Some("pointer"));
    let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    let title = gtk4::Label::new(Some(title_text));
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let subtitle = gtk4::Label::new(None);
    subtitle.add_css_class("nyx-caption");
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.set_ellipsize(pango::EllipsizeMode::End);
    txt_col.append(&title);
    txt_col.append(&subtitle);
    toggle_btn.set_child(Some(&txt_col));
    {
        let tx = ui_tx.clone();
        toggle_btn.connect_clicked(move |_| {
            let _ = tx.send(toggle_event.clone());
        });
    }

    let expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
    expand_btn.add_css_class("nyx-icon-btn");
    expand_btn.set_valign(gtk4::Align::Center);
    expand_btn.set_cursor_from_name(Some("pointer"));

    let studio_btn =
        build_studio_jump_button(jump_icon, StudioTab::NetworkRemote, studio_card_id, ui_tx);

    let revealer = gtk4::Revealer::new();
    revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
    revealer.set_transition_duration(rev_dur);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    list_box.add_css_class("nyx-bento-card");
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
