//! Per-app inline manage popover (Autostart switch, GPU routing, dynamic CPU core affinity) for
//! `packages_security::installed_autostart`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, DesktopAppEntry, GpuLaunchMode, ProcessSampler, SystemOpsError,
    WaydroidAffinityOutcome, apply_cpu_affinity_to_pids, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, is_waydroid_container_desktop_id,
    scan_autostart_entries_for_locale, set_app_autostart,
    set_cpu_affinity_pref, set_gpu_app_routing_pref, state_root_dir,
    waydroid_subapp_android_package,
};

use super::super::shared::AppControlShared;
use super::desktop_apps_tab::refresh_desktop_row_status;
use super::helpers::{
    CpuPresetKind, autostart_status_caption, build_cpu_presets_for_topology,
    cpu_preset_label, format_compact_cpu_pin_badge, matching_cpu_preset,
};
use crate::domains::{
    DomainCoordinator, app_icon_widget, configure_ellipsize, make_pill_button, set_pill_active,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn build_app_manage_popover(
    manage_btn: &gtk4::MenuButton,
    status_box_weak: &glib::WeakRef<gtk4::Box>,
    app: &DesktopAppEntry,
    shared: &AppControlShared,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(320, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title = app.localized_name(loc.as_code()).to_string();
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let id_lbl = gtk4::Label::new(Some(&app.desktop_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    title_col.append(&app_lbl);
    title_col.append(&id_lbl);
    head.append(&title_col);
    root.append(&head);

    // Weak widget refs eliminate the per-popover `manage_btn -> popover -> closure -> manage_btn` cycle.
    let sync_row_badges: Rc<dyn Fn()> = {
        let sb_w = status_box_weak.clone();
        let mb_w = manage_btn.downgrade();
        let did = app.desktop_id.clone();
        let prefers_dgpu = app.prefers_dgpu;
        let shared_c = shared.clone();
        Rc::new(move || {
            let (Some(sb_w), Some(mb_w)) = (sb_w.upgrade(), mb_w.upgrade()) else {
                return;
            };
            let auto_on = shared_c
                .autostart_entries
                .borrow()
                .iter()
                .any(|e| e.desktop_id == did && e.enabled);
            let gpu_m = shared_c
                .gpu_prefs
                .borrow()
                .get(&did)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            let cpus = shared_c.cpu_prefs.borrow().get(&did).cloned();
            let topo = shared_c.cpu_topo.borrow();
            refresh_desktop_row_status(
                &sb_w,
                &mb_w,
                prefers_dgpu,
                auto_on,
                gpu_m,
                cpus.as_deref(),
                &topo,
                loc,
            );
        })
    };

    // 1. Autostart Toggle Section
    let auto_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    auto_card.add_css_class("nd-inset");
    let auto_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    auto_col.set_hexpand(true);
    let auto_title = gtk4::Label::new(Some(tr(loc, "开机自启", "Autostart on Login")));
    auto_title.add_css_class("nd-row-title");
    auto_title.set_halign(gtk4::Align::Start);

    let initial_auto_entry = shared
        .autostart_entries
        .borrow()
        .iter()
        .find(|e| e.desktop_id == app.desktop_id)
        .cloned();
    let cur_auto_on = initial_auto_entry.as_ref().is_some_and(|e| e.enabled);
    let auto_cap = gtk4::Label::new(Some(autostart_status_caption(
        initial_auto_entry.as_ref(),
        loc,
    )));
    auto_cap.add_css_class("nd-caption");
    auto_cap.set_halign(gtk4::Align::Start);
    auto_col.append(&auto_title);
    auto_col.append(&auto_cap);

    let auto_sw = gtk4::Switch::builder()
        .active(cur_auto_on)
        .valign(gtk4::Align::Center)
        .build();
    auto_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        auto_title.upcast_ref(),
    ])]);
    set_pointer(&auto_sw);
    if rt.read_only_mode {
        auto_sw.set_sensitive(false);
    }

    {
        let sw_guard = Rc::new(Cell::new(false));
        let app_c = app.clone();
        let app_title_c = app_title.clone();
        let auto_entries_ref = Rc::clone(&shared.autostart_entries);
        let cap_w = auto_cap;
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let loc_code = loc.as_code().to_string();

        auto_sw.connect_state_set(move |sw, want| {
            if sw_guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt_c.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let did = app_c.desktop_id.clone();
            let did_done = did.clone();
            let app_bg = app_c.clone();
            let loc_bg = loc_code.clone();
            let sw_done = sw.clone();
            let guard_done = Rc::clone(&sw_guard);
            let entries_done = Rc::clone(&auto_entries_ref);
            let cap_done = cap_w.clone();
            let sync_done = Rc::clone(&sync_fn);
            let title_done = app_title_c.clone();
            let coord_done = coord_c.clone();

            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let new_state = set_app_autostart(&did, want, Some(&app_bg))
                            .map_err(|e| e.to_string())?;
                        let refreshed = scan_autostart_entries_for_locale(&loc_bg);
                        Ok::<(bool, Vec<AutostartEntry>), String>((new_state, refreshed))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok((new_state, refreshed)) => {
                            let matched =
                                refreshed.iter().find(|e| e.desktop_id == did_done).cloned();
                            *entries_done.borrow_mut() = refreshed;
                            guard_done.set(true);
                            sw_done.set_active(new_state);
                            sw_done.set_state(new_state);
                            guard_done.set(false);
                            cap_done.set_text(autostart_status_caption(matched.as_ref(), loc));
                            sync_done();
                            let msg = match (new_state, loc) {
                                (true, UiLocale::ZhCn) => format!("已开启开机自启：{title_done}"),
                                (false, UiLocale::ZhCn) => format!("已关闭开机自启：{title_done}"),
                                (true, UiLocale::EnUs) => format!("Enabled autostart for {title_done}"),
                                (false, UiLocale::EnUs) => format!("Disabled autostart for {title_done}"),
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            guard_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            guard_done.set(false);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("修改开机自启失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating autostart: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    auto_card.append(&auto_col);
    auto_card.append(&auto_sw);
    root.append(&auto_card);

    // 2. GPU Routing Policy Section
    let gpu_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gpu_card.add_css_class("nd-inset");
    let gpu_title = gtk4::Label::new(Some(tr(loc, "显卡运行策略", "GPU Routing Policy")));
    gpu_title.add_css_class("nd-row-title");
    gpu_title.set_halign(gtk4::Align::Start);
    gpu_card.append(&gpu_title);

    let gpu_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    gpu_row.set_homogeneous(true);
    let cur_gpu = shared
        .gpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .copied()
        .unwrap_or(GpuLaunchMode::Auto);
    let gpu_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for mode in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
        let lbl = match mode {
            GpuLaunchMode::Auto => tr(loc, "自动", "Auto"),
            GpuLaunchMode::Dgpu => tr(loc, "独显", "dGPU"),
            GpuLaunchMode::Igpu => tr(loc, "核显", "iGPU"),
        };
        let b = make_pill_button(lbl, mode == cur_gpu);
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        gpu_row.append(&b);
        gpu_btns.borrow_mut().push((mode, b));
    }

    for (mode, btn) in gpu_btns.borrow().iter() {
        let target_m = *mode;
        let did = app.desktop_id.clone();
        let title_c = app_title.clone();
        let all_b = Rc::clone(&gpu_btns);
        let prefs_c = Rc::clone(&shared.gpu_prefs);
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let prev_gpu = prefs_c
                .borrow()
                .get(&did)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            for (mv, bv) in all_b.borrow().iter() {
                set_pill_active(bv, *mv == target_m);
            }
            if target_m == GpuLaunchMode::Auto {
                prefs_c.borrow_mut().remove(&did);
            } else {
                prefs_c.borrow_mut().insert(did.clone(), target_m);
            }
            sync_fn();

            let did_bg = did.clone();
            let did_rb = did.clone();
            let title_done = title_c.clone();
            let coord_done = coord_c.clone();
            let all_rb = Rc::clone(&all_b);
            let prefs_rb = Rc::clone(&prefs_c);
            let sync_rb = Rc::clone(&sync_fn);
            let lock = Arc::clone(&rt_c.perf_write_lock);
            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        set_gpu_app_routing_pref(&state_root_dir(), &did_bg, target_m)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(()) => {
                        let mode_lbl = match target_m {
                            GpuLaunchMode::Auto => tr(loc, "自动", "Auto"),
                            GpuLaunchMode::Dgpu => tr(loc, "独显", "dGPU"),
                            GpuLaunchMode::Igpu => tr(loc, "核显", "iGPU"),
                        };
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                format!("已保存 {title_done} 显卡策略：{mode_lbl}")
                            }
                            UiLocale::EnUs => {
                                format!("Saved GPU policy for {title_done}: {mode_lbl}")
                            }
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        // Roll back optimistic state, pills, and row badges on save error.
                        if prev_gpu == GpuLaunchMode::Auto {
                            prefs_rb.borrow_mut().remove(&did_rb);
                        } else {
                            prefs_rb.borrow_mut().insert(did_rb, prev_gpu);
                        }
                        for (mv, bv) in all_rb.borrow().iter() {
                            set_pill_active(bv, *mv == prev_gpu);
                        }
                        sync_rb();
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存显卡分配失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving GPU routing: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
    gpu_card.append(&gpu_row);
    root.append(&gpu_card);

    // 3. CPU Core Affinity Dynamic Presets Section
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
    type CpuPresetButtons = Rc<RefCell<Vec<(CpuPresetKind, Option<Vec<u32>>, gtk4::Button)>>>;
    let cpu_btns: CpuPresetButtons = Rc::new(RefCell::new(Vec::new()));
    for (kind, target_ids) in presets {
        let b = make_pill_button(cpu_preset_label(kind, loc), cur_preset == Some(kind));
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        cpu_flow.insert(&b, -1);
        cpu_btns.borrow_mut().push((kind, target_ids, b));
    }
    super::super::shared::set_flow_children_unfocusable(&cpu_flow);

    for (kind, target_ids, btn) in cpu_btns.borrow().iter() {
        let t_kind = *kind;
        let t_ids = target_ids.clone();
        let all_cb = Rc::clone(&cpu_btns);
        let did = app.desktop_id.clone();
        let title_c = app_title.clone();
        let shared_c = shared.clone();
        let badge_w = cpu_state_badge.clone();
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
            for (k, _, bv) in all_cb.borrow().iter() {
                set_pill_active(bv, *k == t_kind);
                bv.set_sensitive(false);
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
                    tokio::task::spawn_blocking(
                        move || -> Result<(Option<Vec<u32>>, usize, usize), SystemOpsError> {
                            if is_waydroid_container_desktop_id(&did_bg) {
                                let outcome: WaydroidAffinityOutcome =
                                    apply_waydroid_container_cpu_affinity(save_opt.as_deref())?;
                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &did_bg,
                                    save_opt.as_deref(),
                                )?;
                                let mut sampler = ProcessSampler::new();
                                let running = sampler.sample_all_processes();
                                let host_pids: Vec<i32> = running
                                    .iter()
                                    .filter(|p| {
                                        p.owned_by_current_user
                                            && idx_bg.resolve_desktop_id_for_process(p)
                                                == Some(did_bg.as_str())
                                    })
                                    .map(|p| p.pid)
                                    .collect();
                                let (host_ok, host_fail) =
                                    if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                        apply_cpu_affinity_to_pids(&host_pids, &live_target_cpus)
                                    } else {
                                        (0, 0)
                                    };
                                return Ok((
                                    save_opt,
                                    outcome.container_procs + host_ok,
                                    host_fail,
                                ));
                            }

                            if let Some(android_pkg) = waydroid_subapp_android_package(&did_bg) {
                                let mut sampler = ProcessSampler::new();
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
                                                == Some(did_bg.as_str())
                                    })
                                    .map(|p| p.pid)
                                    .collect();
                                let pinned =
                                    if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                        apply_privileged_pids_cpu_affinity(
                                            &matched_pids,
                                            &live_target_cpus,
                                        )?
                                    } else {
                                        0
                                    };
                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &did_bg,
                                    save_opt.as_deref(),
                                )?;
                                return Ok((save_opt, pinned, 0));
                            }

                            set_cpu_affinity_pref(
                                &state_root_dir(),
                                &did_bg,
                                save_opt.as_deref(),
                            )?;
                            let mut sampler = ProcessSampler::new();
                            let running = sampler.sample_all_processes();
                            let matched_pids: Vec<i32> = running
                                .iter()
                                .filter(|p| {
                                    p.owned_by_current_user
                                        && idx_bg.resolve_desktop_id_for_process(p)
                                            == Some(did_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let (procs_ok, procs_fail) =
                                if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_cpu_affinity_to_pids(&matched_pids, &live_target_cpus)
                                } else {
                                    (0, 0)
                                };
                            Ok((save_opt, procs_ok, procs_fail))
                        },
                    )
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    for (_, _, bv) in all_rb.borrow().iter() {
                        bv.set_sensitive(true);
                    }
                    match res {
                        Ok((saved, live_procs, live_failed)) => {
                            let topo = topo_done.borrow();
                            match saved.as_deref() {
                                Some(list) => {
                                    cpu_prefs_done
                                        .borrow_mut()
                                        .insert(did_done.clone(), list.to_vec());
                                    badge_done.set_text(&format_compact_cpu_pin_badge(
                                        list, &topo, loc,
                                    ));
                                    badge_done.add_css_class("nd-badge-accent");
                                }
                                None => {
                                    cpu_prefs_done.borrow_mut().remove(&did_done);
                                    badge_done.set_text(tr(loc, "自动调度", "Auto"));
                                    badge_done.remove_css_class("nd-badge-accent");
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
                            for (k, _, bv) in all_rb.borrow().iter() {
                                set_pill_active(bv, prev_kind == Some(*k));
                            }
                            let msg = match err {
                                SystemOpsError::PermissionDenied(_) => tr(
                                    loc,
                                    "已取消 Polkit 授权，CPU 核心绑定未变更。",
                                    "Polkit authentication cancelled; CPU affinity unchanged.",
                                )
                                .to_string(),
                                other => match loc {
                                    UiLocale::ZhCn => format!("保存 CPU 核心绑定失败：{other}"),
                                    UiLocale::EnUs => {
                                        format!("Failed saving CPU affinity: {other}")
                                    }
                                },
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    cpu_card.append(&cpu_flow);
    root.append(&cpu_card);

    popover.set_child(Some(&root));
    popover
}
