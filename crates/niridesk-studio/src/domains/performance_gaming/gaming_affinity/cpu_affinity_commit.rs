//! Async CPU core affinity commit handler (user prefs, live `/proc` PID re-pinning, and
//! Polkit-backed `Waydroid` container/sub-app `cgroup v2 cpuset` pinning).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTopologyInfo, DesktopAppEntry, SystemOpsError, WaydroidAffinityOutcome,
    apply_cpu_affinity_to_pids, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, format_linux_cpulist,
    set_cpu_affinity_pref, state_root_dir,
};

use super::cpu_affinity_popover::format_cpu_binding_button_label;
use crate::domains::{BadgeKind, DesktopAppIndex, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) struct CpuCommitCtx<'a> {
    pub(super) menu_btn: &'a gtk4::MenuButton,
    pub(super) popover: &'a gtk4::Popover,
    pub(super) app: &'a DesktopAppEntry,
    pub(super) app_title: &'a str,
    pub(super) cpu_prefs: &'a Rc<RefCell<HashMap<String, Vec<u32>>>>,
    pub(super) topo: &'a Rc<CpuTopologyInfo>,
    pub(super) app_index: &'a Rc<DesktopAppIndex>,
    pub(super) rt: &'a StudioRuntime,
    pub(super) card_badge: &'a gtk4::Label,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) is_waydroid_container: bool,
    pub(super) waydroid_subapp_pkg: Option<String>,
    pub(super) loc: UiLocale,
}

enum CpuCommitReport {
    Native {
        saved: Option<Vec<u32>>,
        procs_ok: usize,
        threads_ok: usize,
    },
    WaydroidContainer {
        saved: Option<Vec<u32>>,
        outcome: WaydroidAffinityOutcome,
        host_procs_ok: usize,
    },
    WaydroidSubapp {
        saved: Option<Vec<u32>>,
        pinned_procs: usize,
    },
}

enum CpuCommitError {
    Cancelled,
    Failed(String),
}

/// Canonicalize a user CPU selection against the host's online CPU IDs (order-independent and
/// deduplicated on both sides), collapsing empty or all-online selections to `None` ("Auto").
pub(super) fn normalize_cpu_binding(
    new_cpus_opt: Option<Vec<u32>>,
    all_online_ids: &[u32],
) -> Option<Vec<u32>> {
    let mut online_sorted = all_online_ids.to_vec();
    online_sorted.sort_unstable();
    online_sorted.dedup();
    new_cpus_opt.and_then(|mut list| {
        list.sort_unstable();
        list.dedup();
        if list.is_empty() || (!online_sorted.is_empty() && list == online_sorted) {
            None
        } else {
            Some(list)
        }
    })
}

pub(super) fn build_cpu_commit_binding(ctx: CpuCommitCtx<'_>) -> Rc<dyn Fn(Option<Vec<u32>>)> {
    let mb_w = ctx.menu_btn.downgrade();
    let pop_w = ctx.popover.downgrade();
    let desktop_id = ctx.app.desktop_id.clone();
    let app_name = ctx.app_title.to_string();
    let prefs_r = Rc::clone(ctx.cpu_prefs);
    let topo_r = Rc::clone(ctx.topo);
    let idx_r = Rc::clone(ctx.app_index);
    let rt_c = ctx.rt.clone();
    let badge_c = ctx.card_badge.downgrade();
    let coord_c = ctx.coord.clone();
    let subapp_pkg_c = ctx.waydroid_subapp_pkg;
    let is_waydroid_container = ctx.is_waydroid_container;
    let loc = ctx.loc;

    let commit_binding: Rc<dyn Fn(Option<Vec<u32>>)> = Rc::new(move |new_cpus_opt: Option<Vec<u32>>| {
            if rt_c.read_only_mode {
                return;
            }
            let effective_opt = normalize_cpu_binding(new_cpus_opt, &topo_r.all_online_ids);

            if let Some(pop) = pop_w.upgrade() {
                pop.popdown();
            }
            let id_bg = desktop_id.clone();
            let app_bg = app_name.clone();
            let idx_bg = (*idx_r).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| topo_r.all_online_ids.clone());
            let save_opt = effective_opt;
            let subapp_bg = subapp_pkg_c.clone();
            let mb_fin = mb_w.clone();
            let prefs_fin = Rc::clone(&prefs_r);
            let topo_fin = Rc::clone(&topo_r);
            let id_fin = desktop_id.clone();
            let badge_fin = badge_c.clone();
            let coord_fin = coord_c.clone();
            let rt_exec = rt_c.clone();
            let coord_exec = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            let needs_polkit = is_waydroid_container || subapp_bg.is_some();
            let execute_commit = move || {
                if let Some(badge) = badge_fin.upgrade() {
                    set_badge_state(
                        &badge,
                        BadgeKind::Neutral,
                        tr(loc, "应用中…", "Applying..."),
                    );
                }
                let badge_done = badge_fin.clone();
                coord_exec.spawn_scoped(
                    &rt_exec,
                    async move {
                        let _guard = lock.lock().await;
                        tokio::task::spawn_blocking(
                            move || -> Result<CpuCommitReport, CpuCommitError> {
                                if is_waydroid_container {
                                    let outcome = apply_waydroid_container_cpu_affinity(
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| match e {
                                        SystemOpsError::PermissionDenied(_) => {
                                            CpuCommitError::Cancelled
                                        }
                                        other => CpuCommitError::Failed(other.to_string()),
                                    })?;
                                    set_cpu_affinity_pref(
                                        &state_root_dir(),
                                        &id_bg,
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| CpuCommitError::Failed(e.to_string()))?;

                                    let mut sampler = niridesk_sys::ProcessSampler::new();
                                    let running = sampler.sample_all_processes();
                                    let host_pids: Vec<i32> = running
                                        .iter()
                                        .filter(|p| {
                                            p.owned_by_current_user
                                                && idx_bg.resolve_desktop_id_for_process(p)
                                                    == Some(id_bg.as_str())
                                        })
                                        .map(|p| p.pid)
                                        .collect();
                                    let (host_procs_ok, _) =
                                        if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                            apply_cpu_affinity_to_pids(
                                                &host_pids,
                                                &live_target_cpus,
                                            )
                                        } else {
                                            (0, 0)
                                        };
                                    return Ok(CpuCommitReport::WaydroidContainer {
                                        saved: save_opt,
                                        outcome,
                                        host_procs_ok,
                                    });
                                }

                                if let Some(ref android_pkg) = subapp_bg {
                                    let mut sampler = niridesk_sys::ProcessSampler::new();
                                    let running = sampler.sample_all_processes();
                                    let pkg_lower = android_pkg.to_ascii_lowercase();
                                    let matched_pids: Vec<i32> = running
                                        .iter()
                                        .filter(|p| {
                                            let first = p
                                                .cmdline
                                                .split_whitespace()
                                                .next()
                                                .unwrap_or("")
                                                .to_ascii_lowercase();
                                            first == pkg_lower
                                                || first.starts_with(&format!("{pkg_lower}:"))
                                                || idx_bg.resolve_desktop_id_for_process(p)
                                                    == Some(id_bg.as_str())
                                        })
                                        .map(|p| p.pid)
                                        .collect();
                                    let pinned_procs =
                                        if !matched_pids.is_empty() && !live_target_cpus.is_empty()
                                        {
                                            apply_privileged_pids_cpu_affinity(
                                                &matched_pids,
                                                &live_target_cpus,
                                            )
                                            .map_err(|e| match e {
                                                SystemOpsError::PermissionDenied(_) => {
                                                    CpuCommitError::Cancelled
                                                }
                                                other => CpuCommitError::Failed(other.to_string()),
                                            })?
                                        } else {
                                            0
                                        };
                                    set_cpu_affinity_pref(
                                        &state_root_dir(),
                                        &id_bg,
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| CpuCommitError::Failed(e.to_string()))?;
                                    return Ok(CpuCommitReport::WaydroidSubapp {
                                        saved: save_opt,
                                        pinned_procs,
                                    });
                                }

                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &id_bg,
                                    save_opt.as_deref(),
                                )
                                .map_err(|e| CpuCommitError::Failed(e.to_string()))?;

                                let mut sampler = niridesk_sys::ProcessSampler::new();
                                let running = sampler.sample_all_processes();
                                let matched_pids: Vec<i32> = running
                                    .iter()
                                    .filter(|p| {
                                        p.owned_by_current_user
                                            && idx_bg.resolve_desktop_id_for_process(p)
                                                == Some(id_bg.as_str())
                                    })
                                    .map(|p| p.pid)
                                    .collect();
                                let (procs_ok, threads_ok) =
                                    if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                        apply_cpu_affinity_to_pids(
                                            &matched_pids,
                                            &live_target_cpus,
                                        )
                                    } else {
                                        (0, 0)
                                    };
                                Ok(CpuCommitReport::Native {
                                    saved: save_opt,
                                    procs_ok,
                                    threads_ok,
                                })
                            },
                        )
                        .await
                        .map_err(|e| CpuCommitError::Failed(e.to_string()))?
                    },
                    move |res| match res {
                        Ok(report) => {
                            let saved_ref = match &report {
                                CpuCommitReport::Native { saved, .. }
                                | CpuCommitReport::WaydroidContainer { saved, .. }
                                | CpuCommitReport::WaydroidSubapp { saved, .. } => {
                                    saved.as_deref()
                                }
                            };
                            match saved_ref {
                                Some(list) => {
                                    prefs_fin
                                        .borrow_mut()
                                        .insert(id_fin.clone(), list.to_vec());
                                    if let Some(mb) = mb_fin.upgrade() {
                                        mb.add_css_class("active");
                                    }
                                }
                                None => {
                                    prefs_fin.borrow_mut().remove(&id_fin);
                                    if let Some(mb) = mb_fin.upgrade() {
                                        mb.remove_css_class("active");
                                    }
                                }
                            }
                            let new_lbl =
                                format_cpu_binding_button_label(saved_ref, &topo_fin, loc);
                            if let Some(mb) = mb_fin.upgrade() {
                                mb.set_label(&new_lbl);
                            }

                            if let Some(badge) = badge_done.upgrade() {
                                set_badge_state(
                                    &badge,
                                    BadgeKind::Ok,
                                    tr(loc, "已保存", "Saved"),
                                );
                                badge.set_tooltip_text(Some("cpu_affinity_prefs.json"));
                            }

                            let msg = match report {
                                CpuCommitReport::WaydroidContainer {
                                    saved,
                                    outcome,
                                    host_procs_ok,
                                } => {
                                    let eff = outcome.effective_cpuset.as_deref().unwrap_or("LXC");
                                    let total_p = outcome.container_procs + host_procs_ok;
                                    match (saved, loc) {
                                        (Some(list), UiLocale::ZhCn) => format!(
                                            "Waydroid 容器已切至核心 {}（cgroup 实效：{eff}，覆盖 {total_p} 个容器与会话进程并已持久化）",
                                            format_linux_cpulist(&list)
                                        ),
                                        (None, UiLocale::ZhCn) => format!(
                                            "Waydroid 容器已恢复自动调度（cgroup 实效：{eff}，共 {total_p} 个进程）"
                                        ),
                                        (Some(list), UiLocale::EnUs) => format!(
                                            "Waydroid container pinned to CPUs {} (cgroup effective: {eff}, {total_p} processes persisted)",
                                            format_linux_cpulist(&list)
                                        ),
                                        (None, UiLocale::EnUs) => format!(
                                            "Waydroid container reset to automatic scheduling (cgroup effective: {eff})"
                                        ),
                                    }
                                }
                                CpuCommitReport::WaydroidSubapp {
                                    saved,
                                    pinned_procs,
                                } => match (saved, pinned_procs, loc) {
                                    (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                        "已通过 Polkit 将运行中的 {app_bg}（{n} 个安卓进程）绑定到核心 {}",
                                        format_linux_cpulist(&list)
                                    ),
                                    (Some(list), _, UiLocale::ZhCn) => format!(
                                        "已保存 {app_bg} 核心 {}（当前未运行；建议为 Waydroid 容器统一绑核以覆盖所有安卓应用）",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, _, UiLocale::ZhCn) => {
                                        format!("已恢复 {app_bg} 为自动核心调度")
                                    }
                                    (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                        "Pinned live {app_bg} ({n} Android processes) to CPUs {} via Polkit",
                                        format_linux_cpulist(&list)
                                    ),
                                    (Some(list), _, UiLocale::EnUs) => format!(
                                        "Saved CPU binding {} for {app_bg} (not currently running; pin Waydroid container for persistent Android defaults)",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, _, UiLocale::EnUs) => {
                                        format!("Reset {app_bg} to automatic CPU scheduling")
                                    }
                                },
                                CpuCommitReport::Native {
                                    saved,
                                    procs_ok,
                                    threads_ok,
                                } => match (saved, procs_ok, loc) {
                                    (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                        "已为 {app_bg} 绑定核心 {}（已实时作用于 {n} 个运行中进程 / {threads_ok} 线程）",
                                        format_linux_cpulist(&list)
                                    ),
                                    (Some(list), _, UiLocale::ZhCn) => format!(
                                        "已为 {app_bg} 绑定核心 {}（下次启动生效）",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, n, UiLocale::ZhCn) if n > 0 => format!(
                                        "已恢复 {app_bg} 为自动调度（已解除 {n} 个运行中进程的绑核）"
                                    ),
                                    (None, _, UiLocale::ZhCn) => {
                                        format!("已恢复 {app_bg} 为自动调度全部 CPU 核心")
                                    }
                                    (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                        "Pinned {app_bg} to CPUs {} (applied live to {n} processes / {threads_ok} threads)",
                                        format_linux_cpulist(&list)
                                    ),
                                    (Some(list), _, UiLocale::EnUs) => format!(
                                        "Pinned {app_bg} to CPUs {} (applies on next launch)",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, n, UiLocale::EnUs) if n > 0 => format!(
                                        "Reset {app_bg} to automatic CPU scheduling ({n} live processes restored)"
                                    ),
                                    (None, _, UiLocale::EnUs) => {
                                        format!("Reset {app_bg} to automatic CPU scheduling")
                                    }
                                },
                            };
                            coord_fin.toast(&msg);
                        }
                        Err(CpuCommitError::Cancelled) => {
                            if let Some(badge) = badge_done.upgrade() {
                                set_badge_state(
                                    &badge,
                                    BadgeKind::Neutral,
                                    tr(loc, "未变更", "Unchanged"),
                                );
                            }
                            coord_fin.toast(tr(
                                loc,
                                "已取消 Polkit 授权，容器核心绑定未变更。",
                                "Polkit authentication cancelled; CPU binding unchanged.",
                            ));
                        }
                        Err(CpuCommitError::Failed(err)) => {
                            if let Some(badge) = badge_done.upgrade() {
                                set_badge_state(
                                    &badge,
                                    BadgeKind::Err,
                                    tr(loc, "未生效", "Not Applied"),
                                );
                                badge.set_tooltip_text(Some(&err));
                            }
                            coord_fin.toast(&match loc {
                                UiLocale::ZhCn => format!("保存 CPU 绑核配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving CPU affinity: {err}"),
                            });
                        }
                    },
                );
            };

            if needs_polkit {
                let heading = if is_waydroid_container {
                    tr(
                        loc,
                        "通过 Polkit 应用 Waydroid 容器 CPU 绑核？",
                        "Apply Waydroid container CPU affinity via Polkit?",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 为安卓子应用绑核？",
                        "Pin Android sub-app processes via Polkit?",
                    )
                };
                let body = if is_waydroid_container {
                    tr(
                        loc,
                        "将请求管理员授权以更新实时 cgroup cpuset 与持久化 LXC 配置，可随时恢复自动。",
                        "Requests Polkit authorization to update live cgroup cpuset and persistent LXC config. Reset to Auto at any time.",
                    )
                } else {
                    tr(
                        loc,
                        "将请求管理员授权以实时调整运行中的 Waydroid 安卓进程亲和性，可随时恢复自动。",
                        "Requests Polkit authorization to pin live Waydroid Android processes. Reset to Auto at any time.",
                    )
                };
                let mb_anchor = mb_w.upgrade();
                super::super::confirm_suggested(
                    mb_anchor.as_ref(),
                    heading,
                    body,
                    tr(loc, "授权并应用", "Authorize & Apply"),
                    loc,
                    execute_commit,
                    || {},
                );
            } else {
                execute_commit();
            }
        });
    commit_binding
}
