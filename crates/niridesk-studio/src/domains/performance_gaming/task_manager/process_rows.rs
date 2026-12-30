//! Flat process list renderer (`populate_process_rows`), individual row builder
//! (`build_process_row_widget`), and memory badge tooltip formatter.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ProcessEntry, UserSignal};

use crate::domains::process_actions::process_job;
use super::popover_controls::attach_process_manage_popover;
use super::{
    paging::FLAT_ROWS, ProcScopeFilter, ProcSortMode, ProcessRowContext, ProcessViewOptions, TaskSnapshot,
};
use crate::domains::{
    app_icon_widget, clear_box_children, configure_ellipsize, score_search_match,
    set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;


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
    pager: &gtk4::Box,
    snapshot: &TaskSnapshot,
    opts: &ProcessViewOptions<'_>,
    ctx: &ProcessRowContext<'_>,
) {
    let locale = ctx.locale;
    let procs = &snapshot.entries;
    clear_box_children(container);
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
        let meta = snapshot.identity(p.pid);
        let icon_spec = meta.and_then(|id| id.icon.clone());
        let friendly = meta.filter(|id| id.is_desktop_app).map(|id| id.display_name.clone());
        let pid_str = p.pid.to_string();
        let Some(score) = score_search_match(
            opts.query,
            &[friendly.as_deref().unwrap_or(""), &p.name, &pid_str],
            &[],
        ) else {
            continue;
        };
        if in_scope {
            // A process named like a PID must never displace that PID
            // below the fold, even when the user sorts by CPU or memory.
            let rank = if pid_str == opts.query.trim() { u32::MAX } else { score };
            filtered.push((rank, p, icon_spec, friendly));
        } else {
            hidden_other_scope += 1;
        }
    }

    sort_filtered_processes(&mut filtered, opts.sort, searching);

    let total_matched = filtered.len();
    let total_all = procs.len();
    let visible = opts.pages.top(pager, container, total_matched, FLAT_ROWS, ctx);
    let summary = match (locale, hidden_other_scope) {
        (UiLocale::ZhCn, 0) => format!("共 {total_matched} 个进程（系统总计 {total_all} 个）"),
        (UiLocale::ZhCn, _) => format!(
            "共 {total_matched} 个进程（另有 {hidden_other_scope} 个匹配项在「全部进程」中）"
        ),
        (UiLocale::EnUs, 0) => format!("{total_matched} processes ({total_all} total)"),
        (UiLocale::EnUs, _) => format!(
            "{total_matched} processes ({hidden_other_scope} more matches under All)"
        ),
    };
    count_lbl.set_text(&summary);
    count_lbl.set_tooltip_text(Some(&summary));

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

    for (_, proc, icon_spec, friendly) in filtered.drain(visible) {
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

/// Use the same bounded title in rows, menus and all confirmation
/// headings. Reserve room for both the executable and the child role,
/// even if the desktop name is unusually long. Arguments never enter it.
fn process_title(name: &str, app: Option<&str>, role: Option<&str>, pid: i32) -> String {
    use crate::domains::sanitize::sanitize_single_line;
    let name = sanitize_single_line(name, 24);
    let app = app.map(|s| sanitize_single_line(s, 28)).filter(|s| !s.is_empty());
    let base = match app {
        Some(app) if !name.is_empty() && !app.eq_ignore_ascii_case(&name) => {
            format!("{app} ({name})")
        }
        Some(app) => app,
        None if !name.is_empty() => name,
        None => format!("PID {pid}"),
    };
    match role.map(|s| sanitize_single_line(s, 20)).filter(|s| !s.is_empty()) {
        Some(role) => format!("{base} · {role}"),
        None => base,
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

    let title_text = process_title(&proc.name, friendly, role_tag.filter(|_| is_child), proc.pid);

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    info_col.add_css_class("nd-user-content");
    info_col.set_hexpand(true);

    let name_lbl = gtk4::Label::new(Some(&title_text));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, if is_child { 22 } else { 32 });
    info_col.append(&name_lbl);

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
        proc.owned_by_current_user && proc.pid > 1 && proc.pid != ctx.self_pid
        && proc.target.is_some_and(|t| t.pid() == proc.pid);
    let inspect_btn = gtk4::MenuButton::builder()
        .label(if is_user_controllable {
            tr(locale, "控制", "Manage")
        } else {
            tr(locale, "详情", "Inspect")
        })
        .valign(gtk4::Align::Center)
        .build();
    inspect_btn.add_css_class("nd-cpu-menu");
    if ctx.rt.read_only_mode || ctx.rt.gallery {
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
        let observation = ctx.observations.get(&proc.pid).copied();
        let icon_owned = icon_spec.map(ToOwned::to_owned);
        let title_owned = title_text.clone();
        let topo_c = Rc::clone(ctx.cpu_topo);
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.downgrade();
        let coord_c = ctx.coord.clone();
        let generation = coord_c.generation();
        let ref_slot_c = ctx.refresh_slot.clone();
        let ren_slot_c = ctx.render_slot.clone();
        let pop_cnt_c = Rc::clone(ctx.active_popovers);
        let pend_c = Rc::clone(ctx.pending_render);

        inspect_btn.set_create_popup_func(move |mb| {
            let Some(status) = st_c.upgrade() else { return };
            if coord_c.generation() != generation { return; }
            attach_process_manage_popover(
                mb,
                &proc_owned,
                observation,
                icon_owned.as_deref(),
                &title_owned,
                is_user_controllable,
                &topo_c,
                &rt_c,
                &status,
                &coord_c,
                &ref_slot_c,
                &ren_slot_c,
                &pop_cnt_c,
                &pend_c,
                locale,
            );
        });
    }
    row.append(&inspect_btn);

    let can_kill = !ctx.rt.read_only_mode && !ctx.rt.gallery && is_user_controllable;
    let kill_btn = gtk4::Button::with_label(if is_child {
        tr(locale, "结束", "End")
    } else {
        tr(locale, "结束进程", "Terminate")
    });
    kill_btn.add_css_class("nd-action-danger");
    kill_btn.set_sensitive(can_kill);
    if ctx.rt.read_only_mode || ctx.rt.gallery {
        kill_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else if can_kill && let Some(target) = proc.target {
        set_pointer(&kill_btn);
        let target_pid = proc.pid;
        let disp_name = title_text;
        let rt = ctx.rt.clone();
        let status = ctx.status_lbl.downgrade();
        let coord = ctx.coord.clone();
        let slot = ctx.refresh_slot.clone();
        super::action::bind_row(ctx, &kill_btn, move |action| {
            let heading = match locale {
                UiLocale::ZhCn => format!("结束进程 {disp_name} (PID {target_pid})？"),
                UiLocale::EnUs => format!("Terminate {disp_name} (PID {target_pid})?"),
            };
            let rt = rt.clone();
            let status = status.clone();
            let coord = coord.clone();
            let slot = slot.clone();
            action.confirm(
                &heading,
                tr(locale,
                    "将向该用户进程发送终止信号，未保存的数据可能会丢失。",
                    "This sends a termination signal. Unsaved work may be lost."),
                tr(locale, "结束进程", "Terminate"),
                move |action| {
                    let complete = coord.clone();
                    coord.spawn_scoped(
                        &rt,
                        process_job(locale, move || target.signal(UserSignal::Terminate)),
                        move |result| {
                            drop(action);
                            let message = match (result, locale) {
                                (Ok(()), UiLocale::ZhCn) => format!("已向进程 PID {target_pid} 发送退出信号。"),
                                (Ok(()), UiLocale::EnUs) => format!("Sent termination signal to PID {target_pid}."),
                                (Err(error), UiLocale::ZhCn) => format!("结束进程失败：{error}"),
                                (Err(error), UiLocale::EnUs) => format!("Failed terminating process: {error}"),
                            };
                            if let Some(label) = status.upgrade() {
                                label.set_text(&message);
                            }
                            complete.toast(&message);
                            if let Some(callback) = slot.upgrade().and_then(|s| s.borrow().clone()) {
                                callback();
                            }
                        },
                    );
                },
            );
        });
    }
    row.append(&kill_btn);

    row
}

#[cfg(test)]
mod title_tests {
    use super::process_title;

    #[test]
    fn menu_title_reserves_space_for_identity_and_role() {
        let app = "same".repeat(70);
        let title = process_title("worker\u{202e}", Some(&app), Some("Renderer / Tab"), 7);
        assert!(title.ends_with(" (worker) · Renderer / Tab"));
        assert!(title.chars().count() <= 80);
        assert_eq!(process_title("name", Some("Name"), None, 7), "Name");
        assert_eq!(process_title("\u{200b}\n", Some("\t"), Some("\u{202e}"), 7), "PID 7");
    }
}
