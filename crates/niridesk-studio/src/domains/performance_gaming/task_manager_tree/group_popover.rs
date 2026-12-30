//! Group-level management popover supporting batch CPU pinning, pause/resume, and force kill.
//!
//! Pauses live 2s auto-refresh via `active_popovers` while open and unparents cleanly on close.
//! Does NOT own group filtering/sorting ([`super::tree_render`]) or row headers ([`super::group_row`]).

use std::{cell::Cell, rc::Rc};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessGroup, UserSignal};

use super::actions::{GroupActions, Operation};
use super::formatters::{format_group_mem_tooltip, group_name};
use crate::domains::performance_gaming::task_manager::{
    ProcessRowContext, build_process_affinity_presets,
};
use crate::domains::{
    app_icon_widget, configure_ellipsize, make_pill_button, sanitize::sanitize_single_line,
    set_pointer,
};

/// Capture just the summary and shared control selection. A menu should
/// not retain a duplicate process tree or any of its per-member strings.
struct Menu {
    icon: Option<String>,
    title: String,
    subtitle: String,
    summary: String,
    unit: Option<String>,
    topology: Rc<niridesk_sys::CpuTopologyInfo>,
    actions: Option<Rc<GroupActions>>,
    loc: UiLocale,
}

pub(super) fn attach_group_menu(
    anchor: &gtk4::MenuButton,
    group: &ProcessGroup,
    actions: Option<Rc<GroupActions>>,
    ctx: &ProcessRowContext<'_>,
) {
    let loc = ctx.locale;
    let count = group.members.len();
    let leader = group.leader_pid;
    let menu = Menu {
        icon: group.icon.clone(),
        title: group_name(group),
        subtitle: match loc {
            UiLocale::ZhCn => format!("共 {count} 个进程 · 主进程 PID {leader}"),
            UiLocale::EnUs => format!("{count} processes · Leader PID {leader}"),
        },
        summary: format_group_mem_tooltip(group, loc),
        unit: group
            .cgroup_label
            .as_ref()
            .map(|s| sanitize_single_line(s, 128))
            .filter(|s| !s.is_empty()),
        topology: Rc::clone(ctx.cpu_topo),
        actions,
        loc,
    };
    let coord = ctx.coord.clone();
    let generation = ctx.coord.generation();
    let active_popovers = Rc::clone(ctx.active_popovers);
    let pending_render = Rc::clone(ctx.pending_render);
    let render_slot = ctx.render_slot.clone();
    anchor.set_create_popup_func(move |anchor| {
        if coord.generation() != generation {
            return;
        }
        let popover = build_group_manage_popover(&menu);
        let active_popovers = &active_popovers;
        let pending_render = &pending_render;
        let counted_open = Rc::new(Cell::new(false));
        {
            let pop_cnt = Rc::clone(active_popovers);
            let counted = Rc::clone(&counted_open);
            popover.connect_map(move |_| {
                if !counted.replace(true) {
                    pop_cnt.set(pop_cnt.get().saturating_add(1));
                }
            });
        }
        let release_and_flush: Rc<dyn Fn()> = {
            let pop_cnt = Rc::clone(active_popovers);
            let pend = Rc::clone(pending_render);
            let ren_slot = render_slot.clone();
            let coord = coord.clone();
            let counted = Rc::clone(&counted_open);
            Rc::new(move || {
                if counted.replace(false) {
                    pop_cnt.set(pop_cnt.get().saturating_sub(1));
                    if pop_cnt.get() == 0 && pend.replace(false) {
                        let ren_idle = ren_slot.clone();
                        let coord = coord.clone();
                        // Weak-slot only: `connect_closed` immediately unparents this popover via
                        // `set_popover(None)`, so cancelling in `connect_destroy` would drop the refresh.
                        glib::idle_add_local_once(move || {
                            if coord.generation() == generation
                                && let Some(f) =
                                    ren_idle.upgrade().and_then(|rc| rc.borrow().clone())
                            {
                                f();
                            }
                        });
                    }
                }
            })
        };
        // GtkMenuButton adds its own closed handler during set_popover.
        // Attach ours afterwards. Detaching the popover first would also
        // disconnect GTK's reset, leaving an active button with no menu.
        anchor.set_popover(Some(&popover));
        {
            let rel = Rc::clone(&release_and_flush);
            let anchor_w = anchor.downgrade();
            popover.connect_closed(move |pop| {
                rel();
                if let Some(mb) = anchor_w.upgrade()
                    && mb.popover().as_ref() == Some(pop)
                {
                    mb.set_popover(None::<&gtk4::Popover>);
                }
            });
        }
        {
            let rel = Rc::clone(&release_and_flush);
            popover.connect_unmap(move |_| rel());
        }
        {
            let rel = release_and_flush;
            popover.connect_destroy(move |_| rel());
        }
    });
}

fn build_group_manage_popover(menu: &Menu) -> gtk4::Popover {
    let loc = menu.loc;
    let popover = gtk4::Popover::new();
    popover.set_autohide(true);
    popover.set_has_arrow(true);
    let box_root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    box_root.set_margin_top(12);
    box_root.set_margin_bottom(12);
    box_root.set_margin_start(12);
    box_root.set_margin_end(12);
    box_root.set_size_request(360, -1);

    // Header
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr.append(&app_icon_widget(
        menu.icon.as_deref(),
        "application-x-executable-symbolic",
        24,
    ));
    let hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    hdr_col.set_hexpand(true);
    let hdr_title = gtk4::Label::new(Some(&menu.title));
    hdr_title.add_css_class("nd-row-title");
    hdr_title.add_css_class("nd-user-content");
    hdr_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&hdr_title, 28);
    let hdr_sub = gtk4::Label::new(Some(&menu.subtitle));
    hdr_sub.add_css_class("nd-caption");
    hdr_sub.add_css_class("nd-tabular");
    hdr_sub.set_halign(gtk4::Align::Start);
    hdr_col.append(&hdr_title);
    hdr_col.append(&hdr_sub);
    hdr.append(&hdr_col);
    box_root.append(&hdr);

    // Aggregated Memory & CPU Summary Strip
    let summary_lbl = gtk4::Label::new(Some(&menu.summary));
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.add_css_class("nd-tabular");
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_halign(gtk4::Align::Start);
    box_root.append(&summary_lbl);

    if let Some(safe_cg) = &menu.unit {
        let cg_lbl = gtk4::Label::new(Some(safe_cg));
        cg_lbl.add_css_class("nd-caption");
        cg_lbl.add_css_class("nd-user-content");
        cg_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&cg_lbl, 44);
        box_root.append(&cg_lbl);
    }

    let Some(actions) = &menu.actions else {
        let ro_note = gtk4::Label::new(Some(tr(
            loc,
            "无法确认整组进程可以安全控制。展开列表可逐个查看和管理。",
            "This group cannot be controlled safely. Expand it to inspect and manage individual processes.",
        )));
        ro_note.add_css_class("nd-caption");
        ro_note.set_wrap(true);
        ro_note.set_xalign(0.0);
        box_root.append(&ro_note);
        popover.set_child(Some(&box_root));
        return popover;
    };

    let scope = gtk4::Label::new(Some(&actions.scope()));
    scope.add_css_class("nd-caption");
    scope.set_wrap(true);
    scope.set_xalign(0.0);
    scope.set_max_width_chars(44);
    box_root.append(&scope);

    let controls = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    box_root.append(&controls);
    controls.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Group CPU Affinity presets
    let aff_hdr = gtk4::Label::new(Some(tr(
        loc,
        "整组即时 CPU 绑核",
        "Group Live CPU Core Affinity",
    )));
    aff_hdr.add_css_class("nd-row-title");
    aff_hdr.set_halign(gtk4::Align::Start);
    controls.append(&aff_hdr);

    let aff_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .homogeneous(false)
        .max_children_per_line(3)
        .build();
    for (preset_label, cpu_ids) in build_process_affinity_presets(&menu.topology, loc) {
        let btn = make_pill_button(&preset_label, false);
        actions.wire_menu(
            &btn,
            &controls,
            &box_root,
            &popover,
            Operation::Pin(preset_label, cpu_ids),
        );
        aff_flow.insert(&btn, -1);
    }
    controls.append(&aff_flow);

    controls.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Group State Controls: Pause / Resume / Force Kill
    let state_hdr = gtk4::Label::new(Some(tr(loc, "整组进程状态控制", "Group State Control")));
    state_hdr.add_css_class("nd-row-title");
    state_hdr.set_halign(gtk4::Align::Start);
    controls.append(&state_hdr);

    let state_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let btn_pause = gtk4::Button::with_label(tr(loc, "整组暂停", "Pause Group"));
    btn_pause.add_css_class("nd-pill-btn");
    set_pointer(&btn_pause);
    let btn_resume = gtk4::Button::with_label(tr(loc, "整组恢复", "Resume Group"));
    btn_resume.add_css_class("nd-pill-btn");
    set_pointer(&btn_resume);
    let btn_kill = gtk4::Button::with_label(tr(loc, "整组强制终止", "Force Kill Group"));
    btn_kill.add_css_class("nd-action-danger");
    set_pointer(&btn_kill);
    state_row.append(&btn_pause);
    state_row.append(&btn_resume);
    state_row.append(&btn_kill);
    controls.append(&state_row);

    for (button, signal) in [
        (&btn_pause, UserSignal::Suspend),
        (&btn_resume, UserSignal::Resume),
        (&btn_kill, UserSignal::Kill),
    ] {
        actions.wire_menu(
            button,
            &controls,
            &box_root,
            &popover,
            Operation::Signal(signal),
        );
    }

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(480)
        .propagate_natural_height(true)
        .child(&box_root)
        .build();
    popover.set_child(Some(&scroll));
    popover
}
