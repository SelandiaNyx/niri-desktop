//! Per-application GPU routing (`Auto`/`dGPU`/`iGPU`) and CPU affinity row builder.
//!
//! What this file owns:
//! - Building each app row header, icon, `Auto`/`dGPU`/`iGPU` pill bar, and CPU affinity menu.
//! - Storing GPU pill handles as `Rc<Vec<(GpuLaunchMode, glib::WeakRef<gtk4::Button>)>>` so
//!   re-filtering the list NEVER leaks 3 strong button references per row.
//!
//! What this file does NOT own: the GameMode/MangoHud/Wayland/custom-env recipe bar
//! (`recipe_controls.rs`) or outer search/filter card shell (`mod.rs`).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, set_gpu_app_routing_pref,
    state_root_dir,
};

use super::recipe_controls::build_recipe_row;
use crate::domains::performance_gaming::gaming_affinity::cpu_affinity_popover::{
    build_cpu_affinity_popover, format_cpu_binding_button_label,
};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, configure_ellipsize,
    make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::gpu_launch_mode_label;
use crate::runtime::StudioRuntime;

pub(super) struct AppRowCtx<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) app_index: &'a Rc<DesktopAppIndex>,
    pub(super) cpu_topo: &'a Rc<CpuTopologyInfo>,
    pub(super) gpu_prefs: &'a Rc<RefCell<HashMap<String, GpuLaunchMode>>>,
    pub(super) cpu_prefs: &'a Rc<RefCell<HashMap<String, Vec<u32>>>>,
    pub(super) launch_profiles: &'a Rc<RefCell<BTreeMap<String, AppLaunchProfile>>>,
    pub(super) badge_weak: &'a glib::WeakRef<gtk4::Label>,
    pub(super) prof_ready: bool,
    pub(super) gamemode_installed: bool,
    pub(super) mangohud_installed: bool,
    pub(super) loc: UiLocale,
}

pub(super) fn build_app_routing_row(app: &DesktopAppEntry, ctx: &AppRowCtx<'_>) -> gtk4::Box {
    let loc = ctx.loc;
    let desktop_id = app.desktop_id.clone();
    let card_row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card_row.add_css_class("nd-row");

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(
        app.icon.as_deref(),
        "application-x-executable-symbolic",
        20,
    );
    row.append(&icon_w);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    let disp_title = app.localized_name(loc.as_code());
    let lbl = gtk4::Label::new(Some(disp_title));
    lbl.add_css_class("nd-row-title");
    lbl.add_css_class("nd-user-content");
    lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&lbl, 30);

    let id_lbl = gtk4::Label::new(Some(&desktop_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    text_col.append(&lbl);
    text_col.append(&id_lbl);
    row.append(&text_col);

    let cur_mode = ctx
        .gpu_prefs
        .borrow()
        .get(&desktop_id)
        .copied()
        .unwrap_or(GpuLaunchMode::Auto);

    let gpu_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(4)
        .column_spacing(4)
        .max_children_per_line(4)
        .valign(gtk4::Align::Center)
        .build();

    let mut raw_btns: Vec<(GpuLaunchMode, gtk4::Button)> = Vec::with_capacity(3);
    for m in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
        let b = make_pill_button(gpu_launch_mode_label(m, loc), m == cur_mode);
        if ctx.rt.read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            let tip = match m {
                GpuLaunchMode::Auto => tr(
                    loc,
                    "沿用桌面默认显卡调度策略",
                    "Use default system GPU selection",
                ),
                GpuLaunchMode::Dgpu => tr(
                    loc,
                    "启动时优先路由至独立显卡 (dGPU)",
                    "Prefer discrete GPU (dGPU) on launch",
                ),
                GpuLaunchMode::Igpu => tr(
                    loc,
                    "启动时优先路由至核显以降低功耗 (iGPU)",
                    "Prefer integrated GPU (iGPU) to save power",
                ),
            };
            b.set_tooltip_text(Some(tip));
        }
        gpu_flow.insert(&b, -1);
        if let Some(child) = gpu_flow.last_child() {
            child.set_focusable(false);
        }
        raw_btns.push((m, b));
    }

    // Store ONLY weak refs so click closures never form 3×N strong button cycles on re-filter.
    let mode_btns_weak: Rc<Vec<(GpuLaunchMode, glib::WeakRef<gtk4::Button>)>> = Rc::new(
        raw_btns
            .iter()
            .map(|(m, b)| (*m, b.downgrade()))
            .collect(),
    );

    for (m, btn) in &raw_btns {
        let target_m = *m;
        let id_c = desktop_id.clone();
        let prefs_c = Rc::clone(ctx.gpu_prefs);
        let all_b_w = Rc::clone(&mode_btns_weak);
        let rt_c = ctx.rt.clone();
        let badge_w = ctx.badge_weak.clone();
        let coord_done = ctx.coord.clone();

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let prev_mode = prefs_c
                .borrow()
                .get(&id_c)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            for (mv, bw) in all_b_w.iter() {
                if let Some(bv) = bw.upgrade() {
                    set_pill_active(&bv, *mv == target_m);
                }
            }
            prefs_c.borrow_mut().insert(id_c.clone(), target_m);
            let id_bg = id_c.clone();
            let id_rb = id_c.clone();
            let prefs_rb = Rc::clone(&prefs_c);
            let all_b_rb = Rc::clone(&all_b_w);
            let badge_fin_w = badge_w.clone();
            let coord_fin = coord_done.clone();
            coord_done.spawn_scoped(
                &rt_c,
                async move {
                    let id_inner = id_bg.clone();
                    tokio::task::spawn_blocking(move || {
                        set_gpu_app_routing_pref(&state_root_dir(), &id_inner, target_m)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                    .map(|()| id_bg)
                },
                move |res| match res {
                    Ok(id) => {
                        if let Some(badge_fin) = badge_fin_w.upgrade() {
                            set_badge_state(&badge_fin, BadgeKind::Ok, tr(loc, "已保存", "Saved"));
                            badge_fin.set_tooltip_text(Some(&id));
                        }
                    }
                    Err(err) => {
                        if prev_mode == GpuLaunchMode::Auto {
                            prefs_rb.borrow_mut().remove(&id_rb);
                        } else {
                            prefs_rb.borrow_mut().insert(id_rb, prev_mode);
                        }
                        for (mv, bw) in all_b_rb.iter() {
                            if let Some(bv) = bw.upgrade() {
                                set_pill_active(&bv, *mv == prev_mode);
                            }
                        }
                        if let Some(badge_fin) = badge_fin_w.upgrade() {
                            set_badge_state(
                                &badge_fin,
                                BadgeKind::Err,
                                tr(loc, "保存失败", "Save Failed"),
                            );
                            badge_fin.set_tooltip_text(Some(&err));
                        }
                        coord_fin.toast(&match loc {
                            UiLocale::ZhCn => format!("保存显卡分配失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving GPU routing: {err}"),
                        });
                    }
                },
            );
        });
    }
    row.append(&gpu_flow);

    let cur_cpus = ctx.cpu_prefs.borrow().get(&desktop_id).cloned();
    let cpu_btn_label = format_cpu_binding_button_label(cur_cpus.as_deref(), ctx.cpu_topo, loc);
    let cpu_menu_btn = gtk4::MenuButton::builder()
        .label(&cpu_btn_label)
        .valign(gtk4::Align::Center)
        .build();
    cpu_menu_btn.add_css_class("nd-cpu-menu");
    if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
        cpu_menu_btn.add_css_class("active");
    }
    set_pointer(&cpu_menu_btn);
    if ctx.rt.read_only_mode {
        cpu_menu_btn.set_sensitive(false);
        cpu_menu_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        cpu_menu_btn.set_tooltip_text(Some(tr(
            loc,
            "打开 CPU 核心选择子菜单（按 P 核、E 核与超线程分类绑定）",
            "Open CPU core selector submenu grouped by P-Cores, E-Cores, and Hyper-Threading",
        )));
    }

    {
        let app_owned = app.clone();
        let cpu_prefs_c = Rc::clone(ctx.cpu_prefs);
        let topo_c = Rc::clone(ctx.cpu_topo);
        let idx_c = Rc::clone(ctx.app_index);
        let rt_c = ctx.rt.clone();
        let badge_w = ctx.badge_weak.clone();
        let coord_done = ctx.coord.clone();

        cpu_menu_btn.set_create_popup_func(move |mb| {
            let Some(badge_c) = badge_w.upgrade() else {
                return;
            };
            let pop = build_cpu_affinity_popover(
                mb,
                &app_owned,
                &topo_c,
                &cpu_prefs_c,
                &idx_c,
                &rt_c,
                &badge_c,
                &coord_done,
                loc,
            );
            mb.set_popover(Some(&pop));
        });
    }

    row.append(&cpu_menu_btn);
    card_row.append(&row);

    let recipe_row = build_recipe_row(app, disp_title, ctx);
    card_row.append(&recipe_row);

    card_row
}
