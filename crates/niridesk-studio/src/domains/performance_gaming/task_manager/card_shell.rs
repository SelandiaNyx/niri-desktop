//! Card `"perf-processes"` shell: search/scope/sort toolbar, view toggle (grouped tree vs
//! flat list), and visibility-aware 2s live auto-refresh timer.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{CpuTopologyInfo, ProcessEntry};

use super::process_rows::populate_process_rows;
use super::{
    ProcRefreshSlot, ProcRefreshWeakSlot, ProcScopeFilter,
    ProcSortMode, ProcViewMode, ProcessRowContext, ProcessViewOptions,
};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, build_list, build_section_card,
    configure_ellipsize, make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// automatically whenever the user switches to another sub-tab or another Studio domain.
pub fn build_task_manager_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sub_scroller: &gtk4::ScrolledWindow,
    app_index_rc: &Rc<DesktopAppIndex>,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    loc: UiLocale,
) -> gtk4::Box {
    let (proc_card, proc_actions, proc_body) = build_section_card(
        tr(loc, "实时进程与显卡任务管理器", "Live Process & GPU Task Manager"),
        Some(tr(
            loc,
            "默认按应用分组树状聚合真实 CPU、按比例内存与 DRM 显卡占用，展开可见子进程树；支持整组及单进程核心绑定、优先级调节、暂停恢复与安全终止。",
            "Groups multi-process apps into an expandable tree with true CPU, proportional RAM, and DRM GPU totals, plus per-group and per-process pinning, priority, pause/resume, and termination.",
        )),
    );

    let proc_sort = Rc::new(Cell::new(ProcSortMode::Cpu));
    let proc_scope = Rc::new(Cell::new(ProcScopeFilter::User));
    let proc_view_mode = Rc::new(Cell::new(ProcViewMode::GroupedTree));
    let proc_show_all = Rc::new(Cell::new(false));
    let expanded_groups: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let all_procs_rc: Rc<RefCell<Vec<ProcessEntry>>> =
        Rc::new(RefCell::new(initial.top_cpu_procs.clone()));

    let btn_sort_cpu = make_pill_button(tr(loc, "按 CPU", "CPU"), true);
    let btn_sort_ram = make_pill_button(tr(loc, "按内存", "Memory"), false);
    let btn_sort_name = make_pill_button(tr(loc, "按名称", "Name"), false);
    let btn_live_refresh = gtk4::ToggleButton::with_label(tr(loc, "实时刷新", "Live 2s"));
    btn_live_refresh.add_css_class("nd-pill-btn");
    btn_live_refresh.set_active(false);
    if runtime.read_only_mode {
        btn_live_refresh.set_sensitive(false);
        btn_live_refresh.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&btn_live_refresh);
        btn_live_refresh.set_tooltip_text(Some(tr(
            loc,
            "每 2 秒自动采样并刷新进程列表（离开页面或操作菜单时自动暂停）",
            "Auto-refresh process list every 2 seconds (pauses when hidden or managing a process)",
        )));
    }
    let btn_proc_refresh = gtk4::Button::with_label(tr(loc, "刷新进程", "Refresh"));
    btn_proc_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_proc_refresh);

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_sort_name);
    proc_actions.append(&btn_live_refresh);
    proc_actions.append(&btn_proc_refresh);

    let proc_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按应用名、进程名、命令行或 PID 搜索进程…",
            "Search processes by app name, binary, cmdline, or PID...",
        ))
        .hexpand(true)
        .build();
    proc_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索进程",
        "Search processes",
    ))]);
    let btn_scope_user = make_pill_button(tr(loc, "用户进程", "User"), true);
    let btn_scope_all = make_pill_button(tr(loc, "全部进程", "All"), false);
    let btn_scope_gpu = make_pill_button(tr(loc, "仅显卡", "GPU Only"), false);
    proc_toolbar.append(&proc_search);
    proc_toolbar.append(&btn_scope_user);
    proc_toolbar.append(&btn_scope_all);
    proc_toolbar.append(&btn_scope_gpu);
    proc_body.append(&proc_toolbar);

    let proc_count_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let proc_count_lbl = gtk4::Label::new(None);
    proc_count_lbl.add_css_class("nd-caption");
    proc_count_lbl.add_css_class("nd-tabular");
    proc_count_lbl.set_halign(gtk4::Align::Start);
    proc_count_lbl.set_hexpand(true);
    configure_ellipsize(&proc_count_lbl, 28);
    let btn_view_tree = make_pill_button(tr(loc, "分组树", "Grouped"), true);
    btn_view_tree.set_tooltip_text(Some(tr(
        loc,
        "按应用/服务分组树状展示，自动汇总整组真实 CPU 与内存占用",
        "Group multi-process apps into an expandable tree with true aggregated CPU & RAM",
    )));
    let btn_view_flat = make_pill_button(tr(loc, "平铺", "Flat"), false);
    btn_view_flat.set_tooltip_text(Some(tr(
        loc,
        "平铺显示每个独立进程与 PID",
        "Show every individual process and PID in a flat list",
    )));
    let btn_proc_expand = make_pill_button(tr(loc, "展开全部", "Show All"), false);
    btn_proc_expand.set_visible(false);
    proc_count_bar.append(&proc_count_lbl);
    proc_count_bar.append(&btn_view_tree);
    proc_count_bar.append(&btn_view_flat);
    proc_count_bar.append(&btn_proc_expand);
    proc_body.append(&proc_count_bar);

    let proc_list_box = build_list();
    let proc_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(340)
        .max_content_height(500)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&proc_list_box)
        .build();

    let proc_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
        "Only processes owned by the active user UID can be controlled or terminated.",
    )));
    proc_status_lbl.add_css_class("nd-caption");
    proc_status_lbl.set_halign(gtk4::Align::Start);

    proc_body.append(&proc_scroller);
    proc_body.append(&proc_status_lbl);

    let refresh_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let render_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
    let refresh_procs_weak: ProcRefreshWeakSlot = Rc::downgrade(&refresh_procs_slot);
    let render_procs_weak: ProcRefreshWeakSlot = Rc::downgrade(&render_procs_slot);
    let active_popovers: Rc<Cell<u32>> = Rc::new(Cell::new(0));
    let pending_live_render: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let refresh_in_flight: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let live_timer_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let render_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let idx_ref = Rc::clone(app_index_rc);
        let topo_ref = Rc::clone(cpu_topo_rc);
        let sort_c = Rc::clone(&proc_sort);
        let scope_c = Rc::clone(&proc_scope);
        let view_c = Rc::clone(&proc_view_mode);
        let show_all_c = Rc::clone(&proc_show_all);
        let expanded_c = Rc::clone(&expanded_groups);
        let search_w = proc_search.clone();
        let list_w = proc_list_box;
        let count_w = proc_count_lbl;
        let expand_w = btn_proc_expand.clone();
        let st_lbl = proc_status_lbl.clone();
        let slot_r = refresh_procs_weak.clone();
        let render_slot_r = render_procs_weak.clone();
        let pop_cnt_r = Rc::clone(&active_popovers);
        let pend_r = Rc::clone(&pending_live_render);

        Rc::new(move || {
            let procs_guard = procs_ref.borrow();
            let q = search_w.text().trim().to_lowercase();
            let ctx = ProcessRowContext {
                rt: &rt,
                status_lbl: &st_lbl,
                coord: &coord_c,
                cpu_topo: &topo_ref,
                refresh_slot: &slot_r,
                render_slot: &render_slot_r,
                active_popovers: &pop_cnt_r,
                pending_render: &pend_r,
                locale: loc,
                self_pid: std::process::id() as i32,
            };
            match view_c.get() {
                ProcViewMode::GroupedTree => {
                    super::super::task_manager_tree::populate_grouped_process_tree(
                        &list_w,
                        &count_w,
                        &expand_w,
                        &procs_guard,
                        &idx_ref,
                        scope_c.get(),
                        sort_c.get(),
                        &q,
                        show_all_c.get(),
                        &expanded_c,
                        &ctx,
                    );
                }
                ProcViewMode::FlatList => {
                    let opts = ProcessViewOptions {
                        scope: scope_c.get(),
                        sort: sort_c.get(),
                        query: &q,
                        show_all: show_all_c.get(),
                    };
                    populate_process_rows(
                        &list_w,
                        &count_w,
                        &expand_w,
                        &procs_guard,
                        &idx_ref,
                        &opts,
                        &ctx,
                    );
                }
            }
        })
    };
    *render_procs_slot.borrow_mut() = Some(Rc::clone(&render_procs));

    render_procs();

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let procs_ref = Rc::clone(&all_procs_rc);
        let render_fn = Rc::clone(&render_procs);
        let in_flight = Rc::clone(&refresh_in_flight);
        let pop_cnt = Rc::clone(&active_popovers);
        let pend_render = Rc::clone(&pending_live_render);
        let btn_w = btn_proc_refresh.clone();
        let st_w = proc_status_lbl;

        Rc::new(move || {
            if in_flight.replace(true) {
                return;
            }
            btn_w.set_sensitive(false);
            let sampler = Arc::clone(&rt.process_sampler);
            let procs_done = Rc::clone(&procs_ref);
            let render_done = Rc::clone(&render_fn);
            let flight_done = Rc::clone(&in_flight);
            let pop_done = Rc::clone(&pop_cnt);
            let pend_done = Rc::clone(&pend_render);
            let btn_fin = btn_w.clone();
            let st_fin = st_w.clone();
            let coord_fin = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let mut guard = sampler
                            .lock()
                            .map_err(|_| "process sampler lock poisoned".to_string())?;
                        Ok::<_, String>(
                            guard
                                .get_or_insert_with(niridesk_sys::ProcessSampler::new)
                                .sample_all_processes(),
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    flight_done.set(false);
                    btn_fin.set_sensitive(true);
                    match res {
                        Ok(procs) => {
                            *procs_done.borrow_mut() = procs;
                            if pop_done.get() == 0 {
                                pend_done.set(false);
                                render_done();
                            } else {
                                pend_done.set(true);
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("刷新进程列表失败：{err}"),
                                UiLocale::EnUs => format!("Failed refreshing process list: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *refresh_procs_slot.borrow_mut() = Some(Rc::clone(&refresh_procs));

    let search_debounce: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let render_weak = Rc::downgrade(&render_procs);
        let timer_slot = Rc::clone(&search_debounce);
        proc_search.connect_search_changed(move |_| {
            if let Some(id) = timer_slot.borrow_mut().take() {
                id.remove();
            }
            let ren_cb = render_weak.clone();
            let slot_cb = Rc::clone(&timer_slot);
            let source_id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                *slot_cb.borrow_mut() = None;
                if let Some(render) = ren_cb.upgrade() {
                    render();
                }
            });
            *timer_slot.borrow_mut() = Some(source_id);
        });
    }
    {
        let refresh_clear = refresh_procs_slot;
        let render_clear = render_procs_slot;
        let search_timer_clear = search_debounce;
        proc_card.connect_destroy(move |_| {
            *refresh_clear.borrow_mut() = None;
            *render_clear.borrow_mut() = None;
            if let Some(id) = search_timer_clear.borrow_mut().take() {
                id.remove();
            }
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_cpu.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Cpu);
            set_pill_active(&b_cpu, true);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_ram.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Ram);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, true);
            set_pill_active(&b_name, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&proc_sort);
        let b_cpu = btn_sort_cpu;
        let b_ram = btn_sort_ram;
        let b_name = btn_sort_name.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_sort_name.connect_clicked(move |_| {
            sort_c.set(ProcSortMode::Name);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, false);
            set_pill_active(&b_name, true);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_user.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::User);
            show_all_c.set(false);
            set_pill_active(&b_u, true);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user.clone();
        let b_a = btn_scope_all.clone();
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_all.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::All);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, true);
            set_pill_active(&b_g, false);
            render_fn();
        });
    }
    {
        let scope_c = Rc::clone(&proc_scope);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_u = btn_scope_user;
        let b_a = btn_scope_all;
        let b_g = btn_scope_gpu.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_scope_gpu.connect_clicked(move |_| {
            scope_c.set(ProcScopeFilter::GpuOnly);
            show_all_c.set(false);
            set_pill_active(&b_u, false);
            set_pill_active(&b_a, false);
            set_pill_active(&b_g, true);
            render_fn();
        });
    }
    {
        let view_c = Rc::clone(&proc_view_mode);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_tree = btn_view_tree.clone();
        let b_flat = btn_view_flat.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_view_tree.connect_clicked(move |_| {
            view_c.set(ProcViewMode::GroupedTree);
            show_all_c.set(false);
            set_pill_active(&b_tree, true);
            set_pill_active(&b_flat, false);
            render_fn();
        });
    }
    {
        let view_c = Rc::clone(&proc_view_mode);
        let show_all_c = Rc::clone(&proc_show_all);
        let b_tree = btn_view_tree;
        let b_flat = btn_view_flat.clone();
        let render_fn = Rc::clone(&render_procs);
        btn_view_flat.connect_clicked(move |_| {
            view_c.set(ProcViewMode::FlatList);
            show_all_c.set(false);
            set_pill_active(&b_tree, false);
            set_pill_active(&b_flat, true);
            render_fn();
        });
    }
    {
        let show_all_c = Rc::clone(&proc_show_all);
        let render_fn = Rc::clone(&render_procs);
        btn_proc_expand.connect_clicked(move |_| {
            show_all_c.set(true);
            render_fn();
        });
    }
    {
        let ref_fn = Rc::clone(&refresh_procs);
        btn_proc_refresh.connect_clicked(move |_| ref_fn());
    }
    {
        let rt_t = runtime.clone();
        let coord_t = coord.clone();
        let scroller_w = sub_scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let timer_slot = Rc::clone(&live_timer_source);
        let ref_fn = Rc::clone(&refresh_procs);
        let pop_cnt = Rc::clone(&active_popovers);
        let in_flight = Rc::clone(&refresh_in_flight);
        let expected_gen = coord.generation();

        let sync_live_timer: Rc<dyn Fn(&gtk4::ToggleButton)> = {
            let rt_s = rt_t;
            let coord_s = coord_t;
            let sc_s = scroller_w;
            let tab_s = active_tab_ref;
            let slot_s = Rc::clone(&timer_slot);
            let ref_s = ref_fn;
            let pop_s = pop_cnt;
            let flight_s = in_flight;

            Rc::new(move |btn: &gtk4::ToggleButton| {
                if let Some(id) = slot_s.borrow_mut().take() {
                    id.remove();
                }
                if !btn.is_active() || rt_s.read_only_mode {
                    if rt_s.read_only_mode && btn.is_active() {
                        btn.set_active(false);
                    }
                    return;
                }
                let Some(sc_now) = sc_s.upgrade() else {
                    return;
                };
                if !sc_now.is_mapped() || !sc_now.is_visible() {
                    return;
                }
                if *tab_s.borrow() == StudioTab::PerformanceGaming && pop_s.get() == 0 {
                    ref_s();
                }

                let sc_cb = sc_s.clone();
                let btn_cb = btn.downgrade();
                let rt_cb = rt_s.clone();
                let coord_cb = coord_s.clone();
                let tab_cb = Rc::clone(&tab_s);
                let slot_cb = Rc::clone(&slot_s);
                let ref_cb = Rc::clone(&ref_s);
                let pop_cb = Rc::clone(&pop_s);
                let flight_cb = Rc::clone(&flight_s);

                let source_id = glib::timeout_add_local(Duration::from_secs(2), move || {
                    let Some(sc) = sc_cb.upgrade() else {
                        *slot_cb.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    let Some(toggle) = btn_cb.upgrade() else {
                        *slot_cb.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    if coord_cb.generation() != expected_gen || !toggle.is_active() {
                        *slot_cb.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    }
                    if rt_cb.read_only_mode || !sc.is_mapped() || !sc.is_visible() {
                        *slot_cb.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    }
                    if *tab_cb.borrow() != StudioTab::PerformanceGaming
                        || pop_cb.get() > 0
                        || flight_cb.get()
                    {
                        return glib::ControlFlow::Continue;
                    }
                    ref_cb();
                    glib::ControlFlow::Continue
                });
                *slot_s.borrow_mut() = Some(source_id);
            })
        };

        {
            let sync_toggle = Rc::clone(&sync_live_timer);
            btn_live_refresh.connect_toggled(move |btn| sync_toggle(btn));
        }
        {
            let sync_map = sync_live_timer;
            let btn_map = btn_live_refresh.downgrade();
            sub_scroller.connect_map(move |_| {
                if let Some(btn) = btn_map.upgrade()
                    && btn.is_active()
                {
                    sync_map(&btn);
                }
            });
        }
        {
            let timer_unmap = Rc::clone(&live_timer_source);
            sub_scroller.connect_unmap(move |_| {
                if let Some(id) = timer_unmap.borrow_mut().take() {
                    id.remove();
                }
            });
        }
    }
    {
        let timer_destroy = live_timer_source;
        sub_scroller.connect_destroy(move |_| {
            if let Some(id) = timer_destroy.borrow_mut().take() {
                id.remove();
            }
        });
    }

    proc_card
}
