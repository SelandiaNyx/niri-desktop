//! Probe UI updater, Polkit udev rule installer, and read-only rescan wiring for RGB card.
//!
//! What this file owns:
//! - Building the shared `apply_probe_to_ui` closure holding ONLY `glib::WeakRef` widget handles
//!   (breaking `install_udev_btn -> connect_clicked -> apply_probe_to_ui -> install_udev_btn`).
//! - Wiring Polkit `65-niridesk-rgb.rules` installation, read-only rescan, and initial probe.
//!
//! What this file does NOT own: ENE ARGB UI (`ene_section.rs`) or Razer controls
//! (`rgb_razer_section.rs`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, HidrawDeviceInfo, RgbError, probe_hidraw_devices};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    format_ene_status_badge, format_razer_battery_badge, format_razer_status_badge,
    format_rgb_error_copy, format_rgb_summary_badge, sanitize_rgb_display_text,
    select_ene_argb_device, select_razer_control_device,
};
use crate::domains::{DomainCoordinator, confirm_action, set_badge_state};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) fn needs_udev_rule(ene: Option<AccessStatus>, rz: Option<AccessStatus>) -> bool {
    matches!(
        ene,
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    ) || matches!(
        rz,
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    )
}

pub(super) struct ProbeUiHandles {
    pub(super) summary_badge: gtk4::Label,
    pub(super) ene_status_badge: gtk4::Label,
    pub(super) razer_status_badge: gtk4::Label,
    pub(super) razer_batt_badge: gtk4::Label,
    pub(super) razer_udev_hint: gtk4::Label,
    pub(super) ene_box: gtk4::Box,
    pub(super) razer_box: gtk4::Box,
    pub(super) empty_hw_box: gtk4::Box,
    pub(super) sync_theme_btn: gtk4::Button,
    pub(super) apply_ene_btn: gtk4::Button,
    pub(super) read_razer_btn: gtk4::Button,
    pub(super) apply_razer_btn: gtk4::Button,
    pub(super) install_udev_btn: gtk4::Button,
    pub(super) rescan_btn: gtk4::Button,
    pub(super) ene_dev_path: Rc<RefCell<Option<PathBuf>>>,
    pub(super) ene_access: Rc<Cell<Option<AccessStatus>>>,
    pub(super) razer_dev_path: Rc<RefCell<Option<PathBuf>>>,
    pub(super) razer_access: Rc<Cell<Option<AccessStatus>>>,
    pub(super) trigger_razer_read: Rc<dyn Fn(bool)>,
}

pub(super) fn wire_probe_and_udev_controls(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    h: ProbeUiHandles,
    loc: UiLocale,
) {
    type ProbeUiApplier = Rc<dyn Fn(&[HidrawDeviceInfo], bool)>;
    let apply_probe_to_ui: ProbeUiApplier = {
        let sum_b_w = h.summary_badge.downgrade();
        let ene_b_w = h.ene_status_badge.downgrade();
        let rz_b_w = h.razer_status_badge.downgrade();
        let batt_b_w = h.razer_batt_badge.downgrade();
        let udev_h_w = h.razer_udev_hint.downgrade();
        let ene_section_w = h.ene_box.downgrade();
        let rz_section_w = h.razer_box.downgrade();
        let empty_section_w = h.empty_hw_box.downgrade();
        let ene_p = Rc::clone(&h.ene_dev_path);
        let ene_acc_u = Rc::clone(&h.ene_access);
        let rz_p = Rc::clone(&h.razer_dev_path);
        let rz_acc = Rc::clone(&h.razer_access);
        let sync_ene_w = h.sync_theme_btn.downgrade();
        let apply_ene_w = h.apply_ene_btn.downgrade();
        let read_rz_w = h.read_razer_btn.downgrade();
        let apply_rz_w = h.apply_razer_btn.downgrade();
        let udev_btn_w = h.install_udev_btn.downgrade();
        let read_fn = Rc::clone(&h.trigger_razer_read);
        let ro_mode = runtime.read_only_mode;
        Rc::new(move |devices: &[HidrawDeviceInfo], auto_read_battery: bool| {
            if let Some(sum_b) = sum_b_w.upgrade() {
                let (sk, st) = format_rgb_summary_badge(Some(devices), loc);
                set_badge_state(&sum_b, sk, &st);
            }

            let ene = select_ene_argb_device(devices);
            *ene_p.borrow_mut() = ene.map(|d| d.dev_path.clone());
            let e_acc = ene.map(|d| d.permissions.status);
            ene_acc_u.set(e_acc);
            let ene_writable = !ro_mode && e_acc == Some(AccessStatus::ReadWrite);
            if let Some(b) = sync_ene_w.upgrade() {
                b.set_sensitive(ene_writable);
            }
            if let Some(b) = apply_ene_w.upgrade() {
                b.set_sensitive(ene_writable);
            }
            if let Some(ene_b) = ene_b_w.upgrade() {
                let (ek, et, etip) = format_ene_status_badge(ene, loc);
                set_badge_state(&ene_b, ek, &et);
                ene_b.set_tooltip_text(Some(&etip));
            }
            if let Some(sec) = ene_section_w.upgrade() {
                sec.set_visible(ene.is_some());
            }

            let razer = select_razer_control_device(devices);
            *rz_p.borrow_mut() = razer.map(|d| d.dev_path.clone());
            let acc = razer.map(|d| d.permissions.status);
            rz_acc.set(acc);
            let rz_writable = !ro_mode && acc == Some(AccessStatus::ReadWrite);
            if let Some(b) = read_rz_w.upgrade() {
                b.set_sensitive(rz_writable);
            }
            if let Some(b) = apply_rz_w.upgrade() {
                b.set_sensitive(rz_writable);
            }
            if let Some(rz_b) = rz_b_w.upgrade() {
                let (rk, rt_txt, rtip) = format_razer_status_badge(razer, loc);
                set_badge_state(&rz_b, rk, &rt_txt);
                rz_b.set_tooltip_text(Some(&rtip));
            }
            if let Some(sec) = rz_section_w.upgrade() {
                sec.set_visible(razer.is_some());
            }
            if let Some(sec) = empty_section_w.upgrade() {
                sec.set_visible(ene.is_none() && razer.is_none());
            }

            if let Some(ub) = udev_btn_w.upgrade() {
                ub.set_visible(needs_udev_rule(e_acc, acc));
                ub.set_sensitive(!ro_mode);
            }
            if let Some(uh) = udev_h_w.upgrade() {
                uh.set_visible(matches!(
                    acc,
                    Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
                ));
            }
            if let Some(batt_b) = batt_b_w.upgrade() {
                let (bk, bt) = format_razer_battery_badge(None, acc, loc);
                set_badge_state(&batt_b, bk, &bt);
                batt_b.set_visible(razer.is_some());
            }

            if auto_read_battery && rz_writable {
                read_fn(false);
            }
        })
    };

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        h.install_udev_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(loc, "安装外设 udev 权限规则", "Install Peripheral udev Rule");
            let body = tr(
                loc,
                "通过 Polkit 写入 /etc/udev/rules.d/65-niridesk-rgb.rules 并重新加载 udev，使当前登录用户可直接控制主板 ARGB 与 Razer 鼠标。",
                "Authorize via Polkit to write /etc/udev/rules.d/65-niridesk-rgb.rules and reload udev so your user can control ARGB lighting and Razer mouse settings directly.",
            );
            let accept = tr(loc, "授权并安装", "Authorize & Install");
            let btn_w = btn.downgrade();
            let rt_c = rt.clone();
            let coord_cf = coord_c.clone();
            let apply_cf = Rc::clone(&apply_probe);
            confirm_action(Some(btn), heading, body, accept, move || {
                if let Some(b) = btn_w.upgrade() {
                    b.set_sensitive(false);
                }
                let btn_done_w = btn_w.clone();
                let rt_done = rt_c.clone();
                let coord_done = coord_cf.clone();
                let apply_done = Rc::clone(&apply_cf);
                coord_cf.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = tokio::task::spawn_blocking(
                            niridesk_sys::hardware_control::install_rgb_udev_rule,
                        )
                        .await
                        .map_err(|e| niridesk_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        res?;
                        let devices = tokio::task::spawn_blocking(probe_hidraw_devices)
                            .await
                            .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                            .map_err(|e| niridesk_sys::SystemOpsError::CommandFailed(e.to_string()))?;
                        Ok::<_, niridesk_sys::SystemOpsError>(devices)
                    },
                    move |res| {
                        if let Some(b) = btn_done_w.upgrade() {
                            b.set_sensitive(!rt_done.read_only_mode);
                        }
                        match res {
                            Ok(devices) => {
                                apply_done(&devices, true);
                                coord_done.toast(tr(
                                    loc,
                                    "已安装 65-niridesk-rgb.rules 并重载 udev，外设控制已解锁。",
                                    "Installed 65-niridesk-rgb.rules and reloaded udev; peripheral controls unlocked.",
                                ));
                            }
                            Err(niridesk_sys::SystemOpsError::PermissionDenied(_)) => {
                                coord_done.toast(tr(
                                    loc,
                                    "已取消系统授权，权限规则未更改。",
                                    "Authorization cancelled; udev rules unchanged.",
                                ));
                            }
                            Err(err) => {
                                let safe = sanitize_rgb_display_text(&err.to_string(), 240);
                                coord_done.toast(&match loc {
                                    UiLocale::ZhCn => format!("安装 udev 权限规则失败：{safe}"),
                                    UiLocale::EnUs => format!("Failed installing udev rule: {safe}"),
                                });
                            }
                        }
                    },
                );
            });
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apply_probe = Rc::clone(&apply_probe_to_ui);
        h.rescan_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done_w = btn.downgrade();
            let apply_done = Rc::clone(&apply_probe);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_hidraw_devices)
                        .await
                        .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
                },
                move |res| {
                    if let Some(b) = btn_done_w.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok(devices) => {
                            apply_done(&devices, true);
                            coord_done.toast(tr(
                                loc,
                                "已重新扫描硬件灯效与外设状态。",
                                "Rescanned hardware lighting and peripheral devices.",
                            ));
                        }
                        Err(err) => {
                            coord_done.toast(&format_rgb_error_copy(&err, loc));
                        }
                    }
                },
            );
        });
    }

    if initial.hidraw_devices.is_none() {
        let apply_done = Rc::clone(&apply_probe_to_ui);
        let coord_probe = coord.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_hidraw_devices)
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| match res {
                Ok(devices) => apply_done(&devices, true),
                Err(err) => coord_probe.toast(&format_rgb_error_copy(&err, loc)),
            },
        );
    } else if !runtime.read_only_mode && h.razer_access.get() == Some(AccessStatus::ReadWrite) {
        (h.trigger_razer_read)(false);
    }
}
