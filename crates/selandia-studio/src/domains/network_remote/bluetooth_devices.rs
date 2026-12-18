//! Domain 5 Sub-tab 3 (`"bluetooth"`) — Bluetooth Adapter, Discovery, BlueZ Experimental Battery
//! Reporting & Peripheral Management (`"net-bluetooth"`).
//!
//! - **Owns**:
//!   - Bluetooth adapter power toggle (`BluezClient::set_powered`), discovery scan toggle
//!     (`BluezClient::set_discovery`), paired/discovered device cards with `org.bluez.Battery1`
//!     level pills, Connect / Disconnect / Pair / Forget actions (`confirm_destructive`), and the
//!     compact **BlueZ Experimental Battery Reporting** Polkit toggle
//!     (`probe_bluez_experimental` / `set_bluez_experimental_via_polkit`) with jump link to
//!     `"perf-wireless-battery"`.
//! - **Does NOT own**: Wi-Fi/NICs (`wifi_interfaces.rs`), VPN/Proxy/Hosts (`vpn_proxy_hosts.rs`),
//!   SSH/Tailscale/Portal (`remote_services.rs`), or HID/UPower/Razer batteries.
//! - **Fault-isolation & safety boundaries**: Never invokes `pkexec` or BlueZ D-Bus writes during
//!   `read_only_mode` or unit tests; external device names wear `"nyx-user-content"`.

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, SystemOpsError, probe_bluez_experimental,
    set_bluez_experimental_via_polkit,
};

use super::super::performance_gaming::wireless_battery::bluez_experimental_status_copy;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    confirm_destructive, make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::i18n_helpers::sanitize_external_device_label;
use crate::runtime::{StudioInitialData, StudioRuntime};

type BtUiRenderer = Rc<dyn Fn(&BluetoothSnapshot)>;
type BtUiRendererSlot = Rc<RefCell<Option<BtUiRenderer>>>;

/// Build the `"net-bluetooth"` card inside Domain 5 Sub-tab 3 (`"bluetooth"`).
pub(super) fn build_bluetooth_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let suppress_bt_switch = Rc::new(Cell::new(false));

    let (bt_card, bt_actions, bt_body) = build_section_card(
        tr(loc, "蓝牙设备与电量", "Bluetooth Devices & Battery"),
        Some(tr(
            loc,
            "控制蓝牙适配器电源、搜索周边设备并查看已连接无线外设的实时电量。",
            "Toggle Bluetooth adapter power, discover nearby peripherals, and view wireless battery levels.",
        )),
    );

    let bt_has_adapter = initial.bluetooth.adapter.is_some();
    let bt_init_on = initial
        .bluetooth
        .adapter
        .as_ref()
        .is_some_and(|a| a.powered);
    let bt_adapter_badge = gtk4::Label::new(Some(tr(loc, "蓝牙适配器", "Bluetooth Adapter")));
    bt_adapter_badge.add_css_class("nyx-badge");

    let bt_sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let bt_sw_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙开关", "Bluetooth")));
    bt_sw_lbl.add_css_class("nyx-caption");
    let bt_switch = gtk4::Switch::builder()
        .active(bt_init_on)
        .sensitive(bt_has_adapter && !runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    bt_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bt_sw_lbl.upcast_ref()
    ])]);
    if runtime.read_only_mode {
        bt_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        bt_switch.set_tooltip_text(Some(tr(
            loc,
            "开关蓝牙适配器电源",
            "Toggle Bluetooth adapter power",
        )));
    }
    set_pointer(&bt_switch);
    bt_sw_box.append(&bt_sw_lbl);
    bt_sw_box.append(&bt_switch);

    let bt_scan_btn = gtk4::ToggleButton::with_label(tr(loc, "搜索外设", "Scan Devices"));
    bt_scan_btn.add_css_class("nyx-pill-btn");
    bt_scan_btn.set_active(
        initial
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.discovering),
    );
    bt_scan_btn.set_sensitive(bt_init_on && !runtime.read_only_mode);
    bt_scan_btn.set_tooltip_text(Some(tr(
        loc,
        "开启或停止周边蓝牙外设广播扫描",
        "Start or stop Bluetooth peripheral discovery scan",
    )));
    set_pointer(&bt_scan_btn);

    bt_actions.append(&bt_adapter_badge);
    bt_actions.append(&bt_sw_box);
    bt_actions.append(&bt_scan_btn);

    // Compact 1-line BlueZ Experimental battery reporting toggle + jump to Wireless Battery Hub
    let bluez_exp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    bluez_exp_row.add_css_class("nyx-subcard");
    let bluez_exp_icon = safe_icon(Some("battery-good-symbolic"), "network-bluetooth-symbolic");
    let bluez_exp_lbl = gtk4::Label::new(Some(tr(
        loc,
        "蓝牙电量报告 (BlueZ 实验协议)",
        "Bluetooth Battery Reporting (BlueZ Experimental)",
    )));
    bluez_exp_lbl.add_css_class("nyx-nav-title");
    bluez_exp_lbl.set_halign(gtk4::Align::Start);
    bluez_exp_lbl.set_hexpand(true);
    configure_ellipsize(&bluez_exp_lbl, 44);

    let bluez_exp_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bluez_exp_badge.add_css_class("nyx-badge");
    bluez_exp_badge.set_valign(gtk4::Align::Center);

    let bluez_exp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .visible(false)
        .valign(gtk4::Align::Center)
        .build();
    bluez_exp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bluez_exp_lbl.upcast_ref(),
    ])]);
    set_pointer(&bluez_exp_switch);

    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    wireless_hub_btn.set_tooltip_text(Some(tr(
        loc,
        "前往性能与硬件工作台查看全部无线外设电量",
        "Open Wireless Device Batteries in Performance & Hardware",
    )));
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }

    bluez_exp_row.append(&bluez_exp_icon);
    bluez_exp_row.append(&bluez_exp_lbl);
    bluez_exp_row.append(&bluez_exp_badge);
    bluez_exp_row.append(&bluez_exp_switch);
    bluez_exp_row.append(&wireless_hub_btn);
    bt_body.append(&bluez_exp_row);

    let bt_devices_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    bt_body.append(&bt_devices_box);

    let render_bt_slot: BtUiRendererSlot = Rc::new(RefCell::new(None));
    let render_bt_ui: BtUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let bt_badge = bt_adapter_badge;
        let bt_sw = bt_switch.clone();
        let bt_scan = bt_scan_btn.clone();
        let suppress_bt = Rc::clone(&suppress_bt_switch);
        let devs_box = bt_devices_box;
        let bt_slot = Rc::clone(&render_bt_slot);

        Rc::new(move |snap| {
            suppress_bt.set(true);
            let adapter_powered = snap.adapter.as_ref().is_some_and(|a| a.powered);
            if let Some(ref ad) = snap.adapter {
                if ad.powered {
                    set_badge_state(
                        &bt_badge,
                        BadgeKind::Ok,
                        tr(loc, "蓝牙适配器已就绪", "Adapter Powered On"),
                    );
                } else {
                    set_badge_state(
                        &bt_badge,
                        BadgeKind::Neutral,
                        tr(loc, "蓝牙适配器已关闭", "Adapter Off"),
                    );
                }
                bt_badge.set_tooltip_text(Some(&ad.address));
                bt_sw.set_sensitive(!rt.read_only_mode);
                bt_sw.set_active(ad.powered);
                bt_scan.set_sensitive(ad.powered && !rt.read_only_mode);
                bt_scan.set_active(ad.discovering);
            } else {
                set_badge_state(
                    &bt_badge,
                    BadgeKind::Warn,
                    tr(loc, "未检测到蓝牙硬件", "No Adapter"),
                );
                bt_badge.set_tooltip_text(None);
                bt_sw.set_sensitive(false);
                bt_sw.set_active(false);
                bt_scan.set_sensitive(false);
                bt_scan.set_active(false);
            }
            suppress_bt.set(false);
            rebuild_bt_devices(
                &devs_box,
                &snap.devices,
                adapter_powered,
                &rt,
                &bt_badge,
                &coord_c,
                &bt_slot,
                loc,
            );
        })
    };
    *render_bt_slot.borrow_mut() = Some(Rc::clone(&render_bt_ui));
    render_bt_ui(&initial.bluetooth);

    // Hydrate & wire BlueZ Experimental battery reporting row
    let syncing_bluez_exp = Rc::new(Cell::new(false));
    let busy_bluez_exp = Rc::new(Cell::new(false));
    let apply_bluez_exp_ui: Rc<dyn Fn(Option<bool>)> = {
        let rt_c = runtime.clone();
        let badge_c = bluez_exp_badge;
        let sw_c = bluez_exp_switch.clone();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        Rc::new(move |state: Option<bool>| {
            let (kind, txt, tip) = bluez_experimental_status_copy(state, loc);
            set_badge_state(&badge_c, kind, txt);
            badge_c.set_tooltip_text(Some(tip));

            sync_c.set(true);
            let on = state == Some(true);
            sw_c.set_active(on);
            sw_c.set_state(on);
            sync_c.set(false);

            sw_c.set_visible(state.is_some());
            sw_c.set_sensitive(!rt_c.read_only_mode && state.is_some() && !busy_c.get());
            if rt_c.read_only_mode {
                sw_c.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                sw_c.set_tooltip_text(Some(tip));
            }
        })
    };
    {
        let apply_init = Rc::clone(&apply_bluez_exp_ui);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_bluez_experimental)
                    .await
                    .ok()
                    .flatten()
            },
            move |state| apply_init(state),
        );
    }
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        let apply_c = Rc::clone(&apply_bluez_exp_ui);
        let bt_slot_c = Rc::clone(&render_bt_slot);

        bluez_exp_switch.connect_state_set(move |sw, desired| {
            if sync_c.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_c.get() {
                return glib::Propagation::Stop;
            }
            busy_c.set(true);
            sw.set_sensitive(false);

            let sync_done = Rc::clone(&sync_c);
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_run.clone();
            let apply_done = Rc::clone(&apply_c);
            let bt_slot_done = Rc::clone(&bt_slot_c);
            let sw_done = sw.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move {
                    let op_res = tokio::task::spawn_blocking(move || {
                        set_bluez_experimental_via_polkit(desired)
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))
                    .and_then(|r| r);

                    let fresh_exp = tokio::task::spawn_blocking(probe_bluez_experimental)
                        .await
                        .ok()
                        .flatten();
                    let fresh_bt = if op_res.is_ok() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        match BluezClient::connect_system().await {
                            Ok(bz) => bz.snapshot().await.ok(),
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    (op_res, fresh_exp, fresh_bt)
                },
                move |(op_res, fresh_exp, fresh_bt)| {
                    busy_done.set(false);
                    match op_res {
                        Ok(()) => {
                            let msg = if desired {
                                tr(
                                    loc,
                                    "已开启蓝牙电量报告 (BlueZ 实验协议) 并重启蓝牙服务。",
                                    "Enabled Bluetooth battery reporting (BlueZ Experimental).",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭蓝牙电量报告 (BlueZ 实验协议)。",
                                    "Disabled Bluetooth battery reporting (BlueZ Experimental).",
                                )
                            };
                            coord_done.toast(msg);
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            sync_done.set(true);
                            sw_done.set_active(!desired);
                            sw_done.set_state(!desired);
                            sync_done.set(false);
                            coord_done.toast(tr(
                                loc,
                                "已取消 Polkit 授权，蓝牙电量配置未变更。",
                                "Polkit authentication cancelled; BlueZ setting unchanged.",
                            ));
                        }
                        Err(err) => {
                            sync_done.set(true);
                            sw_done.set_active(!desired);
                            sw_done.set_state(!desired);
                            sync_done.set(false);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("更新蓝牙电量协议失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed updating BlueZ experimental setting: {err}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                    apply_done(fresh_exp);
                    if let Some(bt_snap) = fresh_bt
                        && let Some(ref render_bt) = *bt_slot_done.borrow()
                    {
                        render_bt(&bt_snap);
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    // Wire Bluetooth adapter power & scan controls
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_bt_switch);
        let render_b = Rc::clone(&render_bt_ui);
        let coord_c = coord.clone();
        bt_switch.connect_state_set(move |sw, powered| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_b);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_powered(powered).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(s) => render_done(&s),
                        Err(err) => {
                            sup_done.set(true);
                            sw_done.set_active(!powered);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换蓝牙开关失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Bluetooth power: {err}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_bt_switch);
        let render_b = Rc::clone(&render_bt_ui);
        let coord_c = coord.clone();
        bt_scan_btn.connect_toggled(move |btn| {
            if sup.get() || rt.read_only_mode {
                return;
            }
            let active = btn.is_active();
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_b);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_discovery(active).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(320)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(s) => render_done(&s),
                        Err(err) => {
                            sup_done.set(true);
                            btn_done.set_active(!active);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("蓝牙扫描操作失败：{err}"),
                                UiLocale::EnUs => format!("Bluetooth scan failed: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }

    bt_card
}

#[allow(clippy::too_many_arguments)]
fn rebuild_bt_devices(
    container: &gtk4::Box,
    devices: &[BluetoothDeviceInfo],
    adapter_powered: bool,
    rt: &StudioRuntime,
    status_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    bt_slot: &BtUiRendererSlot,
    locale: UiLocale,
) {
    clear_box_children(container);
    if devices.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let icon = safe_icon(
            Some("network-bluetooth-activated-symbolic"),
            "network-bluetooth-symbolic",
        );
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "暂无已配对蓝牙外设。开启蓝牙开关并点击搜索外设即可连接无线耳机、手柄与键鼠。",
            "No paired Bluetooth devices yet. Enable Bluetooth and click Scan Devices to pair peripherals.",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_hexpand(true);
        empty.append(&icon);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for (idx, dev) in devices.iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        if dev.connected {
            row.add_css_class("selected");
        }

        let icon = safe_icon(Some(&dev.icon), "network-bluetooth-symbolic");
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        let disp_name =
            sanitize_external_device_label(&dev.name, "蓝牙外设", "Bluetooth Device", idx, locale);
        let name_lbl = gtk4::Label::new(Some(&disp_name));
        name_lbl.add_css_class("nyx-nav-title");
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
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-tabular");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 36);
        sub_lbl.set_tooltip_text(Some(&dev.address));
        name_lbl.set_tooltip_text(Some(&dev.address));

        text_col.append(&name_lbl);
        text_col.append(&sub_lbl);
        row.append(&icon);
        row.append(&text_col);

        if let Some(bat) = dev.battery_percent {
            let bat_pill = gtk4::Label::new(Some(&format!("{bat}%")));
            bat_pill.add_css_class("nyx-badge");
            bat_pill.add_css_class("nyx-tabular");
            if bat >= 50 {
                bat_pill.add_css_class("nyx-badge-ok");
            } else if bat >= 20 {
                bat_pill.add_css_class("nyx-badge-warn");
            } else {
                bat_pill.add_css_class("nyx-badge-err");
            }
            row.append(&bat_pill);
        }

        let state_badge = gtk4::Label::new(Some(if dev.connected {
            tr(locale, "已连接", "Connected")
        } else {
            tr(locale, "未连接", "Standby")
        }));
        state_badge.add_css_class("nyx-badge");
        if dev.connected {
            state_badge.add_css_class("nyx-badge-accent");
        }
        row.append(&state_badge);

        let conn_btn = gtk4::Button::with_label(if dev.connected {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if dev.connected {
            conn_btn.add_css_class("nyx-action-danger");
        } else {
            conn_btn.add_css_class("nyx-pill-btn");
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
        let badge_c = status_badge.clone();
        let coord_c = coord.clone();
        let slot_c = Rc::clone(bt_slot);

        conn_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let path = dev_path.clone();
            let badge_done = badge_c.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot_c);
            rt_c.spawn_on_main(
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
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(snap) => {
                            let msg = if was_connected {
                                tr(locale, "已断开外设", "Disconnected")
                            } else {
                                tr(locale, "已连接外设", "Connected")
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            coord_done.toast(msg);
                            if let Some(ref f) = *slot_done.borrow() {
                                f(&snap);
                            }
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("蓝牙设备连接操作失败：{err}"),
                                UiLocale::EnUs => format!("Bluetooth operation failed: {err}"),
                            };
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(locale, "操作失败", "Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });

        row.append(&conn_btn);

        if !dev.paired {
            let pair_btn = gtk4::Button::with_label(tr(locale, "配对", "Pair"));
            pair_btn.add_css_class("nyx-pill-btn");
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
            let badge_p = status_badge.clone();
            let coord_p = coord.clone();
            let slot_p = Rc::clone(bt_slot);
            pair_btn.connect_clicked(move |btn| {
                if rt_p.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                btn.set_label(tr(locale, "配对中…", "Pairing…"));
                let path = pair_path.clone();
                let badge_done = badge_p.clone();
                let btn_done = btn.clone();
                let coord_done = coord_p.clone();
                let slot_done = Rc::clone(&slot_p);
                rt_p.spawn_on_main(
                    async move {
                        let bz = BluezClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        bz.pair_device(&path).await.map_err(|e| e.to_string())?;
                        let _ = bz.set_device_trusted(&path, true).await;
                        bz.snapshot().await.map_err(|e| e.to_string())
                    },
                    move |res| {
                        btn_done.set_label(tr(locale, "配对", "Pair"));
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(snap) => {
                                let msg = tr(locale, "蓝牙设备已配对", "Bluetooth device paired");
                                set_badge_state(&badge_done, BadgeKind::Ok, msg);
                                coord_done.toast(msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f(&snap);
                                }
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("蓝牙配对失败：{err}"),
                                    UiLocale::EnUs => format!("Bluetooth pairing failed: {err}"),
                                };
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(locale, "操作失败", "Failed"),
                                );
                                badge_done.set_tooltip_text(Some(&err));
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
            row.append(&pair_btn);
        } else {
            let forget_btn = gtk4::Button::with_label(tr(locale, "忘记", "Forget"));
            forget_btn.add_css_class("nyx-action-danger");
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
            let badge_f = status_badge.clone();
            let coord_f = coord.clone();
            let slot_f = Rc::clone(bt_slot);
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
                let btn_c = btn.clone();
                let path = rem_path.clone();
                let rt_bg = rt_f.clone();
                let badge_bg = badge_f.clone();
                let coord_bg = coord_f.clone();
                let slot_bg = Rc::clone(&slot_f);
                confirm_destructive(
                    Some(btn),
                    &heading,
                    body,
                    tr(locale, "忘记设备", "Forget Device"),
                    move || {
                        btn_c.set_sensitive(false);
                        let badge_done = badge_bg.clone();
                        let btn_done = btn_c.clone();
                        let coord_done = coord_bg.clone();
                        let slot_done = Rc::clone(&slot_bg);
                        rt_bg.spawn_on_main(
                            async move {
                                let bz = BluezClient::connect_system()
                                    .await
                                    .map_err(|e| e.to_string())?;
                                bz.remove_device(&path).await.map_err(|e| e.to_string())?;
                                bz.snapshot().await.map_err(|e| e.to_string())
                            },
                            move |res| {
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok(snap) => {
                                        let msg = tr(
                                            locale,
                                            "已移除蓝牙设备",
                                            "Bluetooth device removed",
                                        );
                                        set_badge_state(&badge_done, BadgeKind::Neutral, msg);
                                        coord_done.toast(msg);
                                        if let Some(ref f) = *slot_done.borrow() {
                                            f(&snap);
                                        }
                                    }
                                    Err(err) => {
                                        let msg = match locale {
                                            UiLocale::ZhCn => {
                                                format!("移除蓝牙设备失败：{err}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Failed to remove Bluetooth device: {err}")
                                            }
                                        };
                                        set_badge_state(
                                            &badge_done,
                                            BadgeKind::Err,
                                            tr(locale, "操作失败", "Failed"),
                                        );
                                        badge_done.set_tooltip_text(Some(&err));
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
