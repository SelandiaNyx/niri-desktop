//! Expandable application group header row with lazy subprocess tree toggling and End Group action.
//!
//! Does NOT own filtering/sorting ([`super::tree_render`]) or the group management popover
//! ([`super::group_popover`]).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessGroup, ProcessTreeNode, UserSignal};
use crate::domains::process_actions::process_job;

use super::formatters::{format_group_mem_tooltip, format_group_op_result};
use super::group_popover::build_group_manage_popover;
use super::tree_render::populate_group_children;
use crate::domains::performance_gaming::task_manager::{ProcessRowContext, paging::ProcessPages};
use crate::domains::{app_icon_widget, configure_ellipsize, confirm_destructive, set_pointer};
use crate::i18n_helpers::format_bytes_compact;

pub(super) fn build_expandable_group_widget(
    group: ProcessGroup,
    matched_child_pids: Option<HashSet<i32>>,
    expanded_groups: &Rc<RefCell<HashSet<String>>>,
    pages: &Rc<ProcessPages>,
    child_limit: usize,
    direct_pid: Option<i32>,
    ctx: &ProcessRowContext<'_>,
) -> gtk4::Box {
    let locale = ctx.locale;
    let group_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    group_box.add_css_class("nd-proc-group");

    let shown = matched_child_pids.as_ref().map_or(group.members.len(), HashSet::len);
    let matches = |m: &ProcessTreeNode| matched_child_pids.as_ref().is_none_or(|set| set.contains(&m.process.pid));
    let direct_match = direct_pid.and_then(|pid| {
        group.members.iter().filter(|m| matches(m)).position(|m| m.process.pid == pid)
    });
    let auto_expand = matched_child_pids.is_some() || direct_match.is_some();
    let initially_expanded =
        auto_expand || expanded_groups.borrow().contains(group.key.as_str());

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_row.add_css_class("nd-proc-group-row");
    if initially_expanded {
        header_row.add_css_class("expanded");
    }

    let chevron_btn = gtk4::Button::from_icon_name(if initially_expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    });
    chevron_btn.add_css_class("nd-proc-chevron");
    chevron_btn.set_valign(gtk4::Align::Center);
    set_pointer(&chevron_btn);
    chevron_btn.set_tooltip_text(Some(tr(
        locale,
        "展开或折叠该应用组内的子进程树",
        "Expand or collapse subprocesses in this app group",
    )));
    header_row.append(&chevron_btn);

    let icon_w = app_icon_widget(
        group.icon.as_deref(),
        "application-x-executable-symbolic",
        20,
    );
    header_row.append(&icon_w);

    let title_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    title_box.add_css_class("nd-user-content");
    title_box.set_hexpand(true);
    title_box.set_valign(gtk4::Align::Center);
    set_pointer(&title_box);

    let name_lbl = gtk4::Label::new(Some(&group.display_name));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 24);
    title_box.append(&name_lbl);

    let total = group.members.len();
    let counts = if shown < total { format!("({shown} / {total})") } else { format!("({total})") };
    let count_badge = gtk4::Label::new(Some(&counts));
    count_badge.set_tooltip_text(Some(tr(
        locale,
        "组操作适用于整组中可控制的进程，包括筛选或分页隐藏的进程。",
        "Group actions include all eligible processes, even on other pages or hidden by a filter.",
    )));
    count_badge.add_css_class("nd-proc-count-badge");
    count_badge.add_css_class("nd-tabular");
    count_badge.set_valign(gtk4::Align::Center);
    title_box.append(&count_badge);

    header_row.append(&title_box);

    if group.uses_drm_gpu {
        let gpu_pill = gtk4::Label::new(Some("DRM GPU"));
        gpu_pill.add_css_class("nd-badge");
        gpu_pill.add_css_class("nd-badge-accent");
        header_row.append(&gpu_pill);
    }

    let cpu_pill = gtk4::Label::new(Some(&format!("CPU {:.1}%", group.total_cpu_percent)));
    cpu_pill.add_css_class("nd-badge");
    cpu_pill.add_css_class("nd-tabular");
    header_row.append(&cpu_pill);

    let mem_pill = gtk4::Label::new(Some(&format_bytes_compact(
        group.total_mem_kib.saturating_mul(1024),
    )));
    mem_pill.add_css_class("nd-badge");
    mem_pill.add_css_class("nd-tabular");
    mem_pill.set_tooltip_text(Some(&format_group_mem_tooltip(&group, locale)));
    header_row.append(&mem_pill);

    // Group-level Manage popover button (Pause / Resume / CPU Core Pin / Force Kill Group)
    let group_targets = group.control_selection();
    let has_controllable = group_targets.is_some();
    let manage_btn = gtk4::MenuButton::builder()
        .label(tr(locale, "整组", "Group"))
        .valign(gtk4::Align::Center)
        .build();
    manage_btn.add_css_class("nd-cpu-menu");
    if ctx.rt.read_only_mode {
        manage_btn.set_sensitive(false);
        manage_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        set_pointer(&manage_btn);
        manage_btn.set_tooltip_text(Some(tr(
            locale,
            "查看应用组汇总占用，或对整组执行核心绑定、暂停/恢复与强制终止",
            "Inspect group totals or apply CPU pinning, pause/resume, and force kill to the whole group",
        )));
        let group_for_pop = group.clone();
        let topo_c = Rc::clone(ctx.cpu_topo);
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let ref_slot_c = ctx.refresh_slot.clone();
        let ren_slot_c = ctx.render_slot.clone();
        let pop_cnt_c = Rc::clone(ctx.active_popovers);
        let pend_c = Rc::clone(ctx.pending_render);

        manage_btn.set_create_popup_func(move |mb| {
            let pop = build_group_manage_popover(
                mb,
                &group_for_pop,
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
    header_row.append(&manage_btn);

    // Group-level End Group button (SIGTERM across all user-controllable PIDs in group)
    let can_end_group = !ctx.rt.read_only_mode && has_controllable;
    let end_btn = gtk4::Button::with_label(tr(locale, "结束组", "End Group"));
    end_btn.add_css_class("nd-action-danger");
    end_btn.set_sensitive(can_end_group);
    if ctx.rt.read_only_mode {
        end_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if let Some(selection) = group_targets {
        set_pointer(&end_btn);
        let group_title = group.display_name.clone();
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let slot_c = ctx.refresh_slot.clone();
        end_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let pid_count = selection.count();
            let heading = match locale {
                UiLocale::ZhCn => format!("结束应用组 {group_title}（共 {pid_count} 个进程）？"),
                UiLocale::EnUs => format!("End app group {group_title} ({pid_count} processes)?"),
            };
            let body = tr(
                locale,
                "将向该应用组内所有当前用户所属进程发送安全退出信号，未保存的数据可能会丢失。",
                "This asks all verified processes in the group to exit. Unsaved work may be lost.",
            );
            let accept = tr(locale, "结束整组", "End Group");
            let btn_confirm = btn.clone();
            let targets = selection.clone();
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
                    process_job(locale, move || targets.signal(UserSignal::Terminate)),
                    move |res| match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(
                                "已发送整组退出信号",
                                "Sent group termination signal",
                                &summary,
                                locale,
                            );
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
                                UiLocale::ZhCn => format!("结束应用组失败：{err}"),
                                UiLocale::EnUs => format!("Failed ending app group: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    },
                );
            });
        });
    } else {
        end_btn.set_tooltip_text(Some(tr(
            locale,
            "无法核实整组归属，请展开列表逐项管理。",
            "Group ownership could not be verified. Expand the list to manage individual processes.",
        )));
    }
    header_row.append(&end_btn);

    group_box.append(&header_row);

    // Lazily populated subprocess tree children container
    let children_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    children_box.add_css_class("nd-proc-children");
    children_box.set_visible(initially_expanded);
    group_box.append(&children_box);

    let populated = Rc::new(Cell::new(false));
    // Paging is a view-only operation. Compute it after constructing the
    // header and its full verified action targets, before allocating any
    // child row. The lazy callback retains only this bounded slice.
    let visible = pages.child(&children_box, &group.key, shown, child_limit, direct_match, ctx);
    let nodes_to_show: Vec<ProcessTreeNode> = group.members.into_iter()
        .filter(matches)
        .skip(visible.start)
        .take(visible.len())
        .collect();

    // Populate immediately when already expanded (e.g. preserved across 2s refresh or search hit).
    if initially_expanded {
        populate_group_children(&children_box, &nodes_to_show, &group.display_name, ctx);
        populated.set(true);
    }

    // Wire lazy expand/collapse on BOTH chevron click and title-area click!
    let toggle_expand: Rc<dyn Fn()> = {
        let key = group.key.clone();
        let group_title = group.display_name.clone();
        let expanded_set = Rc::clone(expanded_groups);
        // Both the chevron and the title gesture below own this callback.
        // Capturing either widget or its parent strongly would retain every
        // old group, including its control targets, after a live refresh.
        let hdr_w = header_row.downgrade();
        let chev_w = chevron_btn.downgrade();
        let kids_w = children_box.downgrade();
        let pop_flag = populated;
        let nodes_rc = Rc::new(nodes_to_show);
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let topo_c = Rc::clone(ctx.cpu_topo);
        let ref_slot_c = ctx.refresh_slot.clone();
        let ren_slot_c = ctx.render_slot.clone();
        let pop_cnt_c = Rc::clone(ctx.active_popovers);
        let pend_c = Rc::clone(ctx.pending_render);
        let self_pid = ctx.self_pid;
        let observations = std::sync::Arc::clone(ctx.observations);

        Rc::new(move || {
            let (Some(hdr_w), Some(chev_w), Some(kids_w)) =
                (hdr_w.upgrade(), chev_w.upgrade(), kids_w.upgrade())
            else {
                return;
            };
            let now_open = !kids_w.is_visible();
            if now_open {
                if !pop_flag.replace(true) {
                    let lazy_ctx = ProcessRowContext {
                        rt: &rt_c,
                        status_lbl: &st_c,
                        coord: &coord_c,
                        cpu_topo: &topo_c,
                        refresh_slot: &ref_slot_c,
                        render_slot: &ren_slot_c,
                        active_popovers: &pop_cnt_c,
                        pending_render: &pend_c,
                        locale,
                        self_pid,
                        observations: &observations,
                    };
                    populate_group_children(&kids_w, &nodes_rc, &group_title, &lazy_ctx);
                }
                expanded_set.borrow_mut().insert(key.clone());
                hdr_w.add_css_class("expanded");
                chev_w.set_icon_name("pan-down-symbolic");
            } else {
                expanded_set.borrow_mut().remove(key.as_str());
                hdr_w.remove_css_class("expanded");
                chev_w.set_icon_name("pan-end-symbolic");
            }
            kids_w.set_visible(now_open);
        })
    };

    {
        let cb = Rc::clone(&toggle_expand);
        chevron_btn.connect_clicked(move |_| cb());
    }
    {
        let cb = toggle_expand;
        let click = gtk4::GestureClick::new();
        click.connect_released(move |_, _, _, _| cb());
        title_box.add_controller(click);
    }

    group_box
}
