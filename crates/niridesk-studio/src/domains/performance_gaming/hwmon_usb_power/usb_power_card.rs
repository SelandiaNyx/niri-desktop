//! Card `"perf-usb-power"` (`"power-usb"` sub-tab) orchestrating USB anti-autosuspend, laptop
//! battery charge limits, and `logind` power button / lid close policies.
//!
//! - **What this file owns**: [`build_usb_power_card`] composing `usb_section`, `battery_section`,
//!   and the `logind` policy selector + Polkit Apply flow.
//! - **Does NOT own**: Row-level USB/battery builders (`usb_section.rs`, `battery_section.rs`)
//!   or `hwmon` thermal matrix (`hwmon_card.rs`).
//! - **Safety boundaries**: Breaks `refresh_slot` cycle in `card.connect_destroy`; preserves
//!   unsaved `logind` dropdown selections across unrelated USB/battery refreshes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PowerKeyAction, SystemOpsError, apply_logind_power_policy_via_polkit};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_group_label, build_list, build_list_row,
    build_section_card, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::battery_section::{BatterySectionCtx, render_battery_charge_limit_section};
use super::helpers::{
    RefreshSlot, RefreshWeakSlot, UsbPowerSnapshot, format_polkit_err, probe_usb_power_snapshot,
};
use super::usb_section::{UsbSectionCtx, render_usb_peripherals_section};

/// Build Card `"perf-usb-power"` for Sub-Tab 5 (`"power-usb"`).
pub fn build_usb_power_card(runtime: &StudioRuntime, coord: &DomainCoordinator) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "USB 外设防断连、电池限充与电源键策略",
            "USB Anti-Autosuspend, Battery Limit & Power Policy",
        ),
        Some(tr(
            loc,
            "锁定 USB 外设免受内核自动休眠影响，管理笔记本电池充电上限及 logind 电源键与合盖行为。",
            "Lock USB peripherals against autosuspend via udev, limit laptop battery charging, and configure logind power/lid policies.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新硬件", "Refresh"), false);
    actions.append(&refresh_btn);

    // Section 1: USB Peripheral Anti-Disconnect Manager (default collapsed disclosure)
    let usb_count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    usb_count_badge.add_css_class("nd-badge");
    usb_count_badge.add_css_class("nd-tabular");
    actions.prepend(&usb_count_badge);

    let usb_list_box = build_list();
    let usb_loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    usb_loading_row.add_css_class("nd-row");
    let usb_loading = gtk4::Label::new(Some(tr(
        loc,
        "正在枚举物理 USB 外设与电源控制状态…",
        "Enumerating physical USB peripherals and autosuspend state...",
    )));
    usb_loading.add_css_class("nd-caption");
    usb_loading.set_halign(gtk4::Align::Start);
    usb_loading_row.append(&usb_loading);
    usb_list_box.append(&usb_loading_row);

    let usb_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&usb_list_box)
        .build();
    let usb_disc = build_disclosure(
        tr(
            loc,
            "USB 外设防休眠断连 (udev 持久规则)",
            "USB Peripheral Anti-Autosuspend (udev Rules)",
        ),
        None,
        false,
        &usb_scroller,
    );
    body.append(&usb_disc);

    // Section 2: Laptop Battery Charge Limit (graceful fallback on desktop)
    let bat_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bat_title = build_group_label(tr(
        loc,
        "笔记本电池充电上限保护",
        "Laptop Battery Charge Limit",
    ));
    bat_title.set_hexpand(true);

    let bat_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bat_badge.add_css_class("nd-badge");
    bat_badge.add_css_class("nd-tabular");
    bat_hdr.append(&bat_title);
    bat_hdr.append(&bat_badge);
    body.append(&bat_hdr);

    let bat_content = build_list();
    let bat_init_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    bat_init_row.add_css_class("nd-row");
    let bat_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在检测电源供给与电池充电上限接口…",
        "Probing power supply and battery charge threshold support...",
    )));
    bat_init_lbl.add_css_class("nd-caption");
    bat_init_lbl.set_halign(gtk4::Align::Start);
    bat_init_row.append(&bat_init_lbl);
    bat_content.append(&bat_init_row);
    body.append(&bat_content);

    // Section 3: Hardware Power Button & Lid Policy (`logind`)
    let logind_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let logind_title = build_group_label(tr(
        loc,
        "电源键与笔记本合盖策略 (logind)",
        "Hardware Power Button & Lid Policy (logind)",
    ));
    logind_title.set_hexpand(true);

    let logind_file_badge = gtk4::Label::new(Some(tr(loc, "电源策略", "Power Policy")));
    logind_file_badge.add_css_class("nd-badge");
    logind_file_badge.set_tooltip_text(Some("50-niridesk-power.conf"));
    logind_hdr.append(&logind_title);
    logind_hdr.append(&logind_file_badge);
    body.append(&logind_hdr);

    let action_labels: Vec<&'static str> = PowerKeyAction::ALL
        .iter()
        .map(|a| a.label(loc.is_zh()))
        .collect();

    let logind_list = build_list();
    let pk_row = build_list_row(
        None,
        tr(loc, "电源键按下动作", "Power Button Action"),
        None,
        false,
    );
    let pk_dd = gtk4::DropDown::from_strings(&action_labels);
    pk_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "电源键按下动作",
        "Power Button Action",
    ))]);
    set_pointer(&pk_dd);
    pk_row.trailing.append(&pk_dd);
    logind_list.append(&pk_row.root);

    let lid_row = build_list_row(
        None,
        tr(loc, "笔记本合盖动作", "Laptop Lid Close Action"),
        None,
        false,
    );
    let lid_dd = gtk4::DropDown::from_strings(&action_labels);
    lid_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "笔记本合盖动作",
        "Laptop Lid Close Action",
    ))]);
    set_pointer(&lid_dd);
    lid_row.trailing.append(&lid_dd);
    logind_list.append(&lid_row.root);

    let apply_logind_btn = gtk4::Button::with_label(tr(loc, "应用电源策略", "Apply Power Policy"));
    apply_logind_btn.add_css_class("nd-action-primary");
    apply_logind_btn.set_valign(gtk4::Align::Center);
    set_pointer(&apply_logind_btn);
    if runtime.read_only_mode {
        pk_dd.set_sensitive(false);
        lid_dd.set_sensitive(false);
        apply_logind_btn.set_sensitive(false);
        apply_logind_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let logind_action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    logind_action_row.add_css_class("nd-row");
    let logind_note = gtk4::Label::new(Some(tr(
        loc,
        "通过 Polkit 写入独立配置 50-niridesk-power.conf 并平滑重载 logind，不会中断当前桌面会话。",
        "Writes isolated drop-in 50-niridesk-power.conf via Polkit and reloads logind without terminating your session.",
    )));
    logind_note.add_css_class("nd-caption");
    logind_note.set_halign(gtk4::Align::Start);
    logind_note.set_xalign(0.0);
    logind_note.set_hexpand(true);
    logind_note.set_wrap(true);
    logind_action_row.append(&logind_note);
    logind_action_row.append(&apply_logind_btn);
    logind_list.append(&logind_action_row);
    body.append(&logind_list);

    // Async state hydration & Polkit wiring
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_weak: RefreshWeakSlot = Rc::downgrade(&refresh_slot);
    let busy_usb = Rc::new(Cell::new(false));
    let busy_bat = Rc::new(Cell::new(false));
    let busy_logind = Rc::new(Cell::new(false));
    // Track whether `logind` dropdowns should be hydrated from the next probe snapshot so
    // background USB/battery refreshes never clobber unsaved dropdown selections.
    let should_sync_logind = Rc::new(Cell::new(true));

    let usb_ctx = Rc::new(UsbSectionCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        list_box: usb_list_box,
        count_badge: usb_count_badge.clone(),
        busy_usb,
        refresh_weak: refresh_weak.clone(),
        loc,
    });
    let bat_ctx = Rc::new(BatterySectionCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        content_box: bat_content,
        badge: bat_badge,
        busy_bat,
        refresh_weak: refresh_weak.clone(),
        loc,
    });

    let apply_snapshot: Rc<dyn Fn(&UsbPowerSnapshot)> = {
        let usb_c = Rc::clone(&usb_ctx);
        let bat_c = Rc::clone(&bat_ctx);
        let pk_w = pk_dd.downgrade();
        let lid_w = lid_dd.downgrade();
        let sync_logind_r = Rc::clone(&should_sync_logind);

        Rc::new(move |snap: &UsbPowerSnapshot| {
            render_usb_peripherals_section(&usb_c, &snap.usb_devices);
            render_battery_charge_limit_section(&bat_c, snap);

            // Sync `logind` Dropdowns only on initial load or after an explicit save so unrelated
            // USB/battery refreshes do not clobber unsaved selections.
            if sync_logind_r.replace(false) {
                if let Some(pk) = pk_w.upgrade()
                    && let Some(idx) = PowerKeyAction::ALL
                        .iter()
                        .position(|a| *a == snap.power_hw.handle_power_key)
                {
                    pk.set_selected(idx as u32);
                }
                if let Some(lid) = lid_w.upgrade()
                    && let Some(idx) = PowerKeyAction::ALL
                        .iter()
                        .position(|a| *a == snap.power_hw.handle_lid_switch)
                {
                    lid.set_selected(idx as u32);
                }
            }
        })
    };

    // Weak button/badge refs break `refresh_btn -> clicked -> run_refresh -> refresh_btn`.
    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_w = refresh_btn.downgrade();
        let usb_cb_w = usb_count_badge.downgrade();
        Rc::new(move || {
            if let Some(btn) = btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            let apply_done = Rc::clone(&apply_fn);
            let btn_fin = btn_w.clone();
            let usb_cb_fin = usb_cb_w.clone();
            let coord_fin = coord_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_usb_power_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn) = btn_fin.upgrade() {
                        btn.set_sensitive(true);
                    }
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            if let Some(cb) = usb_cb_fin.upgrade() {
                                set_badge_state(
                                    &cb,
                                    BadgeKind::Err,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                            }
                            coord_fin.toast(&match loc {
                                UiLocale::ZhCn => format!("刷新 USB 与电源状态失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed probing USB & power state: {err}")
                                }
                            });
                        }
                    }
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            if let Ok(mut s) = slot_clear.try_borrow_mut() {
                *s = None;
            }
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    // Wire Apply `logind` Power Policy button
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let pk_w = pk_dd;
        let lid_w = lid_dd;
        let b_flag = Rc::clone(&busy_logind);
        let sync_logind_w = should_sync_logind;
        let slot_c = refresh_weak;

        apply_logind_btn.connect_clicked(move |btn| {
            if rt_run.read_only_mode || b_flag.get() {
                return;
            }
            let pk_action = PowerKeyAction::ALL
                .get(pk_w.selected() as usize)
                .copied()
                .unwrap_or(PowerKeyAction::Poweroff);
            let lid_action = PowerKeyAction::ALL
                .get(lid_w.selected() as usize)
                .copied()
                .unwrap_or(PowerKeyAction::Suspend);

            let heading = match loc {
                UiLocale::ZhCn => "应用新的电源键与合盖策略？".to_string(),
                UiLocale::EnUs => "Apply new power button & lid policy?".to_string(),
            };
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "电源键将设为「{}」，合盖动作将设为「{}」。将通过 Polkit 写入 50-niridesk-power.conf 并平滑重载 logind。",
                    pk_action.label(true),
                    lid_action.label(true)
                ),
                UiLocale::EnUs => format!(
                    "Power button: {}, Lid close: {}. Writes 50-niridesk-power.conf via Polkit and reloads logind without ending your session.",
                    pk_action.label(false),
                    lid_action.label(false)
                ),
            };
            let btn_exec = btn.clone();
            let rt_exec = rt_run.clone();
            let coord_exec = coord_run.clone();
            let b_exec = Rc::clone(&b_flag);
            let sync_exec = Rc::clone(&sync_logind_w);
            let slot_exec = slot_c.clone();

            super::super::confirm_suggested(
                Some(btn),
                &heading,
                &body,
                tr(loc, "授权并应用", "Authorize & Apply"),
                loc,
                move || {
                    if b_exec.replace(true) {
                        return;
                    }
                    btn_exec.set_sensitive(false);
                    let btn_fin = btn_exec.clone();
                    let b_fin = Rc::clone(&b_exec);
                    let coord_fin = coord_exec.clone();
                    let sync_fin = sync_exec;
                    let slot_fin = slot_exec;

                    coord_exec.spawn_scoped(
                        &rt_exec,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                apply_logind_power_policy_via_polkit(pk_action, lid_action)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            b_fin.set(false);
                            btn_fin.set_sensitive(true);
                            match res {
                                Ok(()) => {
                                    sync_fin.set(true);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已应用 logind 电源策略：电源键「{}」，合盖「{}」。",
                                            pk_action.label(true),
                                            lid_action.label(true)
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Applied logind policy: Power Key = {}, Lid Close = {}.",
                                            pk_action.label(false),
                                            lid_action.label(false)
                                        ),
                                    };
                                    coord_fin.toast(&msg);
                                }
                                Err(ref err) => {
                                    let msg = format_polkit_err(
                                        err,
                                        "已取消 Polkit 授权，logind 电源策略未变更。",
                                        "Polkit authentication cancelled; logind power policy unchanged.",
                                        "应用 logind 电源策略失败",
                                        "Failed applying logind power policy",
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
                },
                || {},
            );
        });
    }

    run_refresh();
    card
}
