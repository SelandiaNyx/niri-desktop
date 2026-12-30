//! Build process details and controls. Only a checked process identity may
//! request privileged operations. Resource widgets and argument previews are
//! scoped to this popover and are populated by separate workers.

mod resources;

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
use crate::runtime::StudioRuntime;

// Single internal call site. Observations never replace the control target.
#[allow(clippy::too_many_arguments)]
pub(super) fn attach_process_manage_popover(
    menu_btn: &gtk4::MenuButton,
    proc: &ProcessEntry,
    observation: Option<niridesk_sys::process_ctrl::ProcessObservation>,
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
) {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let dirty_flag = Rc::new(Cell::new(false));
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

    let sub_lbl = gtk4::Label::new(Some("—"));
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
    rss_val.set_text("—");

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
    let preview = if is_user_controllable
        && let Some(target) = proc.target.filter(|target| target.pid() == proc.pid)
    {
        super::arguments::append_preview(&detail_card, target, rt, coord, loc)
    } else {
        super::arguments::Preview::default()
    };
    pop_list.append(&detail_card);

    let resources = resources::append(&pop_list, loc);

    let prio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    prio_card.add_css_class("nd-row");
    let prio_title = gtk4::Label::new(Some(tr(loc, "进程优先级预设", "Process Priority Presets")));
    prio_title.add_css_class("nd-row-title");
    prio_title.set_halign(gtk4::Align::Start);
    prio_card.append(&prio_title);

    let prio_hint = gtk4::Label::new(Some(tr(
        loc,
        "会先检查每个线程。提高优先级或设为负值时，需要先确认并授权。",
        "Each thread is checked first. Raising priority or setting a negative value requires confirmation and authorization.",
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
        "受保护或无法核验的进程仅供查看。",
        "Protected or unverified processes are read-only.",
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
        io_fd_badge: &resources.io_fd_badge,
        disk_io_val: &resources.disk_io_val,
        char_io_val: &resources.char_io_val,
        fd_flow: &resources.fd_flow,
        dev_paths_lbl: &resources.dev_paths_lbl,
        io_fd_note_lbl: &resources.io_fd_note_lbl,
        sock_badge: &resources.sock_count_badge,
        sock_list_box: &resources.sock_list_box,
        prio_btns: &prio_btns,
        aff_btns: &aff_btns,
        pause_btn: &pause_btn,
        resume_btn: &resume_btn,
        target_pid,
        observation,
        loc,
    });

    // A refresh from an action must withdraw a preview just as a manual
    // refresh would, even when the detail request ultimately fails.
    let reload_detail = preview.on_reload(reload_detail);
    // The first read starts when the popover is actually mapped.
    {
        let rel = Rc::clone(&reload_detail);
        pop_refresh_btn.connect_clicked(move |_| rel());
    }

    wire_popover_actions(PopoverActionsCtx {
        rt,
        coord,
        status_lbl,
        popover: &popover,
        pop_scroller: &pop_scroller,
        root: &root,
        is_user_controllable,
        preview: &preview,
        prio_btns: &prio_btns,
        pop_refresh_btn: &pop_refresh_btn,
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
        target: proc.target,
        disp_name: display_title,
        loc,
    });

    // GtkMenuButton installs its own closed handler here. Detaching our
    // popover before GTK resets the toggle leaves the next click inert.
    menu_btn.set_popover(Some(&popover));
    let counted = Rc::new(Cell::new(false));
    {
        let active = Rc::clone(active_popovers);
        let counted = Rc::clone(&counted);
        popover.connect_map(move |_| {
            if !counted.replace(true) {
                active.set(active.get().saturating_add(1));
            }
        });
    }
    let release = {
        let active = Rc::clone(active_popovers);
        let pending = Rc::clone(pending_render);
        let render = render_slot.clone();
        let refresh = refresh_slot.clone();
        let coord = coord.clone();
        let generation = coord.generation();
        Rc::new(move || {
            if !counted.replace(false) {
                return;
            }
            active.set(active.get().saturating_sub(1));
            if active.get() != 0 || coord.generation() != generation {
                return;
            }
            let slot = if dirty_flag.replace(false) {
                pending.set(false);
                refresh.clone()
            } else if pending.replace(false) {
                render.clone()
            } else {
                return;
            };
            let current = coord.clone();
            // Do not rebuild the list in GTK's closed or unmap dispatch.
            glib::idle_add_local_once(move || {
                if current.generation() == generation
                    && let Some(callback) = slot.upgrade().and_then(|s| s.borrow().clone())
                {
                    callback();
                }
            });
        })
    };
    {
        let release = Rc::clone(&release);
        let anchor = menu_btn.downgrade();
        popover.connect_closed(move |pop| {
            release();
            if let Some(button) = anchor.upgrade()
                && button.popover().as_ref() == Some(pop)
            {
                button.set_popover(None::<&gtk4::Popover>);
            }
        });
    }
    {
        let release = Rc::clone(&release);
        popover.connect_unmap(move |_| release());
    }
    popover.connect_destroy(move |_| release());
}
