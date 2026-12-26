//! Group-level management popover supporting batch CPU pinning, pause/resume, and force kill.
//!
//! Pauses live 2s auto-refresh via `active_popovers` while open and unparents cleanly on close.
//! Does NOT own group filtering/sorting ([`super::tree_render`]) or row headers ([`super::group_row`]).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ProcessGroup, apply_cpu_affinity_to_group, suspend_or_resume_process_group,
    terminate_user_process_group,
};

use super::formatters::{format_group_mem_tooltip, format_group_op_result};
use crate::domains::performance_gaming::task_manager::{
    ProcRefreshWeakSlot, build_process_affinity_presets,
};
use crate::domains::{
    app_icon_widget, configure_ellipsize, confirm_destructive, make_pill_button, set_pointer,
};

const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Sanitize untrusted process, cgroup, or backend error text for single-line GTK labels, dialogs,
/// and toasts: collapses whitespace before `is_control()` and strips the canonical 17 Bidi/invisible
/// format characters (`ALM`, `ZWSP..=RLM`, `LRE..=RLO`, `WJ`, `LRI..=PDI`, `BOM`).
fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 { return String::new(); }
    let (mut out, mut len, mut space, mut cut) =
        (String::with_capacity(raw.len().min(max_chars.saturating_mul(4))), 0_usize, true, false);
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            space = true; continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() { continue; }
        let need_sp = space && !out.is_empty();
        if len.saturating_add(usize::from(need_sp) + 1) > max_chars { cut = true; break; }
        if need_sp { out.push(' '); len += 1; }
        out.push(c); len += 1; space = false;
    }
    if cut {
        while len >= max_chars && out.pop().is_some() { len -= 1; }
        while out.ends_with(' ') { out.pop(); }
        out.push('…');
    }
    out
}

fn format_group_err(
    prefix_zh: &'static str,
    prefix_en: &'static str,
    err: &str,
    loc: UiLocale,
) -> String {
    let safe = sanitize_display_text(err, 200);
    if safe.is_empty() { return tr(loc, prefix_zh, prefix_en).to_string(); }
    match loc { UiLocale::ZhCn => format!("{prefix_zh}：{safe}"), UiLocale::EnUs => format!("{prefix_en}: {safe}") }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_group_manage_popover(
    anchor: &gtk4::MenuButton,
    group: &ProcessGroup,
    cpu_topo: &Rc<niridesk_sys::CpuTopologyInfo>,
    rt: &crate::runtime::StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &crate::domains::DomainCoordinator,
    refresh_slot: &ProcRefreshWeakSlot,
    render_slot: &ProcRefreshWeakSlot,
    active_popovers: &Rc<Cell<u32>>,
    pending_render: &Rc<Cell<bool>>,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::new();
    popover.set_autohide(true);
    popover.set_has_arrow(true);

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
        let counted = Rc::clone(&counted_open);
        Rc::new(move || {
            if counted.replace(false) {
                pop_cnt.set(pop_cnt.get().saturating_sub(1));
                if pop_cnt.get() == 0 && pend.replace(false) {
                    let ren_idle = ren_slot.clone();
                    // Weak-slot only: `connect_closed` immediately unparents this popover via
                    // `set_popover(None)`, so cancelling in `connect_destroy` would drop the refresh.
                    glib::idle_add_local_once(move || {
                        if let Some(rc) = ren_idle.upgrade()
                            && let Some(ref f) = *rc.borrow()
                        {
                            f();
                        }
                    });
                }
            }
        })
    };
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

    let box_root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    box_root.set_margin_top(12);
    box_root.set_margin_bottom(12);
    box_root.set_margin_start(12);
    box_root.set_margin_end(12);
    box_root.set_size_request(360, -1);

    // Header
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr.append(&app_icon_widget(
        group.icon.as_deref(),
        "application-x-executable-symbolic",
        24,
    ));
    let hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    hdr_col.set_hexpand(true);
    let safe_name = sanitize_display_text(&group.display_name, 96);
    let group_display = if safe_name.is_empty() { format!("PID {}", group.leader_pid) } else { safe_name };
    let hdr_title = gtk4::Label::new(Some(&group_display));
    hdr_title.add_css_class("nd-row-title");
    hdr_title.add_css_class("nd-user-content");
    hdr_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&hdr_title, 28);
    let hdr_sub = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!("共 {} 个进程 · 主进程 PID {}", group.members.len(), group.leader_pid),
        UiLocale::EnUs => format!("{} processes · Leader PID {}", group.members.len(), group.leader_pid),
    }));
    hdr_sub.add_css_class("nd-caption");
    hdr_sub.add_css_class("nd-tabular");
    hdr_sub.set_halign(gtk4::Align::Start);
    hdr_col.append(&hdr_title);
    hdr_col.append(&hdr_sub);
    hdr.append(&hdr_col);
    box_root.append(&hdr);

    // Aggregated Memory & CPU Summary Strip
    let summary_lbl = gtk4::Label::new(Some(&format_group_mem_tooltip(group, loc)));
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.add_css_class("nd-tabular");
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_halign(gtk4::Align::Start);
    box_root.append(&summary_lbl);

    if let Some(ref cg) = group.cgroup_label {
        let safe_cg = sanitize_display_text(cg, 128);
        if !safe_cg.is_empty() {
            let cg_lbl = gtk4::Label::new(Some(&safe_cg));
            cg_lbl.add_css_class("nd-caption");
            cg_lbl.add_css_class("nd-user-content");
            cg_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&cg_lbl, 44);
            box_root.append(&cg_lbl);
        }
    }

    let controllable = group.controllable_pids.clone();
    if controllable.is_empty() {
        let ro_note = gtk4::Label::new(Some(tr(
            loc,
            "该组内无可由当前用户直接控制的进程，仅开放只读统计。",
            "No user-controllable processes in this group; read-only summary only.",
        )));
        ro_note.add_css_class("nd-caption");
        ro_note.set_wrap(true);
        ro_note.set_xalign(0.0);
        box_root.append(&ro_note);
        popover.set_child(Some(&box_root));
        return popover;
    }

    box_root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Group CPU Affinity presets
    let aff_hdr = gtk4::Label::new(Some(tr(
        loc,
        "整组即时 CPU 绑核",
        "Group Live CPU Core Affinity",
    )));
    aff_hdr.add_css_class("nd-row-title");
    aff_hdr.set_halign(gtk4::Align::Start);
    box_root.append(&aff_hdr);

    let aff_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None).row_spacing(6).column_spacing(6)
        .homogeneous(false).max_children_per_line(3).build();
    for (preset_label, cpu_ids) in build_process_affinity_presets(cpu_topo, loc) {
        let btn = make_pill_button(&preset_label, false);
        let pids_c = controllable.clone();
        let rt_c = rt.clone();
        let st_w = status_lbl.downgrade();
        let coord_c = coord.clone();
        let pop_w = popover.downgrade();
        let preset_name = preset_label.clone();
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let b_w = b.downgrade();
            let pids_bg = pids_c.clone();
            let cpus_bg = cpu_ids.clone();
            let st_fin = st_w.clone();
            let coord_fin = coord_c.clone();
            let pop_fin = pop_w.clone();
            let preset_fin = preset_name.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_cpu_affinity_to_group(&pids_bg, &cpus_bg).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    if let Some(btn) = b_w.upgrade() { btn.set_sensitive(true); }
                    match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(
                                &format!("整组绑核 ({preset_fin})"),
                                &format!("Group affinity ({preset_fin})"),
                                &summary,
                                loc,
                            );
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                            if let Some(p) = pop_fin.upgrade() { p.popdown(); }
                        }
                        Err(err) => {
                            let msg = format_group_err("整组绑核失败", "Group CPU affinity failed", &err, loc);
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                        }
                    }
                },
            );
        });
        aff_flow.insert(&btn, -1);
    }
    box_root.append(&aff_flow);

    box_root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    // Group State Controls: Pause / Resume / Force Kill
    let state_hdr = gtk4::Label::new(Some(tr(
        loc,
        "整组进程状态控制",
        "Group State Control",
    )));
    state_hdr.add_css_class("nd-row-title");
    state_hdr.set_halign(gtk4::Align::Start);
    box_root.append(&state_hdr);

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
    box_root.append(&state_row);

    for (btn, suspend, act_zh, act_en) in [
        (&btn_pause, true, "已暂停应用组", "Paused app group"),
        (&btn_resume, false, "已恢复应用组", "Resumed app group"),
    ] {
        let pids_c = controllable.clone();
        let rt_c = rt.clone();
        let st_w = status_lbl.downgrade();
        let coord_c = coord.clone();
        let slot_c = refresh_slot.clone();
        let pop_w = popover.downgrade();
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let b_w = b.downgrade();
            let pids_bg = pids_c.clone();
            let st_fin = st_w.clone();
            let coord_fin = coord_c.clone();
            let slot_fin = slot_c.clone();
            let pop_fin = pop_w.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        suspend_or_resume_process_group(&pids_bg, suspend)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    if let Some(btn) = b_w.upgrade() { btn.set_sensitive(true); }
                    match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(act_zh, act_en, &summary, loc);
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                            if let Some(p) = pop_fin.upgrade() { p.popdown(); }
                            if let Some(rc) = slot_fin.upgrade() && let Some(ref f) = *rc.borrow() {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = format_group_err("整组状态控制失败", "Group state control failed", &err, loc);
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    {
        let pids_c = controllable;
        let group_title = group_display;
        let rt_c = rt.clone();
        let st_w = status_lbl.downgrade();
        let coord_c = coord.clone();
        let slot_c = refresh_slot.clone();
        let pop_w = popover.downgrade();
        btn_kill.connect_clicked(move |b| {
            let count = pids_c.len();
            let heading = match loc {
                UiLocale::ZhCn => format!("强制终止应用组 {group_title}（共 {count} 个进程）？"),
                UiLocale::EnUs => format!("Force kill app group {group_title} ({count} processes)?"),
            };
            let body = tr(
                loc,
                "将立即强制结束组内所有当前用户进程，未保存的数据会直接丢失。",
                "Immediately kills all user-owned processes in this group without cleanup; unsaved work will be lost.",
            );
            let accept = tr(loc, "强制终止整组", "Force Kill Group");
            let pids_bg = pids_c.clone();
            let rt_bg = rt_c.clone();
            let st_done = st_w.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            let pop_done = pop_w.clone();

            confirm_destructive(Some(b), &heading, body, accept, move || {
                if let Some(p) = pop_done.upgrade() {
                    p.popdown();
                }
                let st_fin = st_done.clone();
                let coord_fin = coord_done.clone();
                let slot_fin = slot_done.clone();
                coord_done.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            terminate_user_process_group(&pids_bg, true).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(
                                "已强制终止应用组",
                                "Force killed app group",
                                &summary,
                                loc,
                            );
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                            if let Some(rc) = slot_fin.upgrade() && let Some(ref f) = *rc.borrow() {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = format_group_err("强制终止应用组失败", "Force killing app group failed", &err, loc);
                            if let Some(st) = st_fin.upgrade() { st.set_text(&msg); }
                            coord_fin.toast(&msg);
                        }
                    },
                );
            });
        });
    }

    popover.set_child(Some(&box_root));
    popover
}
