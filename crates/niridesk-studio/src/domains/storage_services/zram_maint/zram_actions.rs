//! Polkit-authenticated apply-ZRAM and maintenance-guard toggle handlers with confirmation dialogs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, apply_zram_config_via_polkit, probe_power_hardware_status,
    toggle_system_maintenance_unit_via_polkit,
};

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

use super::super::{confirm_destructive_with_cancel, confirm_suggested};
use super::card::ZramStatusApplier;
use super::helpers::{is_zram_generator_installed, probe_active_zram_devices};

/// Wire the Apply ZRAM Config button with a confirmation dialog and background Polkit call.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_apply_zram_button(
    apply_zram_btn: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    selected_size: &Rc<RefCell<String>>,
    selected_algo: &Rc<RefCell<String>>,
    status_lbl: &gtk4::Label,
    apply_status: &ZramStatusApplier,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let sel_sz = Rc::clone(selected_size);
    let sel_al = Rc::clone(selected_algo);
    let st_lbl = status_lbl.clone();
    let applier = Rc::clone(apply_status);

    apply_zram_btn.connect_clicked(move |btn| {
        if rt.read_only_mode {
            return;
        }
        let expr = sel_sz.borrow().clone();
        let algo = sel_al.borrow().clone();
        let heading = tr(loc, "应用 ZRAM 内存压缩配置？", "Apply ZRAM Configuration?");
        let body = match loc {
            UiLocale::ZhCn => format!(
                "将通过 Polkit 授权写入 /etc/systemd/zram-generator.conf（容量：{expr}，算法：{algo}），并自动备份原配置。是否继续？"
            ),
            UiLocale::EnUs => format!(
                "Requests Polkit authorization to update /etc/systemd/zram-generator.conf (size: {expr}, algorithm: {algo}) with automatic backup. Continue?"
            ),
        };
        let btn_run = btn.clone();
        let rt_run = rt.clone();
        let coord_run = coord_c.clone();
        let st_run = st_lbl.clone();
        let applier_run = Rc::clone(&applier);

        confirm_suggested(
            Some(btn),
            heading,
            &body,
            tr(loc, "授权应用", "Authorize & Apply"),
            loc,
            move || {
                btn_run.set_sensitive(false);
                st_run.remove_css_class("error");
                st_run.set_text(tr(
                    loc,
                    "正在请求系统鉴权并写入 ZRAM 配置…",
                    "Requesting Polkit authentication to apply ZRAM configuration...",
                ));

                let btn_done = btn_run.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let st_done = st_run.clone();
                let applier_done = Rc::clone(&applier_run);
                let expr_bg = expr.clone();
                let algo_bg = algo.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let res = apply_zram_config_via_polkit(&expr_bg, &algo_bg).map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            });
                            let probed = probe_power_hardware_status();
                            let gen_ok = is_zram_generator_installed();
                            let devs = probe_active_zram_devices();
                            (res, probed, gen_ok, devs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                    },
                    move |join_res| {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                        let (res, probed, gen_ok, devs) = match join_res {
                            Ok(tuple) => tuple,
                            Err(err) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("ZRAM 后台任务异常：{err}"),
                                    UiLocale::EnUs => format!("ZRAM task error: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                                return;
                            }
                        };
                        applier_done(&probed, gen_ok, &devs);
                        match res {
                            Ok(()) => {
                                st_done.remove_css_class("error");
                                let msg = if gen_ok {
                                    tr(
                                        loc,
                                        "已写入 /etc/systemd/zram-generator.conf 并触发重载。",
                                        "Applied /etc/systemd/zram-generator.conf and reloaded ZRAM.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                                        "Saved /etc/systemd/zram-generator.conf; install zram-generator to activate.",
                                    )
                                };
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((true, _)) => {
                                st_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，ZRAM 配置保持不变。",
                                    "Polkit authorization cancelled; ZRAM config unchanged.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((false, err)) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("应用 ZRAM 配置失败：{err}"),
                                    UiLocale::EnUs => format!("Failed applying ZRAM config: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
            || {},
        );
    });
}

/// Wire Maintenance Guard switches (`systemd-oomd.service`, `fstrim.timer`) with confirmation.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_maintenance_switches(
    oomd_switch: gtk4::Switch,
    fstrim_switch: gtk4::Switch,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    updating_switches: &Rc<Cell<bool>>,
    status_lbl: &gtk4::Label,
    apply_status: &ZramStatusApplier,
    loc: UiLocale,
) {
    for (sw, unit, zh_name, en_name) in [
        (
            oomd_switch,
            "systemd-oomd.service",
            "内存溢出防卡死保护",
            "OOM Freeze Protection",
        ),
        (
            fstrim_switch,
            "fstrim.timer",
            "固态硬盘每周自动 TRIM",
            "Weekly SSD TRIM",
        ),
    ] {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard = Rc::clone(updating_switches);
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(apply_status);
        let unit_label = tr(loc, zh_name, en_name);

        sw.connect_state_set(move |sw_w, want| {
            if guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            let heading = match (want, loc) {
                (true, UiLocale::ZhCn) => format!("启用 {unit_label}？"),
                (false, UiLocale::ZhCn) => format!("停用 {unit_label}？"),
                (true, UiLocale::EnUs) => format!("Enable {unit_label}?"),
                (false, UiLocale::EnUs) => format!("Disable {unit_label}?"),
            };
            let body = match loc {
                UiLocale::ZhCn => format!("将通过 Polkit 管理员鉴权切换系统单元 {unit} 的运行与开机自启状态。是否继续？"),
                UiLocale::EnUs => format!("Requests Polkit authorization to toggle system unit {unit}. Continue?"),
            };
            let accept = if want {
                tr(loc, "授权启用", "Authorize & Enable")
            } else {
                tr(loc, "授权停用", "Authorize & Disable")
            };
            let sw_run = sw_w.clone();
            let sw_cancel = sw_w.clone();
            let guard_cancel = Rc::clone(&guard);
            let rt_run = rt.clone();
            let coord_run = coord_c.clone();
            let st_run = st_lbl.clone();
            let applier_run = Rc::clone(&applier);

            let do_toggle = move || {
                sw_run.set_sensitive(false);
                st_run.remove_css_class("error");
                st_run.set_text(&match loc {
                    UiLocale::ZhCn => format!("正在请求鉴权以切换 {unit}…"),
                    UiLocale::EnUs => format!("Requesting authentication to toggle {unit}..."),
                });

                let sw_done = sw_run.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let st_done = st_run.clone();
                let applier_done = Rc::clone(&applier_run);

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let res = toggle_system_maintenance_unit_via_polkit(unit, want).map_err(|e| {
                                (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string())
                            });
                            let probed = probe_power_hardware_status();
                            let gen_ok = is_zram_generator_installed();
                            let devs = probe_active_zram_devices();
                            (res, probed, gen_ok, devs)
                        })
                        .await
                        .map_err(|e| e.to_string())
                    },
                    move |join_res| {
                        sw_done.set_sensitive(!rt_done.read_only_mode);
                        let (res, probed, gen_ok, devs) = match join_res {
                            Ok(tuple) => tuple,
                            Err(err) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("切换 {unit_label} 后台任务异常：{err}"),
                                    UiLocale::EnUs => format!("Maintenance task error for {unit_label}: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                                return;
                            }
                        };
                        applier_done(&probed, gen_ok, &devs);
                        match res {
                            Ok(()) => {
                                st_done.remove_css_class("error");
                                let msg = match (want, loc) {
                                    (true, UiLocale::ZhCn) => format!("已开启 {unit_label}"),
                                    (false, UiLocale::ZhCn) => format!("已关闭 {unit_label}"),
                                    (true, UiLocale::EnUs) => format!("Enabled {unit_label}"),
                                    (false, UiLocale::EnUs) => format!("Disabled {unit_label}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((true, _)) => {
                                st_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，服务状态保持不变。",
                                    "Polkit authorization cancelled; maintenance unit unchanged.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((false, err)) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("切换 {unit_label} 失败：{err}"),
                                    UiLocale::EnUs => format!("Failed toggling {unit_label}: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            };
            let on_cancel = move || {
                guard_cancel.set(true);
                sw_cancel.set_active(!want);
                sw_cancel.set_state(!want);
                guard_cancel.set(false);
            };
            if want {
                confirm_suggested(Some(sw_w), &heading, &body, accept, loc, do_toggle, on_cancel);
            } else {
                confirm_destructive_with_cancel(
                    Some(sw_w),
                    &heading,
                    &body,
                    accept,
                    loc,
                    do_toggle,
                    on_cancel,
                );
            }
            glib::Propagation::Stop
        });
    }
}
