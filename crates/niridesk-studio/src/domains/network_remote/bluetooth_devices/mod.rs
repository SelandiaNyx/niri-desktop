//! Domain 5 Sub-tab 3 (`"bluetooth"`) — Bluetooth Adapter, Discovery, BlueZ Experimental Battery
//! Reporting & Peripheral Management (`"net-bluetooth"`).
//!
//! - `mod.rs`: Card shell, shared renderer slot aliases (`BtUiRenderer*`), `render_bt_ui`, and
//!   `connect_destroy` cleanup.
//! - `bluez_experimental`: Passive battery navigation and separate, on-demand
//!   configuration of global experimental interfaces. No daemon restart.
//! - `adapter_controls`: Manual refresh, map/unmap/destroy discovery polling timer, power switch & scan.
//! - `device_rows`: Per-device list rows with battery pills, Connect/Disconnect, Pair & Forget.
//! - **Does NOT own**: Wi-Fi/NICs (`wifi_interfaces/`), VPN/Proxy/Hosts (`vpn_proxy_hosts/`),
//!   SSH/Tailscale/Portal (`remote_services.rs`), or HID/UPower/Razer batteries.
//! - **Fault-isolation & safety boundaries**: Never invokes `pkexec` or BlueZ D-Bus writes during
//!   `read_only_mode` or unit tests; external device names wear `"nd-user-content"`.

mod adapter_controls;
mod bluez_experimental;
mod device_rows;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::BluetoothSnapshot;

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type BtUiRenderer = Rc<dyn Fn(&BluetoothSnapshot)>;
pub(super) type BtUiRendererSlot = Rc<RefCell<Option<BtUiRenderer>>>;
pub(super) type BtUiRendererWeakSlot = Weak<RefCell<Option<BtUiRenderer>>>;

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
    bt_adapter_badge.add_css_class("nd-badge");

    let bt_sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let bt_sw_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙开关", "Bluetooth")));
    bt_sw_lbl.add_css_class("nd-caption");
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
    bt_scan_btn.add_css_class("nd-pill-btn");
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

    let bt_refresh_tip = tr(loc, "刷新蓝牙设备列表", "Refresh Bluetooth devices");
    let bt_refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    bt_refresh_btn.add_css_class("nd-icon-btn");
    bt_refresh_btn.set_valign(gtk4::Align::Center);
    bt_refresh_btn.set_tooltip_text(Some(bt_refresh_tip));
    bt_refresh_btn.update_property(&[gtk4::accessible::Property::Label(bt_refresh_tip)]);
    set_pointer(&bt_refresh_btn);

    bt_actions.append(&bt_adapter_badge);
    bt_actions.append(&bt_sw_box);
    bt_actions.append(&bt_scan_btn);
    bt_actions.append(&bt_refresh_btn);

    let bt_devices_box = build_list();

    // Hold `render_bt_ui` in `render_bt_slot`, clear it on card destroy, and pass only `Weak`
    // references into `render_bt_ui` and child callbacks so zero strong `Rc` self-cycles exist.
    let render_bt_slot: BtUiRendererSlot = Rc::new(RefCell::new(None));
    let render_bt_weak: BtUiRendererWeakSlot = Rc::downgrade(&render_bt_slot);
    let discovering_flag = Rc::new(Cell::new(
        initial
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.discovering),
    ));

    bt_body.append(&bluez_experimental::battery_link(coord, loc));
    bt_body.append(&bt_devices_box);
    bt_body.append(&bluez_experimental::build(runtime, coord, loc));

    let render_bt_ui: BtUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let bt_badge = bt_adapter_badge.clone();
        let bt_sw = bt_switch.clone();
        let bt_scan = bt_scan_btn.clone();
        let suppress_bt = Rc::clone(&suppress_bt_switch);
        let devs_box = bt_devices_box;
        let bt_slot_w = render_bt_weak.clone();
        let disc_flag = Rc::clone(&discovering_flag);

        Rc::new(move |snap| {
            suppress_bt.set(true);
            let adapter_powered = snap.adapter.as_ref().is_some_and(|a| a.powered);
            let is_discovering = snap.adapter.as_ref().is_some_and(|a| a.discovering);
            disc_flag.set(is_discovering);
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
                let safe_addr = adapter_controls::sanitize_bluez_text(
                    &ad.address,
                    adapter_controls::BLUEZ_ADDR_MAX_CHARS,
                );
                bt_badge.set_tooltip_text(if safe_addr.is_empty() {
                    None
                } else {
                    Some(&safe_addr)
                });
                bt_sw.set_sensitive(!rt.read_only_mode);
                bt_sw.set_active(ad.powered);
                bt_sw.set_state(ad.powered);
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
                bt_sw.set_state(false);
                bt_scan.set_sensitive(false);
                bt_scan.set_active(false);
            }
            suppress_bt.set(false);
            device_rows::rebuild_bt_devices(
                &devs_box,
                &snap.devices,
                adapter_powered,
                &rt,
                &bt_badge,
                &coord_c,
                &bt_slot_w,
                loc,
            );
        })
    };
    *render_bt_slot.borrow_mut() = Some(Rc::clone(&render_bt_ui));
    {
        let slot_clear = Rc::clone(&render_bt_slot);
        bt_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    render_bt_ui(&initial.bluetooth);

    adapter_controls::wire_adapter_controls(
        &bt_card,
        &bt_adapter_badge,
        &bt_switch,
        &bt_scan_btn,
        &bt_refresh_btn,
        suppress_bt_switch,
        discovering_flag,
        render_bt_weak,
        runtime,
        coord,
        loc,
    );

    bt_card
}
