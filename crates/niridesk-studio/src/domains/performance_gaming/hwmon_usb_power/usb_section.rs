//! USB peripheral anti-autosuspend row builder and Polkit udev rule wiring for `"perf-usb-power"`.
//!
//! - **What this file owns**: `UsbSectionCtx` and `render_usb_peripherals_section`.
//! - **Does NOT own**: Battery charge limit controls (`battery_section.rs`), `logind` policy
//!   (`usb_power_card.rs`), or `hwmon` sensors (`hwmon_card.rs`).
//! - **Safety boundaries**: Every toggle confirms via `confirm_suggested` /
//!   `confirm_destructive_with_cancel`, reverts switch state on cancel or Polkit error, and
//!   honors `runtime.read_only_mode`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, UsbPeripheralInfo, set_usb_no_autosuspend_via_polkit};

use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, set_badge_state,
    set_pointer,
};
use crate::runtime::StudioRuntime;

use super::helpers::{RefreshWeakSlot, format_polkit_err};

pub(super) struct UsbSectionCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) list_box: gtk4::Box,
    pub(super) count_badge: gtk4::Label,
    pub(super) busy_usb: Rc<Cell<bool>>,
    pub(super) refresh_weak: RefreshWeakSlot,
    pub(super) loc: UiLocale,
}

pub(super) fn render_usb_peripherals_section(ctx: &UsbSectionCtx, devices: &[UsbPeripheralInfo]) {
    let loc = ctx.loc;
    clear_box_children(&ctx.list_box);
    ctx.count_badge.set_text(&match loc {
        UiLocale::ZhCn => format!("{} 台外设", devices.len()),
        UiLocale::EnUs => format!("{} Devices", devices.len()),
    });

    if devices.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未检测到物理 USB 外设。",
            "No physical USB peripherals detected.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        ctx.list_box.append(&empty);
        return;
    }

    for dev in devices {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        info_col.set_hexpand(true);

        let title_txt = if dev.manufacturer.trim().is_empty() {
            dev.product_name.trim().to_string()
        } else {
            format!("{} · {}", dev.manufacturer.trim(), dev.product_name.trim())
        };
        let title_lbl = gtk4::Label::new(Some(&title_txt));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 34);

        let sub_txt = if dev.speed_mbps.trim().is_empty() {
            format!(
                "{}:{} · {}",
                dev.vendor_id, dev.product_id, dev.power_control
            )
        } else {
            format!(
                "{}:{} · {} Mbps · {}",
                dev.vendor_id,
                dev.product_id,
                dev.speed_mbps.trim(),
                dev.power_control
            )
        };
        let sub_lbl = gtk4::Label::new(Some(&sub_txt));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-tabular");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 42);

        info_col.append(&title_lbl);
        info_col.append(&sub_lbl);
        row.append(&info_col);

        let state_badge = gtk4::Label::new(None);
        if dev.persisted_udev_rule {
            set_badge_state(
                &state_badge,
                BadgeKind::Ok,
                tr(loc, "udev 已锁定", "udev Locked"),
            );
        } else if dev.autosuspend_locked_on {
            set_badge_state(
                &state_badge,
                BadgeKind::Accent,
                tr(loc, "常供电", "Power On"),
            );
        } else {
            set_badge_state(
                &state_badge,
                BadgeKind::Neutral,
                tr(loc, "自动休眠", "Autosuspend"),
            );
        }
        row.append(&state_badge);

        let sw_lbl = gtk4::Label::new(Some(tr(loc, "防休眠断连", "Prevent Autosuspend")));
        sw_lbl.add_css_class("nd-caption");
        let locked = dev.autosuspend_locked_on || dev.persisted_udev_rule;
        let sw = gtk4::Switch::builder()
            .active(locked)
            .state(locked)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            sw_lbl.upcast_ref()
        ])]);
        set_pointer(&sw);

        if ctx.runtime.read_only_mode {
            sw.set_sensitive(false);
            sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            let vid = dev.vendor_id.clone();
            let pid = dev.product_id.clone();
            let prod = dev.product_name.clone();
            let rt_run = ctx.runtime.clone();
            let coord_run = ctx.coord.clone();
            let b_flag = Rc::clone(&ctx.busy_usb);
            let slot_c = ctx.refresh_weak.clone();
            let syncing = Rc::new(Cell::new(false));

            sw.connect_state_set(move |switch, desired| {
                if syncing.get() {
                    return glib::Propagation::Proceed;
                }
                if rt_run.read_only_mode || b_flag.get() {
                    return glib::Propagation::Stop;
                }

                let revert_sw = switch.clone();
                let revert_sync = Rc::clone(&syncing);
                let cancel_fn = move || {
                    revert_sync.set(true);
                    revert_sw.set_active(!desired);
                    revert_sw.set_state(!desired);
                    revert_sync.set(false);
                };

                let sw_run = switch.clone();
                let sync_run = Rc::clone(&syncing);
                let vid_run = vid.clone();
                let pid_run = pid.clone();
                let prod_run = prod.clone();
                let rt_exec = rt_run.clone();
                let coord_exec = coord_run.clone();
                let b_exec = Rc::clone(&b_flag);
                let slot_exec = slot_c.clone();

                let exec_fn = move || {
                    if b_exec.replace(true) {
                        return;
                    }
                    sw_run.set_sensitive(false);

                    let vid_bg = vid_run.clone();
                    let pid_bg = pid_run.clone();
                    let prod_fin = prod_run.clone();
                    let sw_fin = sw_run.clone();
                    let sync_fin = sync_run;
                    let b_fin = Rc::clone(&b_exec);
                    let coord_fin = coord_exec.clone();
                    let slot_fin = slot_exec;

                    coord_exec.spawn_scoped(
                        &rt_exec,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                set_usb_no_autosuspend_via_polkit(&vid_bg, &pid_bg, desired)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            b_fin.set(false);
                            sw_fin.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    sync_fin.set(true);
                                    sw_fin.set_active(desired);
                                    sw_fin.set_state(desired);
                                    sync_fin.set(false);
                                    let msg = match (desired, loc) {
                                        (true, UiLocale::ZhCn) => format!(
                                            "已锁定 {prod_fin} 防休眠断连（已写入 udev 规则）。"
                                        ),
                                        (false, UiLocale::ZhCn) => {
                                            format!("已恢复 {prod_fin} 自动休眠节能策略。")
                                        }
                                        (true, UiLocale::EnUs) => format!(
                                            "Locked {prod_fin} against USB autosuspend via udev."
                                        ),
                                        (false, UiLocale::EnUs) => {
                                            format!("Restored USB autosuspend for {prod_fin}.")
                                        }
                                    };
                                    coord_fin.toast(&msg);
                                }
                                Err(ref err) => {
                                    sync_fin.set(true);
                                    sw_fin.set_active(!desired);
                                    sw_fin.set_state(!desired);
                                    sync_fin.set(false);
                                    let msg = format_polkit_err(
                                        err,
                                        "已取消 Polkit 授权，USB 电源策略未变更。",
                                        "Polkit authentication cancelled; USB power unchanged.",
                                        "更新 USB 防休眠规则失败",
                                        "Failed updating USB autosuspend rule",
                                        loc,
                                    );
                                    coord_fin.toast(&msg);
                                }
                            }
                            if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        },
                    );
                };

                if desired {
                    let heading = match loc {
                        UiLocale::ZhCn => format!("锁定 {prod} 防止自动休眠？"),
                        UiLocale::EnUs => format!("Prevent USB autosuspend for {prod}?"),
                    };
                    let body = tr(
                        loc,
                        "将通过 Polkit 写入持久 udev 规则并保持该外设常供电，可随时在此处撤销。",
                        "Writes a persistent udev rule via Polkit to keep this device powered on. Reversible at any time.",
                    );
                    super::super::confirm_suggested(
                        Some(switch),
                        &heading,
                        body,
                        tr(loc, "授权锁定", "Authorize & Lock"),
                        loc,
                        exec_fn,
                        cancel_fn,
                    );
                } else {
                    let heading = match loc {
                        UiLocale::ZhCn => format!("恢复 {prod} 自动休眠节能策略？"),
                        UiLocale::EnUs => format!("Restore USB autosuspend for {prod}?"),
                    };
                    let body = tr(
                        loc,
                        "将通过 Polkit 移除该外设的防休眠规则。无线接收器或音频外设可能出现短暂断连。",
                        "Removes the udev lock via Polkit. Wireless receivers or audio interfaces may briefly disconnect when idle.",
                    );
                    super::super::confirm_destructive_with_cancel(
                        Some(switch),
                        &heading,
                        body,
                        tr(loc, "授权恢复", "Authorize & Restore"),
                        loc,
                        exec_fn,
                        cancel_fn,
                    );
                }
                glib::Propagation::Stop
            });
        }

        row.append(&sw_lbl);
        row.append(&sw);
        ctx.list_box.append(&row);
    }
}
