//! Wireless peripheral battery readiness strip for Home Card 1.
//!
//! - **Owns**: [`attach_wireless_strip`] and its row builder/Polkit remediation wiring.
//! - **Does NOT own**: Battery probing (`niridesk_sys::probe_wireless_battery_snapshot`), udev or
//!   BlueZ file edits (`niridesk_sys::*_via_polkit`), or the quick-header summary chip itself.
//! - **Fault-isolation & safety boundaries**: Gates mutations behind `read_only_mode` and
//!   `confirm_action`; breaks the `run_wireless_fix -> slot -> refresh -> apply -> run_wireless_fix`
//!   reference cycle using `std::rc::Weak` + `connect_destroy` cleanup; uses `glib::WeakRef` for
//!   widgets captured in async callbacks; sanitizes device names and error strings before display.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    SystemOpsError, WirelessBatterySnapshot, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, set_bluez_experimental_via_polkit,
};

use super::super::classify_and_links::{WirelessHomeFix, wireless_fix_copy};
use super::super::health_render::WirelessChipSyncFn;
use super::sanitize::{format_wireless_fix_error, format_wireless_perm_devices};
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_action,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type RunWirelessFixFn = Rc<dyn Fn(WirelessHomeFix, gtk4::Button)>;

/// Append a single wireless battery readiness remediation row into `rows_w`.
// Two local call sites (udev + BlueZ rows); passes 10 row copy and fix-dispatch parameters directly.
#[allow(clippy::too_many_arguments)]
fn append_wireless_fix_row(
    rows_w: &gtk4::Box,
    read_only_mode: bool,
    badge_text: &str,
    title_text: &str,
    desc_text: &str,
    devices_text: Option<&str>,
    btn_label: &str,
    fix_kind: WirelessHomeFix,
    fix_fn: &RunWirelessFixFn,
    loc: UiLocale,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-autofix-row");

    let badge = gtk4::Label::new(None);
    set_badge_state(&badge, BadgeKind::Warn, badge_text);
    badge.set_valign(gtk4::Align::Center);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let title = gtk4::Label::new(Some(title_text));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title, 48);

    let desc = gtk4::Label::new(Some(desc_text));
    desc.add_css_class("nd-caption");
    desc.set_halign(gtk4::Align::Start);
    desc.set_xalign(0.0);
    desc.set_wrap(true);

    col.append(&title);
    col.append(&desc);

    if let Some(devs) = devices_text {
        let devs_lbl = gtk4::Label::new(Some(devs));
        devs_lbl.add_css_class("nd-caption");
        devs_lbl.add_css_class("nd-user-content");
        devs_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&devs_lbl, 48);
        col.append(&devs_lbl);
    }

    let btn = gtk4::Button::with_label(btn_label);
    btn.add_css_class("nd-action-primary");
    btn.set_valign(gtk4::Align::Center);
    set_pointer(&btn);
    if read_only_mode {
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let fx = Rc::clone(fix_fn);
        btn.connect_clicked(move |b| {
            fx(fix_kind, b.clone());
        });
    }

    row.append(&badge);
    row.append(&col);
    row.append(&btn);
    rows_w.append(&row);
}

/// Build and attach the compact wireless battery readiness strip (hidden when no fix is needed).
pub(super) fn attach_wireless_strip(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    ov_body: &gtk4::Box,
    on_wireless_snapshot: WirelessChipSyncFn,
    loc: UiLocale,
) {
    let wireless_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.add_css_class("nd-autofix-banner");
    wireless_strip.add_css_class("warn");
    wireless_strip.set_visible(false);

    let wireless_strip_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let wireless_strip_icon =
        safe_icon(Some("battery-good-symbolic"), "dialog-warning-symbolic");
    wireless_strip_icon.set_pixel_size(18);
    wireless_strip_icon.add_css_class("nd-autofix-icon");
    let wireless_strip_title = gtk4::Label::new(Some(tr(
        loc,
        "无线外设电量就绪提示",
        "Wireless Peripheral Battery Readiness",
    )));
    wireless_strip_title.add_css_class("nd-nav-title");
    wireless_strip_title.set_halign(gtk4::Align::Start);
    wireless_strip_title.set_hexpand(true);
    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }
    wireless_strip_hdr.append(&wireless_strip_icon);
    wireless_strip_hdr.append(&wireless_strip_title);
    wireless_strip_hdr.append(&wireless_hub_btn);

    let wireless_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.append(&wireless_strip_hdr);
    wireless_strip.append(&wireless_rows_box);
    ov_body.append(&wireless_strip);

    let bt_adapter_present = initial.bluetooth.adapter.is_some();
    let wireless_busy = Rc::new(Cell::new(false));
    let wireless_refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    // Hold only a `Weak` reference inside `run_wireless_fix` so the slot -> refresh -> apply ->
    // run_wireless_fix graph can never form a strong Rc cycle even before widget destruction.
    let slot_weak = Rc::downgrade(&wireless_refresh_slot);

    let run_wireless_fix: RunWirelessFixFn = {
        let rt_f = runtime.clone();
        let coord_f = coord.clone();
        let busy_f = Rc::clone(&wireless_busy);
        Rc::new(move |fix: WirelessHomeFix, btn: gtk4::Button| {
            if rt_f.read_only_mode || busy_f.get() {
                return;
            }
            let (heading, body, accept, success) = wireless_fix_copy(fix, loc);
            let rt_bg = rt_f.clone();
            let coord_bg = coord_f.clone();
            let busy_bg = Rc::clone(&busy_f);
            let slot_bg = slot_weak.clone();
            let btn_weak = btn.downgrade();

            confirm_action(Some(&btn), heading, body, accept, move || {
                if rt_bg.read_only_mode || busy_bg.replace(true) {
                    return;
                }
                if let Some(b) = btn_weak.upgrade() {
                    b.set_sensitive(false);
                }

                let coord_done = coord_bg.clone();
                let busy_done = Rc::clone(&busy_bg);
                let slot_done = slot_bg.clone();
                let btn_done = btn_weak.clone();
                let ro_done = rt_bg.read_only_mode;

                coord_bg.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || match fix {
                            WirelessHomeFix::PeripheralUdevAccess => {
                                install_peripheral_udev_rules_via_polkit()
                            }
                            WirelessHomeFix::BluezBatteryReporting => {
                                set_bluez_experimental_via_polkit(true)
                            }
                        })
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = btn_done.upgrade() {
                            b.set_sensitive(!ro_done);
                        }
                        match res {
                            Ok(()) => {
                                coord_done.toast(success);
                                let rf = slot_done.upgrade().and_then(|s| s.borrow().clone());
                                if let Some(rf) = rf {
                                    rf();
                                }
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => coord_done.toast(tr(
                                loc,
                                "已取消系统授权，设置保持不变。",
                                "Authorization cancelled; nothing was changed.",
                            )),
                            Err(err) => {
                                let msg = format_wireless_fix_error(&err.to_string(), loc);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        })
    };

    let strip_weak = wireless_strip.downgrade();
    let rows_weak = wireless_rows_box.downgrade();
    let apply_wireless_home: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_w = runtime.clone();
        let chip_cb = on_wireless_snapshot;
        let fix_fn = Rc::clone(&run_wireless_fix);

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            let (Some(strip_w), Some(rows_w)) = (strip_weak.upgrade(), rows_weak.upgrade()) else {
                return;
            };
            // 1. Update Quick Controls header wireless battery summary chip
            chip_cb(snap);

            // 2. Update actionable wireless readiness rows
            clear_box_children(&rows_w);
            let raw_perm_devices: Vec<&str> = snap
                .devices
                .iter()
                .filter(|d| d.needs_udev_permission)
                .map(|d| d.name.as_str())
                .collect();
            let perm_devices_text = format_wireless_perm_devices(&raw_perm_devices);
            let needs_udev = snap.devices.iter().any(|d| d.needs_udev_permission);
            let needs_bluez =
                snap.bluez_experimental_enabled == Some(false) && bt_adapter_present;

            if !needs_udev && !needs_bluez {
                strip_w.set_visible(false);
                return;
            }
            strip_w.set_visible(true);

            if needs_udev {
                append_wireless_fix_row(
                    &rows_w,
                    rt_w.read_only_mode,
                    tr(loc, "外设权限", "Permissions"),
                    tr(
                        loc,
                        "检测到无线外设电量节点缺少当前会话读取权限",
                        "Wireless peripheral battery node lacks desktop session read access",
                    ),
                    tr(
                        loc,
                        "安装通用 udev uaccess 规则后即可实时查看 Razer 等无线外设电量。",
                        "Install universal udev uaccess rules to read live battery levels for Razer and compatible peripherals.",
                    ),
                    perm_devices_text.as_deref(),
                    tr(
                        loc,
                        "一键修复外设电量权限",
                        "Fix Peripheral Battery Access",
                    ),
                    WirelessHomeFix::PeripheralUdevAccess,
                    &fix_fn,
                    loc,
                );
            }

            if needs_bluez {
                append_wireless_fix_row(
                    &rows_w,
                    rt_w.read_only_mode,
                    tr(loc, "蓝牙电量", "BlueZ"),
                    tr(
                        loc,
                        "未开启 BlueZ 蓝牙外设电量报告",
                        "Bluetooth Battery Reporting (BlueZ) is Disabled",
                    ),
                    tr(
                        loc,
                        "启用 /etc/bluetooth/main.conf 实验电量接口后，可上报更多蓝牙耳机、鼠标与手柄电量。",
                        "Enable Experimental mode in /etc/bluetooth/main.conf to report battery levels for more Bluetooth peripherals.",
                    ),
                    None,
                    tr(
                        loc,
                        "一键开启蓝牙电量报告",
                        "Enable Bluetooth Battery Reporting",
                    ),
                    WirelessHomeFix::BluezBatteryReporting,
                    &fix_fn,
                    loc,
                );
            }
        })
    };

    let wireless_scan_seq = Rc::new(Cell::new(0_u64));
    let refresh_wireless: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let apply_fn = Rc::clone(&apply_wireless_home);
        let seq_p = Rc::clone(&wireless_scan_seq);
        Rc::new(move || {
            let my_seq = seq_p.get().wrapping_add(1);
            seq_p.set(my_seq);
            let seq_done = Rc::clone(&seq_p);
            let apply_done = Rc::clone(&apply_fn);
            coord_p.spawn_scoped(
                &rt_p,
                async move { probe_wireless_battery_snapshot(None).await },
                move |snap| {
                    if seq_done.get() != my_seq {
                        return;
                    }
                    apply_done(&snap);
                },
            );
        })
    };
    *wireless_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_wireless));
    {
        let slot_clear = Rc::clone(&wireless_refresh_slot);
        let seq_clear = wireless_scan_seq;
        wireless_strip.connect_destroy(move |_| {
            seq_clear.set(seq_clear.get().wrapping_add(1));
            if let Ok(mut slot) = slot_clear.try_borrow_mut() {
                slot.take();
            }
        });
    }
    {
        let rw = Rc::clone(&refresh_wireless);
        coord.on_hydrated_once(move || rw());
    }
}
