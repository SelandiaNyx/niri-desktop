//! Per-device Bluetooth list rows with battery pills, Connect/Disconnect, Pair, and Forget
//! actions for `"net-bluetooth"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BluetoothDeviceInfo, BluezClient};

use super::adapter_controls::{
    BLUEZ_ADDR_MAX_CHARS, BLUEZ_NAME_MAX_CHARS, sanitize_bluez_error_or_unknown,
    sanitize_bluez_text,
};
use super::BtUiRendererWeakSlot;
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_destructive,
    safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`bluetooth_devices::mod`); passes 8 distinct list/runtime/badge/slot handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_bt_devices(
    container: &gtk4::Box,
    devices: &[BluetoothDeviceInfo],
    adapter_powered: bool,
    rt: &StudioRuntime,
    status_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    bt_slot: &BtUiRendererWeakSlot,
    locale: UiLocale,
) {
    clear_box_children(container);
    if devices.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nd-row");
        let icon = safe_icon(
            Some("network-bluetooth-activated-symbolic"),
            "network-bluetooth-symbolic",
        );
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "暂无已配对蓝牙外设。开启蓝牙开关并点击搜索外设即可连接无线耳机、手柄与键鼠。",
            "No paired Bluetooth devices yet. Enable Bluetooth and click Scan Devices to pair peripherals.",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_hexpand(true);
        empty.append(&icon);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for dev in devices {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        if dev.connected {
            row.add_css_class("selected");
        }

        let icon = safe_icon(Some(&dev.icon), "network-bluetooth-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        // Sanitize Bidi/control chars while preserving real peripheral names and tagging
        // `.nd-user-content` so strict single-language auditing permits mixed-language names.
        let clean_name = sanitize_bluez_text(&dev.name, BLUEZ_NAME_MAX_CHARS);
        let disp_name = if clean_name.is_empty() {
            tr(locale, "未知蓝牙设备", "Unknown Bluetooth Device").to_string()
        } else {
            clean_name.clone()
        };
        let name_lbl = gtk4::Label::new(Some(&disp_name));
        name_lbl.add_css_class("nd-row-title");
        if !clean_name.is_empty() {
            name_lbl.add_css_class("nd-user-content");
        }
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 36);

        let flags = match locale {
            UiLocale::ZhCn => format!(
                "{} · {}",
                if dev.connected { "已连接" } else { "未连接" },
                if dev.paired { "已配对" } else { "新发现" }
            ),
            UiLocale::EnUs => format!(
                "{} · {}",
                if dev.connected { "Connected" } else { "Disconnected" },
                if dev.paired { "Paired" } else { "Discovered" }
            ),
        };
        let sub_lbl = gtk4::Label::new(Some(&flags));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-tabular");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 36);
        let safe_addr = sanitize_bluez_text(&dev.address, BLUEZ_ADDR_MAX_CHARS);
        let addr_tip = (!safe_addr.is_empty()).then_some(safe_addr.as_str());
        sub_lbl.set_tooltip_text(addr_tip);
        name_lbl.set_tooltip_text(addr_tip);

        text_col.append(&name_lbl);
        text_col.append(&sub_lbl);
        row.append(&icon);
        row.append(&text_col);

        if let Some(bat) = dev.battery_percent {
            let bat_pill = gtk4::Label::new(Some(&format!("{bat}%")));
            bat_pill.add_css_class("nd-badge");
            bat_pill.add_css_class("nd-tabular");
            // Align battery severity thresholds with `wireless_battery::battery_severity`
            // (`>25` Ok, `11..=25` Warn, `<=10` Err) for consistent cross-domain cues.
            if bat > 25 {
                bat_pill.add_css_class("nd-badge-ok");
            } else if bat > 10 {
                bat_pill.add_css_class("nd-badge-warn");
            } else {
                bat_pill.add_css_class("nd-badge-err");
            }
            row.append(&bat_pill);
        }

        let state_badge = gtk4::Label::new(Some(if dev.connected {
            tr(locale, "已连接", "Connected")
        } else {
            tr(locale, "未连接", "Standby")
        }));
        state_badge.add_css_class("nd-badge");
        if dev.connected {
            state_badge.add_css_class("nd-badge-accent");
        }
        row.append(&state_badge);

        let conn_btn = gtk4::Button::with_label(if dev.connected {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if dev.connected {
            conn_btn.add_css_class("nd-action-danger");
        } else {
            conn_btn.add_css_class("nd-pill-btn");
        }
        conn_btn.set_sensitive(adapter_powered && !rt.read_only_mode);
        if rt.read_only_mode {
            conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if !adapter_powered {
            conn_btn.set_tooltip_text(Some(tr(
                locale,
                "请先开启蓝牙适配器电源",
                "Power on Bluetooth adapter first",
            )));
        } else {
            conn_btn.set_tooltip_text(Some(if dev.connected {
                tr(locale, "断开此蓝牙设备连接", "Disconnect this Bluetooth device")
            } else {
                tr(locale, "连接到此蓝牙设备", "Connect to this Bluetooth device")
            }));
        }
        set_pointer(&conn_btn);

        let dev_path = dev.object_path.clone();
        let was_connected = dev.connected;
        let rt_c = rt.clone();
        let badge_w = status_badge.downgrade();
        let coord_c = coord.clone();
        let slot_c = bt_slot.clone();

        conn_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let path = dev_path.clone();
            let badge_done_w = badge_w.clone();
            let btn_done_w = btn.downgrade();
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    if was_connected {
                        bz.disconnect_device(&path)
                            .await
                            .map_err(|e| e.to_string())?;
                    } else {
                        bz.connect_device(&path).await.map_err(|e| e.to_string())?;
                    }
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(snap) => {
                            let msg = if was_connected {
                                tr(locale, "已断开外设", "Disconnected")
                            } else {
                                tr(locale, "已连接外设", "Connected")
                            };
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            }
                            coord_done.toast(msg);
                            let render_fn = slot_done.upgrade().and_then(|s| s.borrow().clone());
                            if let Some(f) = render_fn {
                                f(&snap);
                            }
                        }
                        Err(err) => {
                            let clean_err = sanitize_bluez_error_or_unknown(&err, locale);
                            let msg = match locale {
                                UiLocale::ZhCn => format!("蓝牙设备连接操作失败：{clean_err}"),
                                UiLocale::EnUs => {
                                    format!("Bluetooth operation failed: {clean_err}")
                                }
                            };
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(locale, "操作失败", "Failed"),
                                );
                                badge_done.set_tooltip_text(Some(&clean_err));
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });

        row.append(&conn_btn);

        if !dev.paired {
            let pair_btn = gtk4::Button::with_label(tr(locale, "配对", "Pair"));
            pair_btn.add_css_class("nd-pill-btn");
            pair_btn.set_sensitive(adapter_powered && !rt.read_only_mode);
            if rt.read_only_mode {
                pair_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else if !adapter_powered {
                pair_btn.set_tooltip_text(Some(tr(
                    locale,
                    "请先开启蓝牙适配器电源",
                    "Power on Bluetooth adapter first",
                )));
            } else {
                pair_btn.set_tooltip_text(Some(tr(
                    locale,
                    "发起蓝牙配对并自动设为受信任设备",
                    "Pair and trust this Bluetooth device",
                )));
            }
            set_pointer(&pair_btn);

            let pair_path = dev.object_path.clone();
            let rt_p = rt.clone();
            let badge_pw = status_badge.downgrade();
            let coord_p = coord.clone();
            let slot_p = bt_slot.clone();
            pair_btn.connect_clicked(move |btn| {
                if rt_p.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                btn.set_label(tr(locale, "配对中…", "Pairing…"));
                let path = pair_path.clone();
                let badge_done_w = badge_pw.clone();
                let btn_done_w = btn.downgrade();
                let coord_done = coord_p.clone();
                let slot_done = slot_p.clone();
                coord_p.spawn_scoped(
                    &rt_p,
                    async move {
                        let bz = BluezClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        bz.pair_device(&path).await.map_err(|e| e.to_string())?;
                        let trust_err = bz.set_device_trusted(&path, true).await.err().map(|e| e.to_string());
                        let snap = bz.snapshot().await.map_err(|e| e.to_string())?;
                        Ok::<_, String>((snap, trust_err))
                    },
                    move |res| {
                        if let Some(btn_done) = btn_done_w.upgrade() {
                            btn_done.set_label(tr(locale, "配对", "Pair"));
                            btn_done.set_sensitive(true);
                        }
                        match res {
                            Ok((snap, None)) => {
                                let msg = tr(
                                    locale,
                                    "蓝牙设备已配对并设为受信任。",
                                    "Bluetooth device paired and trusted.",
                                );
                                if let Some(badge_done) = badge_done_w.upgrade() {
                                    set_badge_state(&badge_done, BadgeKind::Ok, msg);
                                }
                                coord_done.toast(msg);
                                let render_fn =
                                    slot_done.upgrade().and_then(|s| s.borrow().clone());
                                if let Some(f) = render_fn {
                                    f(&snap);
                                }
                            }
                            Ok((snap, Some(trust_err))) => {
                                let clean_err = sanitize_bluez_error_or_unknown(&trust_err, locale);
                                if let Some(badge_done) = badge_done_w.upgrade() {
                                    set_badge_state(
                                        &badge_done,
                                        BadgeKind::Warn,
                                        tr(locale, "已配对（未信任）", "Paired (Untrusted)"),
                                    );
                                    badge_done.set_tooltip_text(Some(&clean_err));
                                }
                                coord_done.toast(&match locale {
                                    UiLocale::ZhCn => {
                                        format!("设备已配对，但自动信任失败：{clean_err}")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Device paired, but setting trusted failed: {clean_err}")
                                    }
                                });
                                let render_fn =
                                    slot_done.upgrade().and_then(|s| s.borrow().clone());
                                if let Some(f) = render_fn {
                                    f(&snap);
                                }
                            }
                            Err(err) => {
                                let clean_err = sanitize_bluez_error_or_unknown(&err, locale);
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("蓝牙配对失败：{clean_err}"),
                                    UiLocale::EnUs => {
                                        format!("Bluetooth pairing failed: {clean_err}")
                                    }
                                };
                                if let Some(badge_done) = badge_done_w.upgrade() {
                                    set_badge_state(
                                        &badge_done,
                                        BadgeKind::Err,
                                        tr(locale, "操作失败", "Failed"),
                                    );
                                    badge_done.set_tooltip_text(Some(&clean_err));
                                }
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
            row.append(&pair_btn);
        } else {
            let forget_btn = gtk4::Button::with_label(tr(locale, "忘记", "Forget"));
            forget_btn.add_css_class("nd-action-danger");
            forget_btn.set_sensitive(!rt.read_only_mode);
            if rt.read_only_mode {
                forget_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                forget_btn.set_tooltip_text(Some(tr(
                    locale,
                    "移除已配对设备并清除配对密钥",
                    "Unpair and remove saved pairing keys",
                )));
            }
            set_pointer(&forget_btn);

            let rem_path = dev.object_path.clone();
            let rem_name = disp_name.clone();
            let rt_f = rt.clone();
            let badge_fw = status_badge.downgrade();
            let coord_f = coord.clone();
            let slot_f = bt_slot.clone();
            forget_btn.connect_clicked(move |btn| {
                if rt_f.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("忘记蓝牙设备 {rem_name}？"),
                    UiLocale::EnUs => format!("Forget Bluetooth Device {rem_name}?"),
                };
                let body = tr(
                    locale,
                    "移除配对后将清除已保存的配对密钥，下次连接需重新配对。是否继续？",
                    "Removing this paired device clears its pairing keys; you will need to pair again to reconnect. Continue?",
                );
                let btn_w = btn.downgrade();
                let path = rem_path.clone();
                let rt_bg = rt_f.clone();
                let badge_bg_w = badge_fw.clone();
                let coord_bg = coord_f.clone();
                let slot_bg = slot_f.clone();
                confirm_destructive(
                    Some(btn),
                    &heading,
                    body,
                    tr(locale, "忘记设备", "Forget Device"),
                    move || {
                        if let Some(btn_c) = btn_w.upgrade() {
                            btn_c.set_sensitive(false);
                        }
                        let badge_done_w = badge_bg_w.clone();
                        let btn_done_w = btn_w.clone();
                        let coord_done = coord_bg.clone();
                        let slot_done = slot_bg.clone();
                        coord_bg.spawn_scoped(
                            &rt_bg,
                            async move {
                                let bz = BluezClient::connect_system()
                                    .await
                                    .map_err(|e| e.to_string())?;
                                bz.remove_device(&path).await.map_err(|e| e.to_string())?;
                                bz.snapshot().await.map_err(|e| e.to_string())
                            },
                            move |res| {
                                if let Some(btn_done) = btn_done_w.upgrade() {
                                    btn_done.set_sensitive(true);
                                }
                                match res {
                                    Ok(snap) => {
                                        let msg = tr(
                                            locale,
                                            "已移除蓝牙设备",
                                            "Bluetooth device removed",
                                        );
                                        if let Some(badge_done) = badge_done_w.upgrade() {
                                            set_badge_state(&badge_done, BadgeKind::Neutral, msg);
                                        }
                                        coord_done.toast(msg);
                                        let render_fn =
                                            slot_done.upgrade().and_then(|s| s.borrow().clone());
                                        if let Some(f) = render_fn {
                                            f(&snap);
                                        }
                                    }
                                    Err(err) => {
                                        let clean_err =
                                            sanitize_bluez_error_or_unknown(&err, locale);
                                        let msg = match locale {
                                            UiLocale::ZhCn => {
                                                format!("移除蓝牙设备失败：{clean_err}")
                                            }
                                            UiLocale::EnUs => {
                                                format!(
                                                    "Failed to remove Bluetooth device: {clean_err}"
                                                )
                                            }
                                        };
                                        if let Some(badge_done) = badge_done_w.upgrade() {
                                            set_badge_state(
                                                &badge_done,
                                                BadgeKind::Err,
                                                tr(locale, "操作失败", "Failed"),
                                            );
                                            badge_done.set_tooltip_text(Some(&clean_err));
                                        }
                                        coord_done.toast(&msg);
                                    }
                                }
                            },
                        );
                    },
                );
            });
            row.append(&forget_btn);
        }
        container.append(&row);
    }
}
