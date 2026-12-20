//! Domain 6 Submodule — Live Process & DRM GPU Task Manager (`"perf-processes"`).
//!
//! - **What this file owns**:
//!   - Card `"perf-processes"` (sub-tab `"tasks"`): full searchable `/proc` process browser with
//!     User / All / GPU-Only scope pills, CPU / Memory / Name sorting, 2-second live auto-refresh
//!     (automatically paused while hidden, switched away from `"tasks"`, or inspecting a popover),
//!     and per-process detail/management popovers (`inspect_process_detail`,
//!     `inspect_process_resources` for Disk I/O, bounded `/proc/<pid>/fd` breakdown, and active
//!     TCP/UDP sockets, plus `set_process_nice`, live `apply_cpu_affinity_to_pid`,
//!     `SIGSTOP`/`SIGCONT`, and UID-guarded `SIGTERM`/`SIGKILL`).
//! - **Explicitly does NOT touch**: Never terminates PID 1, root-owned processes, or self PID,
//!   never invokes `sudo`/`pkexec` for read-only `/proc/<pid>/io` or `/proc/<pid>/fd` inspection
//!   (gracefully renders privilege boundary instead), never enables live timers in `read_only_mode`,
//!   and never leaks timers past widget destroy.
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` and weak widget handles
//!   on the 2s timer; dynamic binary names, cmdlines, `/dev/*` paths, socket endpoints, and cgroup
//!   paths carry `"nd-user-content"`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    CpuTopologyInfo, OpenFdBreakdown, ProcessDetailInfo, ProcessEntry, ProcessFdAccess,
    ProcessIoAccess, ProcessResourceInspection, SocketState, SystemOpsError,
    apply_cpu_affinity_to_pid, detect_cpu_topology, inspect_process_detail,
    inspect_process_resources, parse_linux_cpulist, set_process_nice, suspend_or_resume_process,
    terminate_user_process,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list,
    build_section_card, clear_box_children, configure_ellipsize, confirm_destructive,
    make_pill_button, score_search_match, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{format_bytes_compact, localize_process_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

type ProcRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type ProcRefreshWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcSortMode {
    Cpu,
    Ram,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcScopeFilter {
    User,
    All,
    GpuOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcViewMode {
    GroupedTree,
    FlatList,
}

pub(super) struct ProcessRowContext<'a> {
    pub rt: &'a StudioRuntime,
    pub status_lbl: &'a gtk4::Label,
    pub coord: &'a DomainCoordinator,
    pub cpu_topo: &'a Rc<CpuTopologyInfo>,
    pub refresh_slot: &'a ProcRefreshWeakSlot,
    pub render_slot: &'a ProcRefreshWeakSlot,
    pub active_popovers: &'a Rc<Cell<u32>>,
    pub pending_render: &'a Rc<Cell<bool>>,
    pub locale: UiLocale,
    pub self_pid: i32,
}

struct ProcessViewOptions<'a> {
    scope: ProcScopeFilter,
    sort: ProcSortMode,
    query: &'a str,
    show_all: bool,
}

const DEFAULT_PROCESS_DISPLAY_CAP: usize = 160;
pub(super) const DEFAULT_GROUP_DISPLAY_CAP: usize = 96;

/// Build Card `"perf-processes"` for Sub-Tab 4 (`"tasks"`).
///
/// The 2s live auto-refresh timer tracks `sub_scroller`'s mapped/visible state so polling stops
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
                    super::task_manager_tree::populate_grouped_process_tree(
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

pub(super) fn format_mem_badge_tooltip(proc: &ProcessEntry, locale: UiLocale) -> String {
    let eff = format_bytes_compact(proc.effective_mem_kib().saturating_mul(1024));
    let rss = format_bytes_compact(proc.rss_kib.saturating_mul(1024));
    match locale {
        UiLocale::ZhCn => {
            if proc.pss_kib.is_some() && proc.rss_kib > proc.effective_mem_kib() {
                format!("真实按比例内存：{eff}（常驻内存：{rss}）")
            } else if proc.pss_kib.is_some() {
                format!("真实按比例内存：{eff}")
            } else {
                format!("常驻内存：{eff}（受权限限制按常驻内存估算）")
            }
        }
        UiLocale::EnUs => {
            if proc.pss_kib.is_some() && proc.rss_kib > proc.effective_mem_kib() {
                format!("Proportional memory: {eff} (resident: {rss})")
            } else if proc.pss_kib.is_some() {
                format!("Proportional memory: {eff}")
            } else {
                format!("Resident memory: {eff} (privileged fallback estimate)")
            }
        }
    }
}

fn populate_process_rows(
    container: &gtk4::Box,
    count_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    procs: &[ProcessEntry],
    app_index: &DesktopAppIndex,
    opts: &ProcessViewOptions<'_>,
    ctx: &ProcessRowContext<'_>,
) {
    let locale = ctx.locale;
    clear_box_children(container);
    if procs.is_empty() {
        count_lbl.set_text(tr(locale, "当前暂无进程数据", "No process data"));
        expand_btn.set_visible(false);
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "点击刷新进程加载实时系统任务列表。",
            "Click Refresh to load active system processes.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let searching = !opts.query.trim().is_empty();
    let mut filtered: Vec<(u32, &ProcessEntry, Option<String>, Option<String>)> = Vec::new();
    let mut hidden_other_scope: usize = 0;

    // Resolve each process's desktop icon/name once and count cross-scope search matches in the
    // same pass so typing never performs duplicate index lookups.
    for p in procs {
        let in_scope = match opts.scope {
            ProcScopeFilter::User => p.owned_by_current_user,
            ProcScopeFilter::All => true,
            ProcScopeFilter::GpuOnly => p.uses_drm_gpu,
        };
        if !in_scope && (!searching || opts.scope == ProcScopeFilter::All) {
            continue;
        }
        let (icon_spec, friendly) = app_index.resolve_for_process(p, locale);
        let pid_str = p.pid.to_string();
        let Some(score) = score_search_match(
            opts.query,
            &[friendly.as_deref().unwrap_or(""), &p.name, &pid_str],
            &[&p.cmdline],
        ) else {
            continue;
        };
        if in_scope {
            filtered.push((score, p, icon_spec, friendly));
        } else {
            hidden_other_scope += 1;
        }
    }

    match opts.sort {
        ProcSortMode::Cpu => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    b.1.cpu_percent
                        .partial_cmp(&a.1.cpu_percent)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.1.effective_mem_kib().cmp(&a.1.effective_mem_kib()))
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Ram => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| b.1.effective_mem_kib().cmp(&a.1.effective_mem_kib()))
                    .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
        ProcSortMode::Name => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| {
                    let an = a.3.as_deref().unwrap_or(&a.1.name).to_ascii_lowercase();
                    let bn = b.3.as_deref().unwrap_or(&b.1.name).to_ascii_lowercase();
                    an.cmp(&bn)
                })
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
    }

    let total_matched = filtered.len();
    let total_all = procs.len();
    let limit = if opts.show_all || searching {
        total_matched
    } else {
        total_matched.min(DEFAULT_PROCESS_DISPLAY_CAP)
    };
    expand_btn.set_visible(total_matched > limit);

    count_lbl.set_text(&match locale {
        UiLocale::ZhCn => {
            if hidden_other_scope > 0 {
                format!(
                    "共显示 {total_matched} 个进程（另有 {hidden_other_scope} 个匹配项在「全部进程」中）"
                )
            } else if limit < total_matched {
                format!("显示前 {limit} / {total_matched} 个匹配进程（系统总计 {total_all} 个）")
            } else {
                format!("共显示 {total_matched} 个进程（系统总计 {total_all} 个）")
            }
        }
        UiLocale::EnUs => {
            if hidden_other_scope > 0 {
                format!(
                    "Showing {total_matched} processes ({hidden_other_scope} more matches under All)"
                )
            } else if limit < total_matched {
                format!("Showing {limit} of {total_matched} matching processes ({total_all} total)")
            } else {
                format!("Showing {total_matched} processes ({total_all} total)")
            }
        }
    });

    if filtered.is_empty() {
        let empty_msg = if hidden_other_scope > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "当前筛选范围无匹配进程，但系统进程中另有 {hidden_other_scope} 个匹配项，点击「全部进程」即可查看。"
                ),
                UiLocale::EnUs => format!(
                    "No matches in this filter, but {hidden_other_scope} matching processes exist under All."
                ),
            }
        } else {
            tr(
                locale,
                "未找到符合筛选条件的进程。",
                "No processes match the current filter.",
            )
            .to_string()
        };
        let empty = gtk4::Label::new(Some(&empty_msg));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (_, proc, icon_spec, friendly) in filtered.into_iter().take(limit) {
        let row = build_process_row_widget(
            proc,
            icon_spec.as_deref(),
            friendly.as_deref(),
            None,
            None,
            ctx,
        );
        container.append(&row);
    }
}

/// Build a single process row (used for flat mode, single-process groups, and indented tree
/// children inside multi-process groups) sharing the exact same Manage popover and Terminate flow.
pub(super) fn build_process_row_widget(
    proc: &ProcessEntry,
    icon_spec: Option<&str>,
    friendly: Option<&str>,
    role_tag: Option<&str>,
    indent_depth: Option<(u8, bool)>,
    ctx: &ProcessRowContext<'_>,
) -> gtk4::Box {
    let locale = ctx.locale;
    let is_child = indent_depth.is_some();
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, if is_child { 6 } else { 8 });
    if let Some((depth, is_last)) = indent_depth {
        row.add_css_class("nd-proc-child-row");
        let guide = gtk4::Label::new(Some(if is_last { "└─" } else { "├─" }));
        guide.add_css_class("nd-proc-tree-guide");
        guide.set_margin_start(14 + i32::from(depth) * 14);
        guide.set_valign(gtk4::Align::Center);
        row.append(&guide);
    } else {
        row.add_css_class("nd-row");
        row.add_css_class("compact");
    }

    let icon_w = app_icon_widget(
        icon_spec,
        "application-x-executable-symbolic",
        if is_child { 16 } else { 20 },
    );
    row.append(&icon_w);

    let base_title = match friendly {
        Some(app_title) if !app_title.eq_ignore_ascii_case(proc.name.trim()) => {
            format!("{app_title} ({})", proc.name.trim())
        }
        Some(app_title) => app_title.to_string(),
        None => localize_process_label(&proc.name, &proc.cmdline, proc.pid, locale),
    };
    let title_text = match role_tag {
        Some(role) if is_child => format!("{base_title} · {role}"),
        _ => base_title,
    };

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    info_col.add_css_class("nd-user-content");
    info_col.set_hexpand(true);

    let name_lbl = gtk4::Label::new(Some(&title_text));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, if is_child { 22 } else { 32 });
    info_col.append(&name_lbl);

    let cmd_clean = proc.cmdline.trim();
    if !cmd_clean.is_empty() && cmd_clean != title_text {
        let cmd_lbl = gtk4::Label::new(Some(cmd_clean));
        cmd_lbl.add_css_class("nd-caption");
        cmd_lbl.add_css_class("nd-user-content");
        cmd_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&cmd_lbl, if is_child { 34 } else { 44 });
        info_col.append(&cmd_lbl);
    }
    if !cmd_clean.is_empty() {
        info_col.set_tooltip_text(Some(cmd_clean));
    }
    row.append(&info_col);

    if proc.uses_drm_gpu {
        let gpu_pill = gtk4::Label::new(Some("DRM GPU"));
        gpu_pill.add_css_class("nd-badge");
        gpu_pill.add_css_class("nd-badge-accent");
        row.append(&gpu_pill);
    }

    let pid_pill = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
    pid_pill.add_css_class("nd-badge");
    pid_pill.add_css_class("nd-tabular");

    let cpu_pill = gtk4::Label::new(Some(&format!("CPU {:.1}%", proc.cpu_percent)));
    cpu_pill.add_css_class("nd-badge");
    cpu_pill.add_css_class("nd-tabular");

    let mem_pill = gtk4::Label::new(Some(&format_bytes_compact(
        proc.effective_mem_kib().saturating_mul(1024),
    )));
    mem_pill.add_css_class("nd-badge");
    mem_pill.add_css_class("nd-tabular");
    mem_pill.set_tooltip_text(Some(&format_mem_badge_tooltip(proc, locale)));

    row.append(&pid_pill);
    row.append(&cpu_pill);
    row.append(&mem_pill);

    let is_user_controllable =
        proc.owned_by_current_user && proc.pid > 1 && proc.pid != ctx.self_pid;
    let inspect_btn = gtk4::MenuButton::builder()
        .label(if is_user_controllable {
            tr(locale, "控制", "Manage")
        } else {
            tr(locale, "详情", "Inspect")
        })
        .valign(gtk4::Align::Center)
        .build();
    inspect_btn.add_css_class("nd-cpu-menu");
    if ctx.rt.read_only_mode {
        inspect_btn.set_sensitive(false);
        inspect_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&inspect_btn);
        inspect_btn.set_tooltip_text(Some(if is_user_controllable {
            tr(
                locale,
                "查看进程读写、文件描述符与套接字详情，调节优先级、绑定核心或暂停/恢复",
                "Inspect process I/O, open FDs, and sockets, adjust priority, pin cores, or pause/resume",
            )
        } else {
            tr(
                locale,
                "只读查看进程拓扑、磁盘读写、文件描述符与活跃网络连接",
                "Read-only inspection of process telemetry, disk I/O, open FDs, and sockets",
            )
        }));
        let proc_owned = proc.clone();
        let icon_owned = icon_spec.map(ToOwned::to_owned);
        let title_owned = title_text;
        let topo_c = Rc::clone(ctx.cpu_topo);
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let ref_slot_c = ctx.refresh_slot.clone();
        let ren_slot_c = ctx.render_slot.clone();
        let pop_cnt_c = Rc::clone(ctx.active_popovers);
        let pend_c = Rc::clone(ctx.pending_render);

        inspect_btn.set_create_popup_func(move |mb| {
            let pop = build_process_manage_popover(
                mb,
                &proc_owned,
                icon_owned.as_deref(),
                &title_owned,
                is_user_controllable,
                &topo_c,
                &rt_c,
                &st_c,
                &coord_c,
                &ref_slot_c,
                &ren_slot_c,
                &pop_cnt_c,
                &pend_c,
                locale,
            );
            mb.set_popover(Some(&pop));
        });
    }
    row.append(&inspect_btn);

    let can_kill = !ctx.rt.read_only_mode && is_user_controllable;
    let kill_btn = gtk4::Button::with_label(if is_child {
        tr(locale, "结束", "End")
    } else {
        tr(locale, "结束进程", "Terminate")
    });
    kill_btn.add_css_class("nd-action-danger");
    kill_btn.set_sensitive(can_kill);
    if ctx.rt.read_only_mode {
        kill_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if can_kill {
        set_pointer(&kill_btn);
        let target_pid = proc.pid;
        let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, locale);
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let slot_c = ctx.refresh_slot.clone();
        kill_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = match locale {
                UiLocale::ZhCn => format!("结束进程 {disp_name} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Terminate {disp_name} (PID {target_pid})?"),
            };
            let body = tr(
                locale,
                "将向该用户进程发送终止信号 (SIGTERM)，未保存的数据可能会丢失。",
                "This sends SIGTERM to terminate the user process; unsaved work may be lost.",
            );
            let accept = tr(locale, "结束进程", "Terminate");
            let btn_confirm = btn.clone();
            let rt_bg = rt_c.clone();
            let st_done = st_c.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            confirm_destructive(Some(btn), &heading, body, accept, move || {
                btn_confirm.set_sensitive(false);
                let btn_fin = btn_confirm.clone();
                let st_fin = st_done.clone();
                let coord_fin = coord_done.clone();
                let slot_fin = slot_done.clone();
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process(target_pid, false).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(()) => {
                            let msg = match locale {
                                UiLocale::ZhCn => {
                                    format!("已向进程 PID {target_pid} 发送退出信号。")
                                }
                                UiLocale::EnUs => {
                                    format!("Sent termination signal to PID {target_pid}.")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(err) => {
                            btn_fin.set_sensitive(true);
                            let msg = match locale {
                                UiLocale::ZhCn => format!("结束进程失败：{err}"),
                                UiLocale::EnUs => format!("Failed terminating process: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    },
                );
            });
        });
    }
    row.append(&kill_btn);

    row
}

fn format_nice_value(nice: i32) -> String {
    if nice > 0 {
        format!("+{nice}")
    } else {
        nice.to_string()
    }
}

fn process_priority_presets(locale: UiLocale) -> [(i32, &'static str); 4] {
    [
        (-5, tr(locale, "高优先 (-5)", "High (-5)")),
        (0, tr(locale, "标准 (0)", "Normal (0)")),
        (10, tr(locale, "后台 (+10)", "Background (+10)")),
        (19, tr(locale, "极低 (+19)", "Idle (+19)")),
    ]
}

pub(super) fn build_process_affinity_presets(
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> Vec<(String, Vec<u32>)> {
    let mut presets = Vec::new();
    if !topo.all_online_ids.is_empty() {
        presets.push((
            tr(locale, "全部核心", "All Cores").to_string(),
            topo.all_online_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 P 核", "P-Cores").to_string(),
            topo.p_core_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 E 核", "E-Cores").to_string(),
            topo.e_core_ids.clone(),
        ));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((tr(locale, "物理核", "Physical").to_string(), phys));
        }
        if topo.is_hybrid && !topo.p_core_ids.is_empty() {
            let p_ht = topo.p_cores_with_ht_ids();
            if p_ht != topo.p_core_ids && p_ht != topo.all_online_ids {
                presets.push((tr(locale, "P 核 + 超线程", "P + HT").to_string(), p_ht));
            }
        }
    }
    presets
}

fn make_detail_kv_labels(
    key_text: &str,
    value_tabular: bool,
    user_content: bool,
) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key_text));
    k.add_css_class("nd-caption");
    k.set_halign(gtk4::Align::Start);

    let v = gtk4::Label::new(Some("—"));
    v.add_css_class("nd-caption");
    if value_tabular {
        v.add_css_class("nd-tabular");
    }
    if user_content {
        v.add_css_class("nd-user-content");
    }
    v.set_halign(gtk4::Align::Start);
    v.set_hexpand(true);
    (k, v)
}

fn format_socket_state_badge(state: SocketState, locale: UiLocale) -> (&'static str, BadgeKind) {
    match state {
        SocketState::Listen => (tr(locale, "监听中", "LISTEN"), BadgeKind::Accent),
        SocketState::Bound => (tr(locale, "已绑定", "BOUND"), BadgeKind::Accent),
        SocketState::Established => (tr(locale, "已连接", "ESTABLISHED"), BadgeKind::Ok),
        SocketState::SynSent => (tr(locale, "请求中", "SYN_SENT"), BadgeKind::Warn),
        SocketState::SynRecv => (tr(locale, "握手中", "SYN_RECV"), BadgeKind::Warn),
        SocketState::TimeWait => (tr(locale, "等待释放", "TIME_WAIT"), BadgeKind::Neutral),
        SocketState::CloseWait => (tr(locale, "等待关闭", "CLOSE_WAIT"), BadgeKind::Warn),
        SocketState::FinWait1 | SocketState::FinWait2 | SocketState::Closing | SocketState::LastAck => {
            (tr(locale, "关闭中", "CLOSING"), BadgeKind::Neutral)
        }
        SocketState::Close | SocketState::Unknown(_) => {
            (tr(locale, "已关闭", "CLOSED"), BadgeKind::Neutral)
        }
    }
}

fn format_fd_breakdown_pills(b: &OpenFdBreakdown, locale: UiLocale) -> Vec<String> {
    let mut pills = vec![
        format!("{}: {}", tr(locale, "常规文件", "Files"), b.regular_files),
        format!("{}: {}", tr(locale, "管道", "Pipes"), b.pipes),
        format!("{}: {}", tr(locale, "套接字", "Sockets"), b.sockets),
        if b.epoll_count > 0 || b.eventfd_count > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "匿名句柄: {}（轮询 {} / 事件 {}）",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
                UiLocale::EnUs => format!(
                    "Anon: {} (epoll {} / eventfd {})",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
            }
        } else {
            format!("{}: {}", tr(locale, "匿名句柄", "Anon"), b.anon_inodes)
        },
        format!("{}: {}", tr(locale, "设备", "Devices"), b.devices),
    ];
    if b.other > 0 {
        pills.push(format!("{}: {}", tr(locale, "其他", "Other"), b.other));
    }
    pills
}

type AffinityPresetButtons = Rc<RefCell<Vec<(String, Vec<u32>, gtk4::Button)>>>;

#[allow(clippy::too_many_arguments)]
fn build_process_manage_popover(
    menu_btn: &gtk4::MenuButton,
    proc: &ProcessEntry,
    icon_spec: Option<&str>,
    display_title: &str,
    is_user_controllable: bool,
    topo: &Rc<CpuTopologyInfo>,
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    refresh_slot: &ProcRefreshWeakSlot,
    render_slot: &ProcRefreshWeakSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let dirty_flag = Rc::new(Cell::new(false));
    let counted = Rc::new(Cell::new(false));
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_show(move |_| {
            if !c_flag.replace(true) {
                cnt.set(cnt.get().saturating_add(1));
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        let pend = Rc::clone(pending_render);
        let ren_slot = render_slot.clone();
        let ref_slot = refresh_slot.clone();
        let dirty = Rc::clone(&dirty_flag);
        popover.connect_closed(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
            if cnt.get() == 0 {
                if dirty.replace(false) {
                    if let Some(rc) = ref_slot.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                } else if pend.replace(false)
                    && let Some(rc) = ren_slot.upgrade()
                    && let Some(ref f) = *rc.borrow()
                {
                    f();
                }
            }
        });
    }
    {
        let cnt = Rc::clone(active_popovers);
        let c_flag = Rc::clone(&counted);
        popover.connect_destroy(move |_| {
            if c_flag.replace(false) {
                cnt.set(cnt.get().saturating_sub(1));
            }
        });
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(420, -1);

    let pop_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(640)
        .propagate_natural_height(true)
        .child(&root)
        .build();

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(icon_spec, "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(display_title));
    title_lbl.add_css_class("nd-nav-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 28);

    let init_sub = if proc.cmdline.trim().is_empty() {
        proc.name.trim()
    } else {
        proc.cmdline.trim()
    };
    let sub_lbl = gtk4::Label::new(Some(init_sub));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 40);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let pop_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    pop_refresh_btn.set_valign(gtk4::Align::Center);
    head.append(&pop_refresh_btn);

    let pid_badge = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
    pid_badge.add_css_class("nd-badge");
    pid_badge.add_css_class("nd-badge-accent");
    pid_badge.add_css_class("nd-tabular");
    pid_badge.set_valign(gtk4::Align::Center);
    head.append(&pid_badge);
    root.append(&head);

    let pop_list = build_list();

    let detail_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    detail_card.add_css_class("nd-row");

    let detail_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let detail_title = gtk4::Label::new(Some(tr(loc, "进程详情与内核拓扑", "Process Telemetry")));
    detail_title.add_css_class("nd-row-title");
    detail_title.set_halign(gtk4::Align::Start);
    detail_title.set_hexpand(true);

    let detail_badge = gtk4::Label::new(None);
    set_badge_state(
        &detail_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    detail_head.append(&detail_title);
    detail_head.append(&detail_badge);
    detail_card.append(&detail_head);

    let detail_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(4)
        .hexpand(true)
        .build();

    let (pid_k, pid_val) = make_detail_kv_labels(tr(loc, "PID", "PID"), true, true);
    let (ppid_k, ppid_val) = make_detail_kv_labels(tr(loc, "父 PID", "Parent PID"), true, true);
    let (threads_k, threads_val) = make_detail_kv_labels(tr(loc, "线程数", "Threads"), true, true);
    let (nice_k, nice_val) = make_detail_kv_labels(tr(loc, "优先级", "Nice"), true, true);
    let (state_k, state_val) = make_detail_kv_labels(tr(loc, "进程状态", "State"), false, true);
    let (rss_k, rss_val) = make_detail_kv_labels(tr(loc, "物理内存", "Memory"), true, true);
    let (cpus_k, cpus_val) = make_detail_kv_labels(tr(loc, "允许核心", "Allowed CPUs"), true, true);
    let (cgroup_k, cgroup_val) =
        make_detail_kv_labels(tr(loc, "cgroup 路径", "cgroup Path"), false, true);
    configure_ellipsize(&cpus_val, 34);
    configure_ellipsize(&cgroup_val, 38);

    pid_val.set_text(&proc.pid.to_string());
    rss_val.set_text(&format_bytes_compact(proc.rss_kib * 1024));

    detail_grid.attach(&pid_k, 0, 0, 1, 1);
    detail_grid.attach(&pid_val, 1, 0, 1, 1);
    detail_grid.attach(&ppid_k, 2, 0, 1, 1);
    detail_grid.attach(&ppid_val, 3, 0, 1, 1);

    detail_grid.attach(&threads_k, 0, 1, 1, 1);
    detail_grid.attach(&threads_val, 1, 1, 1, 1);
    detail_grid.attach(&nice_k, 2, 1, 1, 1);
    detail_grid.attach(&nice_val, 3, 1, 1, 1);

    detail_grid.attach(&state_k, 0, 2, 1, 1);
    detail_grid.attach(&state_val, 1, 2, 1, 1);
    detail_grid.attach(&rss_k, 2, 2, 1, 1);
    detail_grid.attach(&rss_val, 3, 2, 1, 1);

    detail_grid.attach(&cpus_k, 0, 3, 1, 1);
    detail_grid.attach(&cpus_val, 1, 3, 3, 1);

    detail_grid.attach(&cgroup_k, 0, 4, 1, 1);
    detail_grid.attach(&cgroup_val, 1, 4, 3, 1);

    detail_card.append(&detail_grid);
    pop_list.append(&detail_card);

    // Per-Process Disk I/O & Open FD Breakdown row
    let io_fd_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    io_fd_card.add_css_class("nd-row");

    let io_fd_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let io_fd_title = gtk4::Label::new(Some(tr(
        loc,
        "磁盘读写与文件描述符 FD",
        "Disk I/O & Open FD Breakdown",
    )));
    io_fd_title.add_css_class("nd-row-title");
    io_fd_title.set_halign(gtk4::Align::Start);
    io_fd_title.set_hexpand(true);

    let io_fd_badge = gtk4::Label::new(None);
    set_badge_state(
        &io_fd_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
    io_fd_badge.add_css_class("nd-tabular");
    io_fd_head.append(&io_fd_title);
    io_fd_head.append(&io_fd_badge);
    io_fd_card.append(&io_fd_head);

    let io_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(4)
        .hexpand(true)
        .build();
    let (disk_io_k, disk_io_val) =
        make_detail_kv_labels(tr(loc, "磁盘读 / 写", "Disk Read / Write"), true, false);
    let (char_io_k, char_io_val) =
        make_detail_kv_labels(tr(loc, "字符读 / 写", "Char Read / Write"), true, false);
    io_grid.attach(&disk_io_k, 0, 0, 1, 1);
    io_grid.attach(&disk_io_val, 1, 0, 1, 1);
    io_grid.attach(&char_io_k, 2, 0, 1, 1);
    io_grid.attach(&char_io_val, 3, 0, 1, 1);
    io_fd_card.append(&io_grid);

    let fd_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(4)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    io_fd_card.append(&fd_flow);

    let dev_paths_lbl = gtk4::Label::new(None);
    dev_paths_lbl.add_css_class("nd-caption");
    dev_paths_lbl.add_css_class("nd-user-content");
    dev_paths_lbl.set_halign(gtk4::Align::Start);
    dev_paths_lbl.set_xalign(0.0);
    dev_paths_lbl.set_wrap(true);
    dev_paths_lbl.set_visible(false);
    io_fd_card.append(&dev_paths_lbl);

    let io_fd_note_lbl = gtk4::Label::new(None);
    io_fd_note_lbl.add_css_class("nd-caption");
    io_fd_note_lbl.set_halign(gtk4::Align::Start);
    io_fd_note_lbl.set_xalign(0.0);
    io_fd_note_lbl.set_wrap(true);
    io_fd_note_lbl.set_visible(false);
    io_fd_card.append(&io_fd_note_lbl);
    pop_list.append(&io_fd_card);

    // Active TCP/UDP Sockets row
    let sockets_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    sockets_card.add_css_class("nd-row");

    let sock_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sock_title = gtk4::Label::new(Some(tr(
        loc,
        "活跃 TCP / UDP 套接字",
        "Active TCP / UDP Sockets",
    )));
    sock_title.add_css_class("nd-row-title");
    sock_title.set_halign(gtk4::Align::Start);
    sock_title.set_hexpand(true);

    let sock_count_badge = gtk4::Label::new(Some("0"));
    sock_count_badge.add_css_class("nd-badge");
    sock_count_badge.add_css_class("nd-tabular");
    sock_head.append(&sock_title);
    sock_head.append(&sock_count_badge);
    sockets_card.append(&sock_head);

    let sock_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let sock_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(150)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&sock_list_box)
        .build();
    sockets_card.append(&sock_scroller);
    pop_list.append(&sockets_card);

    let prio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    prio_card.add_css_class("nd-row");
    let prio_title = gtk4::Label::new(Some(tr(loc, "进程优先级预设", "Process Priority Presets")));
    prio_title.add_css_class("nd-row-title");
    prio_title.set_halign(gtk4::Align::Start);
    prio_card.append(&prio_title);

    let prio_hint = gtk4::Label::new(Some(tr(
        loc,
        "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
        "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
    )));
    prio_hint.add_css_class("nd-caption");
    prio_hint.set_halign(gtk4::Align::Start);
    prio_hint.set_xalign(0.0);
    prio_hint.set_wrap(true);
    prio_card.append(&prio_hint);

    let prio_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    let prio_btns: Rc<RefCell<Vec<(i32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (nice_val_preset, lbl) in process_priority_presets(loc) {
        let b = make_pill_button(lbl, false);
        prio_row.insert(&b, -1);
        if let Some(child) = prio_row.last_child() {
            child.set_focusable(false);
        }
        prio_btns.borrow_mut().push((nice_val_preset, b));
    }
    prio_card.append(&prio_row);
    pop_list.append(&prio_card);

    let aff_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    aff_card.add_css_class("nd-row");
    let aff_title = gtk4::Label::new(Some(tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity")));
    aff_title.add_css_class("nd-row-title");
    aff_title.set_halign(gtk4::Align::Start);
    aff_card.append(&aff_title);

    let aff_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(5)
        .hexpand(true)
        .build();
    let aff_btns: AffinityPresetButtons = Rc::new(RefCell::new(Vec::new()));
    if !topo.all_online_ids.is_empty() {
        for (label, cpus) in build_process_affinity_presets(topo, loc) {
            let b = make_pill_button(&label, false);
            aff_flow.insert(&b, -1);
            if let Some(child) = aff_flow.last_child() {
                child.set_focusable(false);
            }
            aff_btns.borrow_mut().push((label, cpus, b));
        }
    }
    aff_card.append(&aff_flow);
    pop_list.append(&aff_card);

    let state_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    state_card.add_css_class("nd-row");
    let state_title = gtk4::Label::new(Some(tr(loc, "进程状态控制", "Process State Control")));
    state_title.add_css_class("nd-row-title");
    state_title.set_halign(gtk4::Align::Start);
    state_card.append(&state_title);

    let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pause_btn = make_pill_button(tr(loc, "暂停", "Pause (SIGSTOP)"), false);
    let resume_btn = make_pill_button(tr(loc, "恢复", "Resume (SIGCONT)"), false);
    let ctrl_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ctrl_spacer.set_hexpand(true);
    let force_kill_btn = gtk4::Button::with_label(tr(loc, "强制终止", "Force Kill"));
    force_kill_btn.add_css_class("nd-action-danger");
    set_pointer(&force_kill_btn);

    ctrl_row.append(&pause_btn);
    ctrl_row.append(&resume_btn);
    ctrl_row.append(&ctrl_spacer);
    ctrl_row.append(&force_kill_btn);
    state_card.append(&ctrl_row);
    pop_list.append(&state_card);
    root.append(&pop_list);

    let readonly_note_lbl = gtk4::Label::new(Some(tr(
        loc,
        "当前进程非本用户所属或受会话保护，仅开放只读查看。",
        "Process is privileged or protected; read-only inspection enabled.",
    )));
    readonly_note_lbl.add_css_class("nd-caption");
    readonly_note_lbl.set_halign(gtk4::Align::Start);
    readonly_note_lbl.set_xalign(0.0);
    readonly_note_lbl.set_wrap(true);
    if !is_user_controllable {
        prio_card.set_visible(false);
        aff_card.set_visible(false);
        state_card.set_visible(false);
        root.append(&readonly_note_lbl);
    }

    let pop_msg_lbl = gtk4::Label::new(None);
    pop_msg_lbl.add_css_class("nd-caption");
    pop_msg_lbl.add_css_class("nd-user-content");
    pop_msg_lbl.set_halign(gtk4::Align::Start);
    pop_msg_lbl.set_xalign(0.0);
    pop_msg_lbl.set_wrap(true);
    pop_msg_lbl.set_visible(false);
    root.append(&pop_msg_lbl);

    let target_pid = proc.pid;
    let disp_name = localize_process_label(&proc.name, &proc.cmdline, target_pid, loc);

    let reload_detail: Rc<dyn Fn()> = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let root_w = root.downgrade();
        let badge_w = detail_badge.clone();
        let sub_w = sub_lbl;
        let pid_w = pid_val;
        let ppid_w = ppid_val;
        let thr_w = threads_val;
        let nice_w = nice_val;
        let st_w = state_val;
        let rss_w = rss_val;
        let cpus_w = cpus_val;
        let cg_w = cgroup_val;
        let io_fd_badge_w = io_fd_badge.clone();
        let disk_io_w = disk_io_val.clone();
        let char_io_w = char_io_val.clone();
        let fd_flow_w = fd_flow.clone();
        let dev_paths_w = dev_paths_lbl.clone();
        let io_fd_note_w = io_fd_note_lbl.clone();
        let sock_cnt_w = sock_count_badge.clone();
        let sock_list_w = sock_list_box.clone();
        let prio_b = Rc::clone(&prio_btns);
        let aff_b = Rc::clone(&aff_btns);
        let pause_w = pause_btn.clone();
        let resume_w = resume_btn.clone();

        Rc::new(move || {
            set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
            set_badge_state(
                &io_fd_badge_w,
                BadgeKind::Neutral,
                tr(loc, "读取中…", "Loading..."),
            );
            let root_chk = root_w.clone();
            let badge_fin = badge_w.clone();
            let sub_fin = sub_w.clone();
            let pid_fin = pid_w.clone();
            let ppid_fin = ppid_w.clone();
            let thr_fin = thr_w.clone();
            let nice_fin = nice_w.clone();
            let st_fin = st_w.clone();
            let rss_fin = rss_w.clone();
            let cpus_fin = cpus_w.clone();
            let cg_fin = cg_w.clone();
            let io_fd_badge_fin = io_fd_badge_w.clone();
            let disk_io_fin = disk_io_w.clone();
            let char_io_fin = char_io_w.clone();
            let fd_flow_fin = fd_flow_w.clone();
            let dev_paths_fin = dev_paths_w.clone();
            let io_fd_note_fin = io_fd_note_w.clone();
            let sock_cnt_fin = sock_cnt_w.clone();
            let sock_list_fin = sock_list_w.clone();
            let prio_fin = Rc::clone(&prio_b);
            let aff_fin = Rc::clone(&aff_b);
            let pause_fin = pause_w.clone();
            let resume_fin = resume_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let detail =
                            inspect_process_detail(target_pid).map_err(|e| e.to_string());
                        let resources = inspect_process_resources(target_pid);
                        (detail, resources)
                    })
                    .await
                    .map_err(|e| e.to_string())
                },
                move |joined: Result<(Result<ProcessDetailInfo, String>, ProcessResourceInspection), String>| {
                    if root_chk.upgrade().is_none() {
                        return;
                    }
                    let (res, resources) = match joined {
                        Ok(pair) => pair,
                        Err(err) => (
                            Err(err),
                            ProcessResourceInspection {
                                pid: target_pid,
                                io: ProcessIoAccess::NotFound,
                                fds: ProcessFdAccess::NotFound,
                            },
                        ),
                    };

                    match res {
                        Ok(info) => {
                            let is_stopped = info.state.trim_start().starts_with(['T', 't']);
                            if is_stopped {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Warn,
                                    tr(loc, "已暂停", "Paused"),
                                );
                            } else {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Ok,
                                    tr(loc, "运行中", "Active"),
                                );
                            }
                            set_pill_active(&pause_fin, is_stopped);
                            set_pill_active(&resume_fin, false);

                            if let Some(ref exe) = info.exe_path
                                && !exe.trim().is_empty()
                            {
                                sub_fin.set_text(exe);
                                sub_fin.set_tooltip_text(Some(exe));
                            } else if !info.cmdline.trim().is_empty() {
                                sub_fin.set_text(&info.cmdline);
                                sub_fin.set_tooltip_text(Some(&info.cmdline));
                            }

                            pid_fin.set_text(&info.pid.to_string());
                            ppid_fin.set_text(&info.ppid.to_string());
                            thr_fin.set_text(&info.threads.to_string());
                            nice_fin.set_text(&format_nice_value(info.nice));
                            st_fin.set_text(&info.state);
                            rss_fin.set_text(&format_bytes_compact(info.vm_rss_kib * 1024));

                            let cpus_txt = if info.cpus_allowed_list.is_empty() {
                                "—"
                            } else {
                                &info.cpus_allowed_list
                            };
                            cpus_fin.set_text(cpus_txt);
                            cpus_fin.set_tooltip_text(Some(cpus_txt));

                            let cg_txt = if info.cgroup_path.is_empty() {
                                "—"
                            } else {
                                &info.cgroup_path
                            };
                            cg_fin.set_text(cg_txt);
                            cg_fin.set_tooltip_text(Some(cg_txt));

                            for (preset_nice, b) in prio_fin.borrow().iter() {
                                set_pill_active(b, *preset_nice == info.nice);
                            }
                            let cur_cpus = parse_linux_cpulist(&info.cpus_allowed_list);
                            for (_, preset_cpus, b) in aff_fin.borrow().iter() {
                                set_pill_active(b, !cur_cpus.is_empty() && cur_cpus == *preset_cpus);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_fin,
                                BadgeKind::Err,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            st_fin.set_text(&err);
                        }
                    }

                    // Populate Per-Process Disk I/O, Open FD Breakdown & Active TCP/UDP Sockets
                    match &resources.io {
                        ProcessIoAccess::Available(io) => {
                            disk_io_fin.set_text(&format!(
                                "{} / {}",
                                format_bytes_compact(io.read_bytes),
                                format_bytes_compact(io.write_bytes)
                            ));
                            char_io_fin.set_text(&format!(
                                "{} / {}",
                                format_bytes_compact(io.rchar),
                                format_bytes_compact(io.wchar)
                            ));
                        }
                        ProcessIoAccess::PermissionDenied => {
                            disk_io_fin.set_text(tr(loc, "权限受限", "Restricted"));
                            char_io_fin.set_text(tr(loc, "权限受限", "Restricted"));
                        }
                        ProcessIoAccess::NotFound => {
                            disk_io_fin.set_text("—");
                            char_io_fin.set_text("—");
                        }
                    }

                    while let Some(child) = fd_flow_fin.first_child() {
                        fd_flow_fin.remove(&child);
                    }
                    clear_box_children(&sock_list_fin);

                    match &resources.fds {
                        ProcessFdAccess::Available(breakdown) => {
                            let badge_txt = if breakdown.truncated {
                                match loc {
                                    UiLocale::ZhCn => format!("{}+ 项 FD", breakdown.scanned_total),
                                    UiLocale::EnUs => format!("{}+ FDs", breakdown.scanned_total),
                                }
                            } else {
                                match loc {
                                    UiLocale::ZhCn => format!("{} 项 FD", breakdown.scanned_total),
                                    UiLocale::EnUs => format!("{} FDs", breakdown.scanned_total),
                                }
                            };
                            set_badge_state(&io_fd_badge_fin, BadgeKind::Ok, &badge_txt);

                            for pill_txt in format_fd_breakdown_pills(breakdown, loc) {
                                let p = gtk4::Label::new(Some(&pill_txt));
                                p.add_css_class("nd-badge");
                                p.add_css_class("nd-tabular");
                                fd_flow_fin.insert(&p, -1);
                                if let Some(child) = fd_flow_fin.last_child() {
                                    child.set_focusable(false);
                                }
                            }

                            if breakdown.device_paths.is_empty() {
                                dev_paths_fin.set_visible(false);
                            } else {
                                let joined = breakdown
                                    .device_paths
                                    .iter()
                                    .take(6)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                dev_paths_fin.set_text(&joined);
                                dev_paths_fin.set_tooltip_text(Some(&breakdown.device_paths.join("\n")));
                                dev_paths_fin.set_visible(true);
                            }

                            if matches!(resources.io, ProcessIoAccess::PermissionDenied) {
                                io_fd_note_fin.set_text(tr(
                                    loc,
                                    "系统特权进程限制读取精确磁盘字节计数。",
                                    "Privilege boundary restricts exact disk byte counters.",
                                ));
                                io_fd_note_fin.set_visible(true);
                            } else {
                                io_fd_note_fin.set_visible(false);
                            }

                            sock_cnt_fin.set_text(&breakdown.resolved_sockets.len().to_string());
                            if breakdown.resolved_sockets.is_empty() {
                                let empty_txt = if breakdown.sockets > 0 {
                                    match loc {
                                        UiLocale::ZhCn => format!(
                                            "无活跃 TCP / UDP 套接字（含 {} 个本地进程间套接字）",
                                            breakdown.sockets
                                        ),
                                        UiLocale::EnUs => format!(
                                            "No active TCP / UDP sockets ({} local/Unix sockets)",
                                            breakdown.sockets
                                        ),
                                    }
                                } else {
                                    tr(
                                        loc,
                                        "无活跃 TCP / UDP 套接字",
                                        "No active TCP / UDP sockets",
                                    )
                                    .to_string()
                                };
                                let empty_lbl = gtk4::Label::new(Some(&empty_txt));
                                empty_lbl.add_css_class("nd-caption");
                                empty_lbl.set_halign(gtk4::Align::Start);
                                sock_list_fin.append(&empty_lbl);
                            } else {
                                for sock in &breakdown.resolved_sockets {
                                    let srow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

                                    let proto_b = gtk4::Label::new(Some(sock.protocol.as_badge()));
                                    proto_b.add_css_class("nd-badge");
                                    proto_b.add_css_class("nd-tabular");

                                    let (st_txt, st_kind) = format_socket_state_badge(sock.state, loc);
                                    let state_b = gtk4::Label::new(Some(st_txt));
                                    set_badge_state(&state_b, st_kind, st_txt);

                                    let endpoint_txt = if matches!(
                                        sock.state,
                                        SocketState::Listen | SocketState::Bound
                                    ) {
                                        sock.local_endpoint.clone()
                                    } else {
                                        format!("{} -> {}", sock.local_endpoint, sock.remote_endpoint)
                                    };
                                    let ep_lbl = gtk4::Label::new(Some(&endpoint_txt));
                                    ep_lbl.add_css_class("nd-caption");
                                    ep_lbl.add_css_class("nd-tabular");
                                    ep_lbl.add_css_class("nd-user-content");
                                    ep_lbl.set_halign(gtk4::Align::Start);
                                    ep_lbl.set_hexpand(true);
                                    configure_ellipsize(&ep_lbl, 40);
                                    ep_lbl.set_tooltip_text(Some(&endpoint_txt));

                                    srow.append(&proto_b);
                                    srow.append(&state_b);
                                    srow.append(&ep_lbl);
                                    sock_list_fin.append(&srow);
                                }
                            }
                        }
                        ProcessFdAccess::PermissionDenied => {
                            set_badge_state(
                                &io_fd_badge_fin,
                                BadgeKind::Neutral,
                                tr(loc, "权限边界", "Restricted"),
                            );
                            dev_paths_fin.set_visible(false);
                            io_fd_note_fin.set_text(tr(
                                loc,
                                "系统特权进程（非当前用户所有）：内核限制未提权读取磁盘读写计数与 FD 句柄，已安全降级。",
                                "Privileged process: kernel denies unprivileged access to /proc/<pid>/io and fd (graceful read-only boundary).",
                            ));
                            io_fd_note_fin.set_visible(true);

                            sock_cnt_fin.set_text("—");
                            let perm_lbl = gtk4::Label::new(Some(tr(
                                loc,
                                "需对应用户或管理员权限才可枚举该进程套接字句柄。",
                                "Owner or elevated privileges required to enumerate sockets for this process.",
                            )));
                            perm_lbl.add_css_class("nd-caption");
                            perm_lbl.set_halign(gtk4::Align::Start);
                            perm_lbl.set_xalign(0.0);
                            perm_lbl.set_wrap(true);
                            sock_list_fin.append(&perm_lbl);
                        }
                        ProcessFdAccess::NotFound => {
                            set_badge_state(
                                &io_fd_badge_fin,
                                BadgeKind::Neutral,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            dev_paths_fin.set_visible(false);
                            io_fd_note_fin.set_visible(false);
                            sock_cnt_fin.set_text("0");
                        }
                    }
                },
            );
        })
    };

    reload_detail();
    {
        let rel = Rc::clone(&reload_detail);
        pop_refresh_btn.connect_clicked(move |_| rel());
    }

    // Gate all mutating popover controls while any async op is in flight to prevent duplicate
    // Polkit dialogs or racing signal requests.
    let op_busy = Rc::new(Cell::new(false));
    let set_controls_sensitive: Rc<dyn Fn(bool)> = {
        let prio_s = Rc::clone(&prio_btns);
        let aff_s = Rc::clone(&aff_btns);
        let pause_s = pause_btn.clone();
        let resume_s = resume_btn.clone();
        let kill_s = force_kill_btn.clone();
        Rc::new(move |sens: bool| {
            for (_, b) in prio_s.borrow().iter() {
                b.set_sensitive(sens);
            }
            for (_, _, b) in aff_s.borrow().iter() {
                b.set_sensitive(sens);
            }
            pause_s.set_sensitive(sens);
            resume_s.set_sensitive(sens);
            kill_s.set_sensitive(sens);
        })
    };

    type WireAffBtnFn = Rc<dyn Fn(&str, Vec<u32>, &gtk4::Button)>;
    let wire_aff_btn: WireAffBtnFn = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        Rc::new(move |label: &str, cpus: Vec<u32>, btn: &gtk4::Button| {
            let lbl_c = label.to_string();
            let cpus_c = cpus;
            let rt_i = rt_c.clone();
            let coord_i = coord_c.clone();
            let st_i = st_c.clone();
            let pop_msg_i = pop_msg_c.clone();
            let root_i = root_w.clone();
            let dirty_i = Rc::clone(&dirty_c);
            let reload_i = Rc::clone(&reload_c);
            let busy_i = Rc::clone(&busy_c);
            let sens_i = Rc::clone(&sens_c);

            btn.connect_clicked(move |_| {
                if rt_i.read_only_mode || busy_i.replace(true) {
                    return;
                }
                sens_i(false);
                let cpus_bg = cpus_c.clone();
                let lbl_fin = lbl_c.clone();
                let coord_fin = coord_i.clone();
                let st_fin = st_i.clone();
                let msg_fin = pop_msg_i.clone();
                let root_chk = root_i.clone();
                let dirty_fin = Rc::clone(&dirty_i);
                let reload_fin = Rc::clone(&reload_i);
                let busy_fin = Rc::clone(&busy_i);
                let sens_fin = Rc::clone(&sens_i);

                coord_i.spawn_scoped(
                    &rt_i,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            apply_cpu_affinity_to_pid(target_pid, &cpus_bg)
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| {
                        busy_fin.set(false);
                        sens_fin(true);
                        match res {
                            Ok(threads_ok) => {
                                dirty_fin.set(true);
                                let msg = match loc {
                                    UiLocale::ZhCn => format!(
                                        "已将进程 PID {target_pid} 绑定至 {lbl_fin}（作用于 {threads_ok} 个线程）。"
                                    ),
                                    UiLocale::EnUs => format!(
                                        "Pinned PID {target_pid} to {lbl_fin} ({threads_ok} threads)."
                                    ),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if root_chk.upgrade().is_some() {
                                    msg_fin.set_text(&msg);
                                    msg_fin.set_visible(true);
                                    reload_fin();
                                }
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("即时 CPU 绑核失败：{err}"),
                                    UiLocale::EnUs => format!("Failed pinning CPU cores: {err}"),
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if root_chk.upgrade().is_some() {
                                    msg_fin.set_text(&msg);
                                    msg_fin.set_visible(true);
                                }
                            }
                        }
                    },
                );
            });
        })
    };

    for (label, cpus, btn) in aff_btns.borrow().iter() {
        wire_aff_btn(label, cpus.clone(), btn);
    }

    // If initial topology was empty, probe off the GTK main thread and populate affinity presets.
    if is_user_controllable && topo.all_online_ids.is_empty() {
        let placeholder = gtk4::Label::new(Some(tr(
            loc,
            "正在后台探测 CPU 拓扑…",
            "Probing CPU topology in background...",
        )));
        placeholder.add_css_class("nd-caption");
        placeholder.set_halign(gtk4::Align::Start);
        aff_flow.insert(&placeholder, -1);
        if let Some(child) = aff_flow.last_child() {
            child.set_focusable(false);
        }

        let flow_w = aff_flow.downgrade();
        let aff_store = Rc::clone(&aff_btns);
        let wire_cb = Rc::clone(&wire_aff_btn);
        let busy_chk = Rc::clone(&op_busy);
        coord.spawn_scoped(
            rt,
            async move {
                tokio::task::spawn_blocking(detect_cpu_topology)
                    .await
                    .ok()
            },
            move |topo_opt| {
                let Some(flow) = flow_w.upgrade() else {
                    return;
                };
                while let Some(child) = flow.first_child() {
                    flow.remove(&child);
                }
                let Some(detected) = topo_opt else {
                    return;
                };
                for (label, cpus) in build_process_affinity_presets(&detected, loc) {
                    let b = make_pill_button(&label, false);
                    if busy_chk.get() {
                        b.set_sensitive(false);
                    }
                    wire_cb(&label, cpus.clone(), &b);
                    flow.insert(&b, -1);
                    if let Some(child) = flow.last_child() {
                        child.set_focusable(false);
                    }
                    aff_store.borrow_mut().push((label, cpus, b));
                }
            },
        );
    }

    enum ReniceErr {
        Cancelled,
        Failed(String),
    }

    for (preset_nice, btn) in prio_btns.borrow().iter() {
        let target_nice = *preset_nice;
        let mb_c = menu_btn.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);
        let ref_slot_c = refresh_slot.clone();
        let name_c = disp_name.clone();
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        let run_renice = Rc::new(move || {
            if rt_c.read_only_mode || busy_c.replace(true) {
                return;
            }
            sens_c(false);
            if root_w.upgrade().is_some() {
                pop_msg_c.set_text(tr(loc, "正在设置进程优先级…", "Applying process priority..."));
                pop_msg_c.set_visible(true);
            }
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let slot_fin = ref_slot_c.clone();
            let busy_fin = Rc::clone(&busy_c);
            let sens_fin = Rc::clone(&sens_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    set_process_nice(target_pid, target_nice)
                        .await
                        .map_err(|e| match e {
                            SystemOpsError::PermissionDenied(_) => ReniceErr::Cancelled,
                            other => ReniceErr::Failed(other.to_string()),
                        })
                },
                move |res| {
                    busy_fin.set(false);
                    sens_fin(true);
                    match res {
                        Ok(()) => {
                            dirty_fin.set(true);
                            let nice_str = format_nice_value(target_nice);
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已将进程 PID {target_pid} 优先级设为 {nice_str}。")
                                }
                                UiLocale::EnUs => {
                                    format!("Set PID {target_pid} nice priority to {nice_str}.")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                                reload_fin();
                            } else if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(ReniceErr::Cancelled) => {
                            let msg = tr(
                                loc,
                                "已取消 Polkit 授权，进程优先级未变更。",
                                "Polkit authentication cancelled; priority unchanged.",
                            )
                            .to_string();
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                        Err(ReniceErr::Failed(err)) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("调整进程优先级失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed changing process priority: {err}")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                    }
                },
            );
        });

        btn.connect_clicked(move |_| {
            if target_nice < 0 {
                let heading = match loc {
                    UiLocale::ZhCn => format!(
                        "将进程 {name_c} (PID {target_pid}) 设为高优先 ({})？",
                        format_nice_value(target_nice)
                    ),
                    UiLocale::EnUs => format!(
                        "Boost {name_c} (PID {target_pid}) to high priority ({})?",
                        format_nice_value(target_nice)
                    ),
                };
                let body = tr(
                    loc,
                    "调高至负优先级数值需要通过 Polkit 管理员授权。",
                    "Setting a negative nice priority requires Polkit administrator authorization.",
                );
                let accept = tr(loc, "授权并应用", "Authorize & Apply");
                let exec_fn = Rc::clone(&run_renice);
                confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                    exec_fn();
                });
            } else {
                run_renice();
            }
        });
    }

    for (btn_ref, suspend) in [(&pause_btn, true), (&resume_btn, false)] {
        let mb_c = menu_btn.clone();
        let name_c = disp_name.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let pop_msg_c = pop_msg_lbl.clone();
        let root_w = root.downgrade();
        let dirty_c = Rc::clone(&dirty_flag);
        let reload_c = Rc::clone(&reload_detail);
        let busy_c = Rc::clone(&op_busy);
        let sens_c = Rc::clone(&set_controls_sensitive);

        let run_state_op = Rc::new(move || {
            if rt_c.read_only_mode || busy_c.replace(true) {
                return;
            }
            sens_c(false);
            let coord_fin = coord_c.clone();
            let st_fin = st_c.clone();
            let msg_fin = pop_msg_c.clone();
            let root_chk = root_w.clone();
            let dirty_fin = Rc::clone(&dirty_c);
            let reload_fin = Rc::clone(&reload_c);
            let busy_fin = Rc::clone(&busy_c);
            let sens_fin = Rc::clone(&sens_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process(target_pid, suspend).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    busy_fin.set(false);
                    sens_fin(true);
                    match res {
                        Ok(()) => {
                            dirty_fin.set(true);
                            let msg = match (suspend, loc) {
                                (true, UiLocale::ZhCn) => format!("已暂停进程 PID {target_pid}。"),
                                (true, UiLocale::EnUs) => {
                                    format!("Suspended PID {target_pid} (SIGSTOP).")
                                }
                                (false, UiLocale::ZhCn) => format!("已恢复进程 PID {target_pid}。"),
                                (false, UiLocale::EnUs) => {
                                    format!("Resumed PID {target_pid} (SIGCONT).")
                                }
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                                reload_fin();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("进程状态切换失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating process state: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if root_chk.upgrade().is_some() {
                                msg_fin.set_text(&msg);
                                msg_fin.set_visible(true);
                            }
                        }
                    }
                },
            );
        });

        btn_ref.connect_clicked(move |_| {
            if suspend {
                let heading = match loc {
                    UiLocale::ZhCn => format!("暂停进程 {name_c} (PID {target_pid})？"),
                    UiLocale::EnUs => format!("Pause {name_c} (PID {target_pid})?"),
                };
                let body = tr(
                    loc,
                    "将发送 SIGSTOP 冻结该进程；若涉及合成器、音频服务或窗口应用，界面可能失去响应，可随时点击恢复。",
                    "Sends SIGSTOP to freeze this process. Pausing desktop, audio, or app processes may freeze UI until resumed.",
                );
                let exec_fn = Rc::clone(&run_state_op);
                confirm_destructive(
                    Some(&mb_c),
                    &heading,
                    body,
                    tr(loc, "暂停进程", "Pause Process"),
                    move || exec_fn(),
                );
            } else {
                run_state_op();
            }
        });
    }

    {
        let mb_c = menu_btn.clone();
        let pop_w = popover.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let st_c = status_lbl.clone();
        let slot_c = refresh_slot.clone();
        let name_c = disp_name;
        let busy_c = op_busy;
        let sens_c = set_controls_sensitive;

        force_kill_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode || busy_c.get() {
                return;
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("强制终止进程 {name_c} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Force kill {name_c} (PID {target_pid})?"),
            };
            let body = tr(
                loc,
                "将立即向该用户进程发送不可捕获的强制终止信号，未保存数据将立即丢失。",
                "This sends SIGKILL to terminate the process immediately; unsaved data will be lost.",
            );
            let accept = tr(loc, "强制终止", "Force Kill");

            let pop_done = pop_w.clone();
            let rt_bg = rt_c.clone();
            let coord_done = coord_c.clone();
            let st_done = st_c.clone();
            let slot_done = slot_c.clone();
            let busy_run = Rc::clone(&busy_c);
            let sens_run = Rc::clone(&sens_c);

            confirm_destructive(Some(&mb_c), &heading, body, accept, move || {
                if busy_run.replace(true) {
                    return;
                }
                sens_run(false);
                pop_done.popdown();
                let coord_fin = coord_done.clone();
                let st_fin = st_done.clone();
                let slot_fin = slot_done;
                let busy_fin = busy_run;
                let sens_fin = sens_run;
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process(target_pid, true).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| {
                        busy_fin.set(false);
                        sens_fin(true);
                        match res {
                            Ok(()) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已向进程 PID {target_pid} 发送强制终止信号。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Force killed PID {target_pid} (SIGKILL).")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                                if let Some(rc) = slot_fin.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                            }
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("强制终止进程失败：{err}"),
                                    UiLocale::EnUs => {
                                        format!("Failed force killing process: {err}")
                                    }
                                };
                                st_fin.set_text(&msg);
                                coord_fin.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    popover.set_child(Some(&pop_scroller));
    popover
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn task_manager_controls_and_affinity_presets_obey_i18n_and_topology_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Hybrid SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        let homo_smt = CpuTopologyInfo {
            model_name: "Homogeneous SMT".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: Vec::new(),
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..8).collect(),
            is_hybrid: false,
            has_smt: true,
        };
        let plain = CpuTopologyInfo {
            model_name: "Plain".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 1, 2, 3],
            e_core_ids: Vec::new(),
            ht_thread_ids: Vec::new(),
            all_online_ids: vec![0, 1, 2, 3],
            is_hybrid: false,
            has_smt: false,
        };

        assert_eq!(build_process_affinity_presets(&hybrid_ht, UiLocale::ZhCn).len(), 5);
        assert_eq!(build_process_affinity_presets(&homo_smt, UiLocale::ZhCn).len(), 2);
        assert_eq!(build_process_affinity_presets(&plain, UiLocale::ZhCn).len(), 1);
        assert_eq!(format_nice_value(-5), "-5");
        assert_eq!(format_nice_value(0), "0");
        assert_eq!(format_nice_value(10), "+10");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for topo in [&hybrid_ht, &homo_smt, &plain] {
                for (lbl, _) in build_process_affinity_presets(topo, loc) {
                    assert_eq!(
                        validate_single_language_copy(loc, &lbl),
                        Ok(()),
                        "invalid affinity preset ({loc:?}): {lbl}"
                    );
                }
            }
            for (_, lbl) in process_priority_presets(loc) {
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid priority preset ({loc:?}): {lbl}"
                );
            }
            let static_labels = [
                tr(loc, "实时刷新", "Live 2s"),
                tr(loc, "控制", "Manage"),
                tr(loc, "进程详情与内核拓扑", "Process Telemetry"),
                tr(loc, "读取中…", "Loading..."),
                tr(loc, "运行中", "Active"),
                tr(loc, "已暂停", "Paused"),
                tr(loc, "不可用", "Unavailable"),
                tr(loc, "PID", "PID"),
                tr(loc, "父 PID", "Parent PID"),
                tr(loc, "线程数", "Threads"),
                tr(loc, "优先级", "Nice"),
                tr(loc, "进程状态", "State"),
                tr(loc, "物理内存", "Memory"),
                tr(loc, "允许核心", "Allowed CPUs"),
                tr(loc, "cgroup 路径", "cgroup Path"),
                tr(loc, "进程优先级预设", "Process Priority Presets"),
                tr(
                    loc,
                    "降低优先级（+10 / +19）即时生效；提升至 -5 需管理员授权。",
                    "Lowering priority (+10 / +19) applies immediately; -5 requires Polkit.",
                ),
                tr(loc, "即时 CPU 绑核", "Live CPU Core Affinity"),
                tr(loc, "进程状态控制", "Process State Control"),
                tr(loc, "暂停", "Pause (SIGSTOP)"),
                tr(loc, "恢复", "Resume (SIGCONT)"),
                tr(loc, "强制终止", "Force Kill"),
                tr(loc, "授权并应用", "Authorize & Apply"),
                tr(
                    loc,
                    "仅允许向当前登录用户所属进程发送控制与安全退出信号。",
                    "Only processes owned by the active user UID can be controlled or terminated.",
                ),
                tr(loc, "详情", "Inspect"),
                tr(loc, "刷新", "Refresh"),
                tr(loc, "磁盘读写与文件描述符 FD", "Disk I/O & Open FD Breakdown"),
                tr(loc, "磁盘读 / 写", "Disk Read / Write"),
                tr(loc, "字符读 / 写", "Char Read / Write"),
                tr(loc, "活跃 TCP / UDP 套接字", "Active TCP / UDP Sockets"),
                tr(loc, "权限受限", "Restricted"),
                tr(loc, "权限边界", "Restricted"),
                tr(loc, "无活跃 TCP / UDP 套接字", "No active TCP / UDP sockets"),
                tr(
                    loc,
                    "当前进程非本用户所属或受会话保护，仅开放只读查看。",
                    "Process is privileged or protected; read-only inspection enabled.",
                ),
                tr(
                    loc,
                    "系统特权进程（非当前用户所有）：内核限制未提权读取磁盘读写计数与 FD 句柄，已安全降级。",
                    "Privileged process: kernel denies unprivileged access to /proc/<pid>/io and fd (graceful read-only boundary).",
                ),
                tr(
                    loc,
                    "需对应用户或管理员权限才可枚举该进程套接字句柄。",
                    "Owner or elevated privileges required to enumerate sockets for this process.",
                ),
            ];
            for copy in static_labels {
                assert_eq!(
                    validate_single_language_copy(loc, copy),
                    Ok(()),
                    "invalid task manager copy ({loc:?}): {copy}"
                );
            }

            let sample_breakdown = OpenFdBreakdown {
                scanned_total: 12,
                truncated: false,
                regular_files: 4,
                pipes: 2,
                sockets: 3,
                anon_inodes: 2,
                epoll_count: 1,
                eventfd_count: 1,
                devices: 1,
                other: 0,
                device_paths: vec!["/dev/dri/renderD128".into()],
                notable_files: Vec::new(),
                resolved_sockets: Vec::new(),
                entries: Vec::new(),
            };
            for pill in format_fd_breakdown_pills(&sample_breakdown, loc) {
                assert_eq!(
                    validate_single_language_copy(loc, &pill),
                    Ok(()),
                    "invalid FD pill ({loc:?}): {pill}"
                );
            }
            for st in [
                SocketState::Listen,
                SocketState::Bound,
                SocketState::Established,
                SocketState::TimeWait,
            ] {
                let (lbl, _) = format_socket_state_badge(st, loc);
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid socket state ({loc:?}): {lbl}"
                );
            }
        }
    }
}
