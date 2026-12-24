//! Signal wiring and Polkit mutation handlers for `"kernel-tunables"`.
//!
//! All async callbacks, confirmation closures, cross-widget pill/spin bindings, and sibling sync
//! hooks capture `WeakTunablesWidgets` / `glib::WeakRef` only so closing or destroying the card
//! releases every GTK widget cleanly without reference cycles.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    KernelTunablesSnapshot, apply_pacman_options_via_polkit, apply_thp_mode_via_polkit,
    apply_vm_tunables_via_polkit, probe_kernel_tunables,
};

use super::clamp_parallel_downloads;
use super::widgets::TunablesWidgets;
use crate::domains::configs_audit::kernel_modules::helpers::{format_thp_confirm_body, thp_badge_copy};
use crate::domains::configs_audit::{ConfigsAuditHooks, PolkitOpError, classify_polkit_error};
use crate::domains::{BadgeKind, DomainCoordinator, confirm_destructive, set_pill_active};
use crate::runtime::StudioRuntime;

pub(super) fn wire_tunables_actions(
    tune_card: &gtk4::Box,
    w: TunablesWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    let weak = w.downgrade();
    let op_busy = Rc::new(Cell::new(false));
    let probed_once = Rc::new(Cell::new(false));

    let sync_controls_sensitivity: Rc<dyn Fn()> = {
        let ro = runtime.read_only_mode;
        let busy_r = Rc::clone(&op_busy);
        let probed_r = Rc::clone(&probed_once);
        let weak_s = weak.clone();
        Rc::new(move || {
            let enabled = !ro && probed_r.get() && !busy_r.get();
            weak_s.apply_sensitivity(enabled);
        })
    };

    let sync_tunables_ui: Rc<dyn Fn(&KernelTunablesSnapshot)> = {
        let weak_u = weak.clone();
        Rc::new(move |snap: &KernelTunablesSnapshot| {
            weak_u.apply_snapshot(snap, loc);
        })
    };
    *hooks.sync_tunables.borrow_mut() = Some(Rc::clone(&sync_tunables_ui));
    {
        let hook_slot = Rc::clone(&hooks.sync_tunables);
        tune_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }

    // Perform initial `probe_kernel_tunables()` off the GTK main thread.
    {
        let sync_init = Rc::clone(&sync_tunables_ui);
        let probed_init = Rc::clone(&probed_once);
        let sens_init = Rc::clone(&sync_controls_sensitivity);
        let weak_init = weak.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_kernel_tunables)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(snap) => {
                    probed_init.set(true);
                    sync_init(&snap);
                    sens_init();
                    weak_init.set_status(
                        tr(
                            loc,
                            "已实时读取当前内核参数与 Pacman 配置，所有改动支持在配置编辑器随时撤销。",
                            "Live kernel parameters and /etc/pacman.conf loaded. All changes create local backups for undo.",
                        ),
                        false,
                    );
                }
                Err(err) => {
                    weak_init.set_header_badge(BadgeKind::Err, tr(loc, "读取失败", "Probe Failed"));
                    let msg = match loc {
                        UiLocale::ZhCn => format!("读取当前内核调优参数失败：{err}"),
                        UiLocale::EnUs => format!("Failed probing kernel tunables: {err}"),
                    };
                    if let Some(vm_lbl) = weak_init.vm_readout_lbl.upgrade() {
                        vm_lbl.set_text(&msg);
                    }
                    weak_init.set_status(&msg, true);
                }
            },
        );
    }

    // Weakly cross-wire ParallelDownloads pill presets <-> spin button.
    for (target_pd, btn) in [
        (5_u32, &w.btn_pd_5),
        (8_u32, &w.btn_pd_8),
        (10_u32, &w.btn_pd_10),
    ] {
        let sp_w = w.pd_spin.downgrade();
        btn.connect_clicked(move |_| {
            if let Some(sp) = sp_w.upgrade() {
                sp.set_value(f64::from(target_pd));
            }
        });
    }
    {
        let b5_w = w.btn_pd_5.downgrade();
        let b8_w = w.btn_pd_8.downgrade();
        let b10_w = w.btn_pd_10.downgrade();
        w.pd_spin.connect_value_changed(move |sp| {
            let val = clamp_parallel_downloads(sp.value());
            if let Some(b5) = b5_w.upgrade() {
                set_pill_active(&b5, val == 5);
            }
            if let Some(b8) = b8_w.upgrade() {
                set_pill_active(&b8, val == 8);
            }
            if let Some(b10) = b10_w.upgrade() {
                set_pill_active(&b10, val == 10);
            }
        });
    }

    // Wire THP buttons with shared `op_busy` guard.
    for (mode, btn) in [
        ("madvise", &w.btn_thp_madvise),
        ("always", &w.btn_thp_always),
        ("never", &w.btn_thp_never),
    ] {
        let rt = runtime.clone();
        let coord_t = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_t = Rc::clone(&sync_controls_sensitivity);
        let busy_t = Rc::clone(&op_busy);
        let hooks_t = hooks.clone();
        let weak_t = weak.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode || busy_t.get() {
                return;
            }
            let mode_owned = mode.to_string();
            let rt_c = rt.clone();
            let coord_c = coord_t.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_t);
            let busy_c = Rc::clone(&busy_t);
            let hooks_c = hooks_t.clone();
            let weak_c = weak_t.clone();
            let body = format_thp_confirm_body(&mode_owned, loc);
            confirm_destructive(
                Some(b),
                tr(loc, "应用透明大页策略", "Apply THP Policy"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    weak_c.set_status(
                        tr(
                            loc,
                            "正在请求管理员鉴权并更新透明大页配置…",
                            "Requesting Polkit authorization to apply THP policy...",
                        ),
                        false,
                    );
                    let weak_done = weak_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_thp_mode_via_polkit(&mode_owned)
                                .await
                                .map_err(classify_polkit_error);
                            let snap_res = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_res)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                                let (bt, bk) = thp_badge_copy(&snap.thp_enabled, loc);
                                weak_done.set_header_badge(bk, bt);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    let msg = tr(
                                        loc,
                                        "透明大页策略已更新并即时生效。",
                                        "Transparent Huge Pages policy updated and applied live.",
                                    );
                                    weak_done.set_status(msg, false);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，透明大页配置保持不变：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; THP configuration unchanged: {detail}"
                                        ),
                                    };
                                    weak_done.set_status(&msg, false);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("应用透明大页策略失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed applying THP policy: {detail}")
                                        }
                                    };
                                    weak_done.set_status(&msg, true);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire VM presets with shared `op_busy` guard.
    let vm_presets = [
        (
            &w.btn_vm_balanced,
            60_u32,
            262_144_u64,
            100_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=262144，vm.vfs_cache_pressure=100）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=262144, vm.vfs_cache_pressure=100) and apply live via Polkit?",
            ),
        ),
        (
            &w.btn_vm_gaming,
            60_u32,
            1_048_576_u64,
            50_u32,
            tr(
                loc,
                "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness=60，vm.max_map_count=1048576，vm.vfs_cache_pressure=50）并立即加载生效。是否继续？",
                "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness=60, vm.max_map_count=1048576, vm.vfs_cache_pressure=50) and apply live via Polkit?",
            ),
        ),
    ];
    for (btn, swappiness, max_map_count, vfs_pressure, body) in vm_presets {
        let rt = runtime.clone();
        let coord_v = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_v = Rc::clone(&sync_controls_sensitivity);
        let busy_v = Rc::clone(&op_busy);
        let hooks_v = hooks.clone();
        let weak_v = weak.clone();
        btn.connect_clicked(move |b| {
            if rt.read_only_mode || busy_v.get() {
                return;
            }
            let rt_c = rt.clone();
            let coord_c = coord_v.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_v);
            let busy_c = Rc::clone(&busy_v);
            let hooks_c = hooks_v.clone();
            let weak_c = weak_v.clone();
            confirm_destructive(
                Some(b),
                tr(loc, "应用虚拟内存预设", "Apply VM Preset"),
                body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    weak_c.set_status(
                        tr(
                            loc,
                            "正在请求管理员鉴权并加载内核内存参数…",
                            "Requesting Polkit authorization to load kernel VM tunables...",
                        ),
                        false,
                    );
                    let weak_done = weak_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_vm_tunables_via_polkit(
                                swappiness,
                                max_map_count,
                                vfs_pressure,
                            )
                            .await
                            .map_err(classify_polkit_error);
                            let snap_opt = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_opt)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    let msg = tr(
                                        loc,
                                        "内存与游戏映射预设已持久化并即时生效。",
                                        "VM and game mapping preset persisted and applied live.",
                                    );
                                    weak_done.set_status(msg, false);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，内核内存参数保持不变：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; VM tunables unchanged: {detail}"
                                        ),
                                    };
                                    weak_done.set_status(&msg, false);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("应用虚拟内存预设失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed applying VM preset: {detail}")
                                        }
                                    };
                                    weak_done.set_status(&msg, true);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    // Wire Pacman apply button with shared `op_busy` guard.
    {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let sync_fn = Rc::clone(&sync_tunables_ui);
        let sens_p = sync_controls_sensitivity;
        let busy_p = op_busy;
        let hooks_p = hooks.clone();
        let weak_p = weak;
        let sp_w = w.pd_spin.downgrade();
        let sw_w = w.pac_color_switch.downgrade();
        w.btn_apply_pac.connect_clicked(move |b| {
            if rt.read_only_mode || busy_p.get() {
                return;
            }
            let (Some(sp_ref), Some(sw_ref)) = (sp_w.upgrade(), sw_w.upgrade()) else {
                return;
            };
            let pd = clamp_parallel_downloads(sp_ref.value());
            let color = sw_ref.is_active();
            let rt_c = rt.clone();
            let coord_c = coord_p.clone();
            let sync_c = Rc::clone(&sync_fn);
            let sens_c = Rc::clone(&sens_p);
            let busy_c = Rc::clone(&busy_p);
            let hooks_c = hooks_p.clone();
            let weak_c = weak_p.clone();
            let body = if loc.is_zh() {
                format!(
                    "将修改 /etc/pacman.conf（并行下载设为 {pd}，彩色输出设为{}），原有文件会自动备份并保留全部软件源与注释。是否继续？",
                    if color { "开启" } else { "关闭" }
                )
            } else {
                format!(
                    "Update /etc/pacman.conf (ParallelDownloads={pd}, Color={}) via Polkit? A local backup is saved first and all repositories/comments are preserved.",
                    if color { "on" } else { "off" }
                )
            };
            confirm_destructive(
                Some(b),
                tr(loc, "应用 Pacman 配置", "Apply Pacman Options"),
                &body,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    sens_c();
                    weak_c.set_status(
                        tr(
                            loc,
                            "正在备份 /etc/pacman.conf 并请求管理员鉴权写入…",
                            "Backing up /etc/pacman.conf and requesting Polkit authorization...",
                        ),
                        false,
                    );
                    let weak_done = weak_c.clone();
                    let coord_done = coord_c.clone();
                    let sync_done = Rc::clone(&sync_c);
                    let sens_done = Rc::clone(&sens_c);
                    let busy_done = Rc::clone(&busy_c);
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_pacman_options_via_polkit(pd, color)
                                .await
                                .map_err(classify_polkit_error);
                            let snap_opt = tokio::task::spawn_blocking(probe_kernel_tunables)
                                .await
                                .ok();
                            (res, snap_opt)
                        },
                        move |(res, snap_opt)| {
                            busy_done.set(false);
                            sens_done();
                            if let Some(ref snap) = snap_opt {
                                sync_done(snap);
                            }
                            match res {
                                Ok(()) => {
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    let msg = tr(
                                        loc,
                                        "已保存 Pacman 并行下载与彩色输出设置。",
                                        "Saved Pacman parallel downloads and color settings.",
                                    );
                                    weak_done.set_status(msg, false);
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，/etc/pacman.conf 未改动：{detail}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; /etc/pacman.conf untouched: {detail}"
                                        ),
                                    };
                                    weak_done.set_status(&msg, false);
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("更新 /etc/pacman.conf 失败：{detail}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed updating /etc/pacman.conf: {detail}")
                                        }
                                    };
                                    weak_done.set_status(&msg, true);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }
}
