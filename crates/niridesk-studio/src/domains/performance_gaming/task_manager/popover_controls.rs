//! Per-process detail & management popover constructor (`build_process_manage_popover`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, ProcessEntry};

use super::popover_actions::{PopoverActionsCtx, wire_popover_actions};
use super::popover_inspect::{
    AffinityPresetButtons, PopoverInspectWidgets, build_process_affinity_presets,
    build_reload_detail_fn, make_detail_kv_labels, process_priority_presets,
};
use super::ProcRefreshWeakSlot;
use crate::domains::{BadgeKind, DomainCoordinator, app_icon_widget, build_list, configure_ellipsize, make_pill_button, set_badge_state, set_pointer};
use crate::i18n_helpers::{format_bytes_compact, localize_process_label};
use crate::runtime::StudioRuntime;

// Single internal call site (`process_rows.rs`); wires 14 distinct process/topology/runtime/slot handles into the popover.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_process_manage_popover(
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
    rss_val.set_text(&format_bytes_compact(proc.rss_kib.saturating_mul(1024)));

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


    let reload_detail = build_reload_detail_fn(PopoverInspectWidgets {
        rt,
        coord,
        root: &root,
        detail_badge: &detail_badge,
        sub_lbl: &sub_lbl,
        pid_val: &pid_val,
        ppid_val: &ppid_val,
        threads_val: &threads_val,
        nice_val: &nice_val,
        state_val: &state_val,
        rss_val: &rss_val,
        cpus_val: &cpus_val,
        cgroup_val: &cgroup_val,
        io_fd_badge: &io_fd_badge,
        disk_io_val: &disk_io_val,
        char_io_val: &char_io_val,
        fd_flow: &fd_flow,
        dev_paths_lbl: &dev_paths_lbl,
        io_fd_note_lbl: &io_fd_note_lbl,
        sock_badge: &sock_count_badge,
        sock_list_box: &sock_list_box,
        prio_btns: &prio_btns,
        aff_btns: &aff_btns,
        pause_btn: &pause_btn,
        resume_btn: &resume_btn,
        target_pid,
        loc,
    });

    reload_detail();
    {
        let rel = Rc::clone(&reload_detail);
        pop_refresh_btn.connect_clicked(move |_| rel());
    }

    wire_popover_actions(PopoverActionsCtx {
        rt,
        coord,
        menu_btn,
        status_lbl,
        popover: &popover,
        pop_scroller: &pop_scroller,
        root: &root,
        is_user_controllable,
        prio_btns: &prio_btns,
        aff_flow: &aff_flow,
        aff_btns: &aff_btns,
        topo,
        pause_btn: &pause_btn,
        resume_btn: &resume_btn,
        force_kill_btn: &force_kill_btn,
        pop_msg_lbl: &pop_msg_lbl,
        reload_detail: &reload_detail,
        refresh_slot,
        dirty_flag: &dirty_flag,
        target_pid,
        disp_name: &disp_name,
        _is_self: proc.pid == std::process::id() as i32,
        loc,
    });

    // `wire_popover_actions` attaches `pop_scroller` (which already wraps `root`) as popover child.
    popover
}
