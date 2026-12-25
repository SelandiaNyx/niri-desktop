//! Per-app dynamic CPU core affinity preset selector for `app_popover`.
//!
//! - **Owns**: Building topology-adaptive CPU affinity preset pills (`Auto`, `P-Cores`, `E-Cores`,
//!   `Physical`), persisting preferences via `set_cpu_affinity_pref`, and applying live process
//!   affinity for native desktop apps, Waydroid container, and Waydroid Android sub-apps.
//! - **Does NOT own**: Autostart toggles (`autostart_section.rs`), GPU routing (`gpu_section.rs`),
//!   or CPU topology discovery (`niridesk-sys`).
//! - **Safety & lifecycle**: Stores only `glib::WeakRef<gtk4::Button>` and `glib::WeakRef<gtk4::Label>`
//!   inside closures to break strong GTK cycles; validates `desktop_id` via `validate_desktop_id`
//!   before any backend or Waydroid affinity operation; runs all process sampling and disk/Polkit
//!   calls strictly inside `tokio::task::spawn_blocking`; sanitizes toast text.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppEntry, ProcessSampler, SystemOpsError, WaydroidAffinityOutcome,
    apply_cpu_affinity_to_pids, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, is_waydroid_container_desktop_id,
    set_cpu_affinity_pref, state_root_dir, validate_desktop_id, waydroid_subapp_android_package,
};

use super::super::super::shared::{AppControlShared, set_flow_children_unfocusable};
use super::super::helpers::{
    CpuPresetKind, build_cpu_presets_for_topology, cpu_preset_label,
    format_compact_cpu_pin_badge, matching_cpu_preset,
};
use super::sanitize::{MAX_ERROR_CHARS, sanitize_display_text};
use crate::domains::{DesktopAppIndex, DomainCoordinator, make_pill_button, set_pill_active};
use crate::runtime::StudioRuntime;

fn apply_cpu_affinity_blocking(
    did_bg: &str,
    save_opt: Option<Vec<u32>>,
    live_target_cpus: &[u32],
    idx_bg: &DesktopAppIndex,
) -> Result<(Option<Vec<u32>>, usize, usize), SystemOpsError> {
    validate_desktop_id(did_bg)?;

    if is_waydroid_container_desktop_id(did_bg) {
        let outcome: WaydroidAffinityOutcome =
            apply_waydroid_container_cpu_affinity(save_opt.as_deref())?;
        set_cpu_affinity_pref(&state_root_dir(), did_bg, save_opt.as_deref())?;
        let mut sampler = ProcessSampler::new();
        let running = sampler.sample_all_processes();
        let host_pids: Vec<i32> = running
            .iter()
            .filter(|p| {
                p.owned_by_current_user
                    && idx_bg.resolve_desktop_id_for_process(p) == Some(did_bg)
            })
            .map(|p| p.pid)
            .collect();
        let (host_ok, host_fail) = if !host_pids.is_empty() && !live_target_cpus.is_empty() {
            apply_cpu_affinity_to_pids(&host_pids, live_target_cpus)
        } else {
            (0, 0)
        };
        return Ok((save_opt, outcome.container_procs + host_ok, host_fail));
    }

    if let Some(android_pkg) = waydroid_subapp_android_package(did_bg) {
        let mut sampler = ProcessSampler::new();
        let running = sampler.sample_all_processes();
        let pkg_lower = android_pkg.to_ascii_lowercase();
        let pkg_prefix = format!("{pkg_lower}:");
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
                    || first.starts_with(&pkg_prefix)
                    || idx_bg.resolve_desktop_id_for_process(p) == Some(did_bg)
            })
            .map(|p| p.pid)
            .collect();
        let pinned = if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
            apply_privileged_pids_cpu_affinity(&matched_pids, live_target_cpus)?
        } else {
            0
        };
        set_cpu_affinity_pref(&state_root_dir(), did_bg, save_opt.as_deref())?;
        return Ok((save_opt, pinned, 0));
    }

    set_cpu_affinity_pref(&state_root_dir(), did_bg, save_opt.as_deref())?;
    let mut sampler = ProcessSampler::new();
    let running = sampler.sample_all_processes();
    let matched_pids: Vec<i32> = running
        .iter()
        .filter(|p| {
            p.owned_by_current_user
                && idx_bg.resolve_desktop_id_for_process(p) == Some(did_bg)
        })
        .map(|p| p.pid)
        .collect();
    let (procs_ok, procs_fail) = if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
        apply_cpu_affinity_to_pids(&matched_pids, live_target_cpus)
    } else {
        (0, 0)
    };
    Ok((save_opt, procs_ok, procs_fail))
}

pub(super) fn build_cpu_section(
    app: &DesktopAppEntry,
    app_title: &str,
    shared: &AppControlShared,
    sync_row_badges: Rc<dyn Fn()>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let cpu_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    cpu_card.add_css_class("nd-inset");
    let cpu_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cpu_title = gtk4::Label::new(Some(tr(loc, "CPU 核心绑定", "CPU Core Affinity")));
    cpu_title.add_css_class("nd-row-title");
    cpu_title.set_halign(gtk4::Align::Start);
    cpu_title.set_hexpand(true);

    let cur_cpus = shared.cpu_prefs.borrow().get(&app.desktop_id).cloned();
    let topo_snap = shared.cpu_topo.borrow();
    let cpu_state_badge = gtk4::Label::new(Some(&match cur_cpus.as_deref() {
        Some(list) if !list.is_empty() => format_compact_cpu_pin_badge(list, &topo_snap, loc),
        _ => tr(loc, "自动调度", "Auto").to_string(),
    }));
    cpu_state_badge.add_css_class("nd-badge");
    cpu_state_badge.add_css_class("nd-tabular");
    if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
        cpu_state_badge.add_css_class("nd-badge-accent");
    }
    cpu_head.append(&cpu_title);
    cpu_head.append(&cpu_state_badge);
    cpu_card.append(&cpu_head);

    let presets = build_cpu_presets_for_topology(&topo_snap);
    let cur_preset = matching_cpu_preset(cur_cpus.as_deref(), &topo_snap);
    drop(topo_snap);

    let cpu_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .build();

    let mut raw_btns: Vec<(CpuPresetKind, Option<Vec<u32>>, gtk4::Button)> =
        Vec::with_capacity(presets.len());
    for (kind, target_ids) in presets {
        let b = make_pill_button(cpu_preset_label(kind, loc), cur_preset == Some(kind));
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        cpu_flow.insert(&b, -1);
        raw_btns.push((kind, target_ids, b));
    }
    set_flow_children_unfocusable(&cpu_flow);

    // Store only weak button/badge refs inside closures to break strong GTK widget cycles.
    type WeakCpuPresetButtons = Rc<Vec<(CpuPresetKind, Option<Vec<u32>>, glib::WeakRef<gtk4::Button>)>>;
    let weak_btns: WeakCpuPresetButtons = Rc::new(
        raw_btns
            .iter()
            .map(|(k, ids, b)| (*k, ids.clone(), b.downgrade()))
            .collect(),
    );
    let badge_weak = cpu_state_badge.downgrade();

    for (kind, target_ids, btn) in &raw_btns {
        let t_kind = *kind;
        let t_ids = target_ids.clone();
        let all_cb = Rc::clone(&weak_btns);
        let did = app.desktop_id.clone();
        let title_c = app_title.to_string();
        let shared_c = shared.clone();
        let badge_w = badge_weak.clone();
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let prev_cpus = shared_c.cpu_prefs.borrow().get(&did).cloned();
            let prev_kind = {
                let topo = shared_c.cpu_topo.borrow();
                matching_cpu_preset(prev_cpus.as_deref(), &topo)
            };
            for (k, _, bw) in all_cb.iter() {
                if let Some(bv) = bw.upgrade() {
                    set_pill_active(&bv, *k == t_kind);
                    bv.set_sensitive(false);
                }
            }
            let effective_opt = {
                let topo = shared_c.cpu_topo.borrow();
                t_ids.clone().and_then(|mut list| {
                    list.sort_unstable();
                    list.dedup();
                    if list.is_empty()
                        || (!topo.all_online_ids.is_empty() && list == topo.all_online_ids)
                    {
                        None
                    } else {
                        Some(list)
                    }
                })
            };

            let did_bg = did.clone();
            let did_done = did.clone();
            let title_done = title_c.clone();
            let idx_bg = (*shared_c.app_index.borrow()).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| shared_c.cpu_topo.borrow().all_online_ids.clone());
            let save_opt = effective_opt;
            let cpu_prefs_done = Rc::clone(&shared_c.cpu_prefs);
            let topo_done = Rc::clone(&shared_c.cpu_topo);
            let all_rb = Rc::clone(&all_cb);
            let badge_done = badge_w.clone();
            let sync_done = Rc::clone(&sync_fn);
            let coord_done = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        apply_cpu_affinity_blocking(&did_bg, save_opt, &live_target_cpus, &idx_bg)
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    for (_, _, bw) in all_rb.iter() {
                        if let Some(bv) = bw.upgrade() {
                            bv.set_sensitive(true);
                        }
                    }
                    match res {
                        Ok((saved, live_procs, live_failed)) => {
                            let topo = topo_done.borrow();
                            match saved.as_deref() {
                                Some(list) => {
                                    cpu_prefs_done
                                        .borrow_mut()
                                        .insert(did_done.clone(), list.to_vec());
                                    if let Some(badge) = badge_done.upgrade() {
                                        badge.set_text(&format_compact_cpu_pin_badge(
                                            list, &topo, loc,
                                        ));
                                        badge.add_css_class("nd-badge-accent");
                                    }
                                }
                                None => {
                                    cpu_prefs_done.borrow_mut().remove(&did_done);
                                    if let Some(badge) = badge_done.upgrade() {
                                        badge.set_text(tr(loc, "自动调度", "Auto"));
                                        badge.remove_css_class("nd-badge-accent");
                                    }
                                }
                            }
                            drop(topo);
                            sync_done();
                            let preset_lbl = cpu_preset_label(t_kind, loc);
                            let msg = match (live_procs, live_failed, loc) {
                                (n, f, UiLocale::ZhCn) if f > 0 => format!(
                                    "已保存 {title_done} 核心策略为{preset_lbl}（成功 {n} 个进程，{f} 个未能实时调整）"
                                ),
                                (n, _, UiLocale::ZhCn) if n > 0 => format!(
                                    "已保存 {title_done} 核心策略为{preset_lbl}（已实时作用于 {n} 个进程）"
                                ),
                                (_, _, UiLocale::ZhCn) => {
                                    format!("已保存 {title_done} 核心策略为{preset_lbl}")
                                }
                                (n, f, UiLocale::EnUs) if f > 0 => format!(
                                    "Saved CPU affinity for {title_done}: {preset_lbl} ({n} applied, {f} could not be updated)"
                                ),
                                (n, _, UiLocale::EnUs) if n > 0 => format!(
                                    "Saved CPU affinity for {title_done}: {preset_lbl} (applied to {n} live processes)"
                                ),
                                (_, _, UiLocale::EnUs) => {
                                    format!("Saved CPU affinity for {title_done}: {preset_lbl}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            // Roll back optimistic preset pill highlight on cancel or failure.
                            for (k, _, bw) in all_rb.iter() {
                                if let Some(bv) = bw.upgrade() {
                                    set_pill_active(&bv, prev_kind == Some(*k));
                                }
                            }
                            let msg = match err {
                                SystemOpsError::PermissionDenied(_) => tr(
                                    loc,
                                    "已取消 Polkit 授权，CPU 核心绑定未变更。",
                                    "Polkit authentication cancelled; CPU affinity unchanged.",
                                )
                                .to_string(),
                                other => {
                                    let clean_err =
                                        sanitize_display_text(&other.to_string(), MAX_ERROR_CHARS);
                                    match loc {
                                        UiLocale::ZhCn => {
                                            format!("保存 CPU 核心绑定失败：{clean_err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed saving CPU affinity: {clean_err}")
                                        }
                                    }
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    cpu_card.append(&cpu_flow);
    cpu_card
}
