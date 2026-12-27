//! Flat process list renderer (`populate_process_rows`), individual row builder
//! (`build_process_row_widget`), and memory badge tooltip formatter.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessEntry, terminate_user_process};

use super::popover_controls::build_process_manage_popover;
use super::{
    DEFAULT_PROCESS_DISPLAY_CAP, ProcScopeFilter, ProcSortMode, ProcessRowContext, ProcessViewOptions,
};
use crate::domains::{
    DesktopAppIndex, app_icon_widget, clear_box_children, configure_ellipsize, confirm_destructive, score_search_match,
    set_pointer,
};
use crate::i18n_helpers::{format_bytes_compact, localize_process_label};


pub(in crate::domains::performance_gaming) fn format_mem_badge_tooltip(proc: &ProcessEntry, locale: UiLocale) -> String {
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

/// Map non-finite (`NaN`, `±Inf`) CPU readings to `f32::NEG_INFINITY` so descending
/// `f32::total_cmp` maintains a strict total order and sinks invalid readings below finite rows.
#[inline]
pub(in crate::domains::performance_gaming) fn cmp_cpu_percent_desc(
    a: f32,
    b: f32,
) -> std::cmp::Ordering {
    let ka = if a.is_finite() { a } else { f32::NEG_INFINITY };
    let kb = if b.is_finite() { b } else { f32::NEG_INFINITY };
    kb.total_cmp(&ka)
}

/// Format a finite, non-negative CPU badge label (`NaN`, `±Inf`, and negatives clamp to `0.0%`).
#[inline]
pub(super) fn format_cpu_percent_pill(cpu_percent: f32) -> String {
    let pct = if cpu_percent.is_finite() { cpu_percent.max(0.0) } else { 0.0 };
    format!("CPU {pct:.1}%")
}

pub(super) fn sort_filtered_processes(
    filtered: &mut [(u32, &ProcessEntry, Option<String>, Option<String>)],
    sort: ProcSortMode,
    searching: bool,
) {
    match sort {
        ProcSortMode::Cpu => {
            filtered.sort_unstable_by(|a, b| {
                let rel = if searching {
                    b.0.cmp(&a.0)
                } else {
                    std::cmp::Ordering::Equal
                };
                rel.then_with(|| cmp_cpu_percent_desc(a.1.cpu_percent, b.1.cpu_percent))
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
                    let an = a.3.as_deref().unwrap_or(&a.1.name).to_lowercase();
                    let bn = b.3.as_deref().unwrap_or(&b.1.name).to_lowercase();
                    an.cmp(&bn)
                })
                .then_with(|| a.1.pid.cmp(&b.1.pid))
            });
        }
    }
}

pub(super) fn populate_process_rows(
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

    sort_filtered_processes(&mut filtered, opts.sort, searching);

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
pub(in crate::domains::performance_gaming) fn build_process_row_widget(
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

    let cpu_pill = gtk4::Label::new(Some(&format_cpu_percent_pill(proc.cpu_percent)));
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
                "将向该用户进程发送终止信号，未保存的数据可能会丢失。",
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

