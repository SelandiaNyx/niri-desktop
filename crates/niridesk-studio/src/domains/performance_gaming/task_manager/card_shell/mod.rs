//! Card `"perf-processes"` shell: search/scope/sort toolbar, view toggle (grouped tree vs
//! flat list), and visibility-aware 2s live auto-refresh timer.
//!
//! - **Owns**: The `"perf-processes"` section card widget tree, toolbar state, coalesced search,
//!   async refresh scheduling, and visibility-aware 2s live polling timer.
//! - **Does NOT own**: Process row/tree rendering (`process_rows`, `task_manager_tree`), process
//!   inspection/control popovers (`popover_*`), or `/proc` sampling (`niridesk_sys::ProcessSampler`).
//! - **Safety & lifecycle**: All widget captures inside closures and timers use `glib::WeakRef`,
//!   callback slots use `Weak` at call sites, `SourceId`s and slots are cleared on destroy/unmap,
//!   and refresh errors/metrics are sanitized before display or aggregation.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;
use std::rc::Rc;

use crate::domains::{
    DomainCoordinator, build_list, build_section_card, configure_ellipsize, make_pill_button,
    set_pointer,
};
use crate::runtime::StudioRuntime;

mod controls;
mod lifecycle;
mod sanitize;
mod search;
mod snapshot;
mod state;

#[cfg(test)]
mod tests;

use controls::{CardControlButtons, wire_controls};
use lifecycle::{build_render_and_refresh, wire_live_timer_and_cleanup};
pub(in crate::domains::performance_gaming) use snapshot::TaskSnapshot;
pub(super) use state::invoke_weak_slot;
use state::{TaskCardState, WeakCardWidgets};

/// Build the `"perf-processes"` task manager section card with a live 2-second auto-refresh
/// toggle that pauses automatically whenever the user opens a control popover, switches to
/// another sub-tab, or leaves the Performance & Gaming domain.
pub fn build_task_manager_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sub_scroller: &gtk4::ScrolledWindow,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    loc: UiLocale,
) -> gtk4::Box {
    let (proc_card, proc_actions, proc_body) = build_section_card(
        tr(
            loc,
            "实时进程与显卡任务管理器",
            "Live Process & GPU Task Manager",
        ),
        Some(tr(
            loc,
            "默认按应用分组树状聚合真实 CPU、按比例内存与 DRM 显卡占用，展开可见子进程树；支持整组及单进程核心绑定、优先级调节、暂停恢复与安全终止。",
            "Groups multi-process apps into an expandable tree with true CPU, proportional RAM, and DRM GPU totals, plus per-group and per-process pinning, priority, pause/resume, and termination.",
        )),
    );

    let state = TaskCardState::new();

    let btn_sort_cpu = make_pill_button(tr(loc, "按 CPU", "CPU"), true);
    let btn_sort_ram = make_pill_button(tr(loc, "按内存", "Memory"), false);
    let btn_sort_name = make_pill_button(tr(loc, "按名称", "Name"), false);
    let btn_live_refresh = gtk4::ToggleButton::with_label(tr(loc, "实时刷新", "Live 2s"));
    btn_live_refresh.add_css_class("nd-pill-btn");
    btn_live_refresh.set_active(false);
    if runtime.read_only_mode || runtime.gallery {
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
    if runtime.read_only_mode || runtime.gallery {
        btn_proc_refresh.set_sensitive(false);
        btn_proc_refresh.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&btn_proc_refresh);
    }

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_sort_name);
    proc_actions.append(&btn_live_refresh);
    proc_actions.append(&btn_proc_refresh);

    let proc_toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let proc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "按应用名、进程名或进程号搜索…",
            "Search by app name, process name or PID…",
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
    let proc_pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    proc_pager.set_visible(false);
    proc_count_bar.append(&proc_count_lbl);
    proc_count_bar.append(&btn_view_tree);
    proc_count_bar.append(&btn_view_flat);
    proc_count_bar.append(&proc_pager);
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

    let weak_widgets = WeakCardWidgets::new(
        &proc_search,
        &proc_list_box,
        &proc_count_lbl,
        &proc_pager,
        &btn_proc_refresh,
        &proc_status_lbl,
    );

    let callbacks =
        build_render_and_refresh(runtime, coord, cpu_topo_rc, &state, &weak_widgets, loc);
    *state.render_procs_slot.borrow_mut() = Some(Rc::clone(&callbacks.render));
    *state.refresh_procs_slot.borrow_mut() = Some(callbacks.refresh);

    (callbacks.render)();

    search::wire_search(coord, &state, &proc_search, &weak_widgets);
    wire_controls(
        &state,
        CardControlButtons {
            sort_cpu: &btn_sort_cpu,
            sort_ram: &btn_sort_ram,
            sort_name: &btn_sort_name,
            scope_user: &btn_scope_user,
            scope_all: &btn_scope_all,
            scope_gpu: &btn_scope_gpu,
            view_tree: &btn_view_tree,
            view_flat: &btn_view_flat,
            refresh: &btn_proc_refresh,
        },
    );

    wire_live_timer_and_cleanup(
        runtime,
        coord,
        &proc_card,
        sub_scroller,
        &btn_live_refresh,
        &weak_widgets,
        state,
    );

    proc_card
}
