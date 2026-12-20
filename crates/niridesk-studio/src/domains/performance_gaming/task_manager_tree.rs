//! Domain 6 Submodule — Windows-Style Grouped Process Tree Renderer & Batch Group Controls.
//!
//! - **What this file owns**:
//!   - [`populate_grouped_process_tree`]: Converts live [`ProcessEntry`] snapshots into
//!     Windows-style expandable application groups via [`niridesk_sys::build_process_groups`],
//!     displaying true proportional memory totals (`sum(PSS)` with graceful `VmRSS` fallback),
//!     preserving user-expanded groups across 2-second live refreshes, auto-expanding groups
//!     when search hits a child subprocess, and lazily instantiating child GTK widgets on expand.
//!   - [`build_group_manage_popover`]: Group-level governance popover supporting batch CPU core
//!     affinity (`apply_cpu_affinity_to_group`), batch suspend/resume (`SIGSTOP`/`SIGCONT`),
//!     and confirmed batch force-kill (`SIGKILL`).
//!   - Localized [`SubprocessRole`] labels and strict `ZhCn` / `EnUs` single-language unit tests.
//! - **Explicitly does NOT touch**: Never builds the outer `"perf-processes"` card/toolbar
//!   (`task_manager.rs`), never performs `/proc` polling (`niridesk-sys`), and never terminates or
//!   signals PID `<= 1`, self PID, or other UIDs.
//! - **Fault-isolation & safety boundaries**: Dynamic app names, binary names, cmdlines, and
//!   cgroup unit strings carry `"nd-user-content"`; live auto-refresh pauses automatically while
//!   any group popover is open (`active_popovers`).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    GroupOpSummary, ProcessEntry, ProcessGroup, ProcessGroupSort, ProcessTreeNode, SubprocessRole,
    apply_cpu_affinity_to_group, build_process_groups, suspend_or_resume_process_group,
    terminate_user_process_group,
};

use super::task_manager::{
    DEFAULT_GROUP_DISPLAY_CAP, ProcScopeFilter, ProcSortMode, ProcessRowContext,
    build_process_affinity_presets, build_process_row_widget,
};
use crate::domains::{
    DesktopAppIndex, app_icon_widget, clear_box_children, configure_ellipsize, confirm_destructive,
    make_pill_button, score_search_match, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;

/// Localized short human-readable role tag for a child subprocess inside a multi-process group.
pub(super) fn localize_subprocess_role(role: SubprocessRole, locale: UiLocale) -> &'static str {
    match role {
        SubprocessRole::GpuProcess => tr(locale, "GPU 进程", "GPU Process"),
        SubprocessRole::Renderer => tr(locale, "渲染器 / 标签页", "Renderer / Tab"),
        SubprocessRole::Utility => tr(locale, "实用工具进程", "Utility Process"),
        SubprocessRole::Zygote => tr(locale, "进程孵化器", "Zygote"),
        SubprocessRole::CrashReporter => tr(locale, "崩溃监控进程", "Crash Reporter"),
        SubprocessRole::WebHelper => tr(locale, "网页渲染助手", "Web Helper"),
        SubprocessRole::AudioService => tr(locale, "音频服务", "Audio Service"),
        SubprocessRole::WineProton => tr(locale, "兼容层运行环境", "Compatibility Layer"),
        SubprocessRole::WaylandBridge => tr(locale, "窗口协议桥接", "Display Bridge"),
        SubprocessRole::ShellHelper => tr(locale, "脚本与管道助手", "Shell Helper"),
    }
}

/// Format an accurate, single-language tooltip explaining a group's aggregated true memory.
pub(super) fn format_group_mem_tooltip(group: &ProcessGroup, locale: UiLocale) -> String {
    let eff = format_bytes_compact(group.total_mem_kib.saturating_mul(1024));
    let rss = format_bytes_compact(group.total_rss_kib.saturating_mul(1024));
    let count = group.members.len();
    match locale {
        UiLocale::ZhCn => {
            if group.uses_pss && group.total_rss_kib > group.total_mem_kib {
                format!(
                    "整组真实按比例内存：{eff}（共 {count} 个进程；原始常驻累加为 {rss}，已剔除共享页重复统计）"
                )
            } else if group.uses_pss {
                format!("整组真实按比例内存：{eff}（共 {count} 个进程）")
            } else {
                format!("整组常驻内存：{eff}（共 {count} 个进程，受权限限制按常驻内存估算）")
            }
        }
        UiLocale::EnUs => {
            if group.uses_pss && group.total_rss_kib > group.total_mem_kib {
                format!(
                    "Group proportional memory: {eff} ({count} processes; raw resident sum {rss}, shared pages de-duplicated)"
                )
            } else if group.uses_pss {
                format!("Group proportional memory: {eff} ({count} processes)")
            } else {
                format!(
                    "Group resident memory: {eff} ({count} processes; privileged fallback estimate)"
                )
            }
        }
    }
}

fn format_group_op_result(
    action_zh: &str,
    action_en: &str,
    summary: &GroupOpSummary,
    locale: UiLocale,
) -> String {
    let handled = summary.succeeded + summary.already_exited;
    match locale {
        UiLocale::ZhCn => {
            if summary.failed > 0 || summary.skipped_protected > 0 {
                format!(
                    "{action_zh}：已处理 {handled} 个进程（跳过受保护 {}，失败 {}）。",
                    summary.skipped_protected, summary.failed
                )
            } else {
                format!("{action_zh}：已处理 {handled} 个进程。")
            }
        }
        UiLocale::EnUs => {
            if summary.failed > 0 || summary.skipped_protected > 0 {
                format!(
                    "{action_en}: handled {handled} processes (skipped protected {}, failed {}).",
                    summary.skipped_protected, summary.failed
                )
            } else {
                format!("{action_en}: handled {handled} processes.")
            }
        }
    }
}

struct FilteredGroup {
    score: u32,
    group: ProcessGroup,
    /// When search matched only specific child subprocesses (not the group headline),
    /// store the matching child PIDs so the group auto-expands directly onto them.
    matched_child_pids: Option<HashSet<i32>>,
}

/// Populate `container` with Windows-style expandable application process groups.
#[allow(clippy::too_many_arguments)]
pub(super) fn populate_grouped_process_tree(
    container: &gtk4::Box,
    count_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    procs: &[ProcessEntry],
    app_index: &DesktopAppIndex,
    scope: ProcScopeFilter,
    sort: ProcSortMode,
    query: &str,
    show_all: bool,
    expanded_groups: &Rc<RefCell<HashSet<String>>>,
    ctx: &ProcessRowContext<'_>,
) {
    clear_box_children(container);
    let locale = ctx.locale;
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

    let searching = !query.trim().is_empty();
    let group_sort = match sort {
        ProcSortMode::Cpu => ProcessGroupSort::Cpu,
        ProcSortMode::Ram => ProcessGroupSort::Memory,
        ProcSortMode::Name => ProcessGroupSort::Name,
    };

    // Partition by UID scope first, then group so `GpuOnly` preserves every member of a GPU-using
    // application (e.g. Chrome's GPU + renderer tabs stay aggregated into one true total!).
    let base_procs: Vec<ProcessEntry> = match scope {
        ProcScopeFilter::User | ProcScopeFilter::GpuOnly => procs
            .iter()
            .filter(|p| p.owned_by_current_user)
            .cloned()
            .collect(),
        ProcScopeFilter::All => procs.to_vec(),
    };

    let all_groups = build_process_groups(&base_procs, group_sort, ctx.self_pid, |p| {
        app_index.resolve_process_app_identity(p, locale)
    });

    let mut hidden_other_scope: usize = 0;
    if searching && scope != ProcScopeFilter::All {
        for p in procs {
            let excluded = match scope {
                ProcScopeFilter::User => !p.owned_by_current_user,
                ProcScopeFilter::GpuOnly => !p.owned_by_current_user,
                ProcScopeFilter::All => false,
            };
            if !excluded {
                continue;
            }
            let (_, friendly) = app_index.resolve_for_process(p, locale);
            let pid_str = p.pid.to_string();
            if score_search_match(
                query,
                &[friendly.as_deref().unwrap_or(""), &p.name, &pid_str],
                &[&p.cmdline],
            )
            .is_some()
            {
                hidden_other_scope += 1;
            }
        }
    }

    let mut filtered_groups: Vec<FilteredGroup> = Vec::with_capacity(all_groups.len());
    for g in all_groups {
        if scope == ProcScopeFilter::GpuOnly && !g.uses_drm_gpu {
            if searching {
                let mut hit = false;
                for m in &g.members {
                    let pid_str = m.process.pid.to_string();
                    let friendly = m
                        .app_identity
                        .as_ref()
                        .map(|i| i.display_name.as_str())
                        .unwrap_or("");
                    if score_search_match(
                        query,
                        &[&g.display_name, friendly, &m.process.name, &pid_str],
                        &[&m.process.cmdline],
                    )
                    .is_some()
                    {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    hidden_other_scope += g.members.len();
                }
            }
            continue;
        }

        if !searching {
            filtered_groups.push(FilteredGroup {
                score: 0,
                group: g,
                matched_child_pids: None,
            });
            continue;
        }

        let header_score = score_search_match(
            query,
            &[&g.display_name],
            &[g.cgroup_label.as_deref().unwrap_or("")],
        );
        let mut best_child_score: Option<u32> = None;
        let mut matched_pids: HashSet<i32> = HashSet::new();
        for m in &g.members {
            let pid_str = m.process.pid.to_string();
            let friendly = m
                .app_identity
                .as_ref()
                .map(|i| i.display_name.as_str())
                .unwrap_or("");
            let role_txt = m
                .role
                .map(|r| localize_subprocess_role(r, locale))
                .unwrap_or("");
            if let Some(sc) = score_search_match(
                query,
                &[friendly, &m.process.name, role_txt, &pid_str],
                &[&m.process.cmdline],
            ) {
                matched_pids.insert(m.process.pid);
                best_child_score = Some(best_child_score.map_or(sc, |cur| cur.max(sc)));
            }
        }

        match (header_score, best_child_score) {
            (Some(hs), cs) => {
                // Group headline matched directly: keep all children available under the group.
                let score = cs.map_or(hs, |c| hs.max(c));
                filtered_groups.push(FilteredGroup {
                    score,
                    group: g,
                    matched_child_pids: None,
                });
            }
            (None, Some(cs)) => {
                // Only specific child subprocesses matched: auto-expand onto matching children!
                filtered_groups.push(FilteredGroup {
                    score: cs,
                    group: g,
                    matched_child_pids: Some(matched_pids),
                });
            }
            (None, None) => {}
        }
    }

    if searching {
        filtered_groups.sort_unstable_by(|a, b| {
            b.score.cmp(&a.score).then_with(|| match sort {
                ProcSortMode::Cpu => b
                    .group
                    .total_cpu_percent
                    .partial_cmp(&a.group.total_cpu_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.group.total_mem_kib.cmp(&a.group.total_mem_kib)),
                ProcSortMode::Ram => b.group.total_mem_kib.cmp(&a.group.total_mem_kib),
                ProcSortMode::Name => a
                    .group
                    .display_name
                    .to_ascii_lowercase()
                    .cmp(&b.group.display_name.to_ascii_lowercase()),
            })
        });
    }

    let total_groups = filtered_groups.len();
    let matched_proc_count: usize = filtered_groups.iter().map(|fg| fg.group.members.len()).sum();
    let total_all = procs.len();
    let limit = if show_all || searching {
        total_groups
    } else {
        total_groups.min(DEFAULT_GROUP_DISPLAY_CAP)
    };
    expand_btn.set_visible(total_groups > limit);

    count_lbl.set_text(&match locale {
        UiLocale::ZhCn => {
            if hidden_other_scope > 0 {
                format!(
                    "共 {total_groups} 个应用组 / {matched_proc_count} 个进程（另有 {hidden_other_scope} 项在「全部进程」中）"
                )
            } else if limit < total_groups {
                format!(
                    "显示前 {limit} / {total_groups} 个应用组（共 {matched_proc_count} / {total_all} 个进程）"
                )
            } else {
                format!(
                    "共 {total_groups} 个应用组 / {matched_proc_count} 个进程（系统总计 {total_all} 个）"
                )
            }
        }
        UiLocale::EnUs => {
            if hidden_other_scope > 0 {
                format!(
                    "{total_groups} app groups / {matched_proc_count} processes ({hidden_other_scope} more under All)"
                )
            } else if limit < total_groups {
                format!(
                    "Showing {limit} of {total_groups} app groups ({matched_proc_count} / {total_all} processes)"
                )
            } else {
                format!(
                    "{total_groups} app groups / {matched_proc_count} processes ({total_all} total)"
                )
            }
        }
    });

    if filtered_groups.is_empty() {
        let empty_msg = if hidden_other_scope > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "当前筛选范围无匹配应用组，但系统进程中另有 {hidden_other_scope} 个匹配项，点击「全部进程」即可查看。"
                ),
                UiLocale::EnUs => format!(
                    "No matches in this filter, but {hidden_other_scope} matching processes exist under All."
                ),
            }
        } else {
            tr(
                locale,
                "未找到符合筛选条件的应用组或进程。",
                "No app groups or processes match the current filter.",
            )
            .to_string()
        };
        let empty = gtk4::Label::new(Some(&empty_msg));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    // Prune stale expanded keys that disappeared so `expanded_groups` stays bounded over time.
    {
        let live_keys: HashSet<&str> = filtered_groups
            .iter()
            .map(|fg| fg.group.key.as_str())
            .collect();
        if !searching {
            expanded_groups
                .borrow_mut()
                .retain(|k| live_keys.contains(k.as_str()));
        }
    }

    for fg in filtered_groups.into_iter().take(limit) {
        let group = fg.group;
        if group.members.len() == 1 {
            // Single-process group: render directly as one crisp row without redundant chevron.
            let node = &group.members[0];
            let friendly = node
                .app_identity
                .as_ref()
                .filter(|id| id.is_desktop_app)
                .map(|id| id.display_name.clone());
            let icon_spec = node
                .app_identity
                .as_ref()
                .and_then(|id| id.icon.clone())
                .or_else(|| group.icon.clone());
            let row = build_process_row_widget(
                &node.process,
                icon_spec.as_deref(),
                friendly.as_deref(),
                None,
                None,
                ctx,
            );
            container.append(&row);
            continue;
        }

        let group_widget = build_expandable_group_widget(
            group,
            fg.matched_child_pids,
            expanded_groups,
            ctx,
        );
        container.append(&group_widget);
    }
}

fn build_expandable_group_widget(
    group: ProcessGroup,
    matched_child_pids: Option<HashSet<i32>>,
    expanded_groups: &Rc<RefCell<HashSet<String>>>,
    ctx: &ProcessRowContext<'_>,
) -> gtk4::Box {
    let locale = ctx.locale;
    let group_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    group_box.add_css_class("nd-proc-group");

    let auto_expand = matched_child_pids.is_some();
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

    let count_badge = gtk4::Label::new(Some(&format!("({})", group.members.len())));
    count_badge.add_css_class("nd-proc-count-badge");
    count_badge.add_css_class("nd-tabular");
    count_badge.set_valign(gtk4::Align::Center);
    title_box.append(&count_badge);

    if let Some(ref cg) = group.cgroup_label {
        title_box.set_tooltip_text(Some(cg));
    }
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
    let has_controllable = !group.controllable_pids.is_empty();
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
    } else if can_end_group {
        set_pointer(&end_btn);
        let target_pids = group.controllable_pids.clone();
        let group_title = group.display_name.clone();
        let rt_c = ctx.rt.clone();
        let st_c = ctx.status_lbl.clone();
        let coord_c = ctx.coord.clone();
        let slot_c = ctx.refresh_slot.clone();
        end_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let pid_count = target_pids.len();
            let heading = match locale {
                UiLocale::ZhCn => format!("结束应用组 {group_title}（共 {pid_count} 个进程）？"),
                UiLocale::EnUs => format!("End app group {group_title} ({pid_count} processes)?"),
            };
            let body = tr(
                locale,
                "将向该应用组内所有当前用户所属进程发送安全退出信号，未保存的数据可能会丢失。",
                "This sends a graceful termination signal to every user-owned process in the group; unsaved work may be lost.",
            );
            let accept = tr(locale, "结束整组", "End Group");
            let btn_confirm = btn.clone();
            let pids_bg = target_pids.clone();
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
                            terminate_user_process_group(&pids_bg, false).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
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
    }
    header_row.append(&end_btn);

    group_box.append(&header_row);

    // Lazily populated subprocess tree children container
    let children_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    children_box.add_css_class("nd-proc-children");
    children_box.set_visible(initially_expanded);
    group_box.append(&children_box);

    let populated = Rc::new(Cell::new(false));
    let nodes_to_show: Vec<ProcessTreeNode> = if let Some(ref hit_pids) = matched_child_pids {
        group
            .members
            .into_iter()
            .filter(|m| hit_pids.contains(&m.process.pid))
            .collect()
    } else {
        group.members
    };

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
        let hdr_w = header_row;
        let chev_w = chevron_btn.clone();
        let kids_w = children_box;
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

        Rc::new(move || {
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

fn populate_group_children(
    children_box: &gtk4::Box,
    nodes: &[ProcessTreeNode],
    group_display_name: &str,
    ctx: &ProcessRowContext<'_>,
) {
    let locale = ctx.locale;
    for node in nodes {
        let role_label = node.role.map(|r| localize_subprocess_role(r, locale));
        // Avoid repeating the exact same app display name on every child row when a clear
        // subprocess role or distinct binary name communicates more signal.
        let friendly_opt = node
            .app_identity
            .as_ref()
            .filter(|id| id.is_desktop_app && !id.display_name.eq_ignore_ascii_case(group_display_name))
            .map(|id| id.display_name.as_str());
        let icon_spec = node
            .app_identity
            .as_ref()
            .and_then(|id| id.icon.as_deref());
        let child_row = build_process_row_widget(
            &node.process,
            icon_spec,
            friendly_opt,
            role_label,
            Some((node.depth, node.is_last_sibling)),
            ctx,
        );
        children_box.append(&child_row);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_group_manage_popover(
    anchor: &gtk4::MenuButton,
    group: &ProcessGroup,
    cpu_topo: &Rc<niridesk_sys::CpuTopologyInfo>,
    rt: &crate::runtime::StudioRuntime,
    status_lbl: &gtk4::Label,
    coord: &crate::domains::DomainCoordinator,
    refresh_slot: &super::task_manager::ProcRefreshWeakSlot,
    render_slot: &super::task_manager::ProcRefreshWeakSlot,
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
    {
        let pop_cnt = Rc::clone(active_popovers);
        let pend = Rc::clone(pending_render);
        let ren_slot = render_slot.clone();
        let counted = Rc::clone(&counted_open);
        let anchor_w = anchor.downgrade();
        popover.connect_closed(move |_| {
            if counted.replace(false) {
                pop_cnt.set(pop_cnt.get().saturating_sub(1));
                if pop_cnt.get() == 0 && pend.replace(false) {
                    let ren_idle = ren_slot.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(rc) = ren_idle.upgrade()
                            && let Some(ref f) = *rc.borrow()
                        {
                            f();
                        }
                    });
                }
            }
            if let Some(mb) = anchor_w.upgrade() {
                mb.set_popover(None::<&gtk4::Popover>);
            }
        });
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
    let hdr_title = gtk4::Label::new(Some(&group.display_name));
    hdr_title.add_css_class("nd-row-title");
    hdr_title.add_css_class("nd-user-content");
    hdr_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&hdr_title, 28);
    let hdr_sub = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!(
            "共 {} 个进程 · 主进程 PID {}",
            group.members.len(),
            group.leader_pid
        ),
        UiLocale::EnUs => format!(
            "{} processes · Leader PID {}",
            group.members.len(),
            group.leader_pid
        ),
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
        let cg_lbl = gtk4::Label::new(Some(cg));
        cg_lbl.add_css_class("nd-caption");
        cg_lbl.add_css_class("nd-user-content");
        cg_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&cg_lbl, 44);
        box_root.append(&cg_lbl);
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
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .homogeneous(false)
        .max_children_per_line(3)
        .build();
    for (preset_label, cpu_ids) in build_process_affinity_presets(cpu_topo, loc) {
        let btn = make_pill_button(&preset_label, false);
        let pids_c = controllable.clone();
        let rt_c = rt.clone();
        let st_c = status_lbl.clone();
        let coord_c = coord.clone();
        let pop_w = popover.downgrade();
        let preset_name = preset_label.clone();
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let b_fin = b.clone();
            let pids_bg = pids_c.clone();
            let cpus_bg = cpu_ids.clone();
            let st_fin = st_c.clone();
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
                    b_fin.set_sensitive(true);
                    match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(
                                &format!("整组绑核 ({preset_fin})"),
                                &format!("Group affinity ({preset_fin})"),
                                &summary,
                                loc,
                            );
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if let Some(p) = pop_fin.upgrade() {
                                p.popdown();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("整组绑核失败：{err}"),
                                UiLocale::EnUs => format!("Group CPU affinity failed: {err}"),
                            };
                            st_fin.set_text(&msg);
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
        let st_c = status_lbl.clone();
        let coord_c = coord.clone();
        let slot_c = refresh_slot.clone();
        let pop_w = popover.downgrade();
        btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let b_fin = b.clone();
            let pids_bg = pids_c.clone();
            let st_fin = st_c.clone();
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
                    b_fin.set_sensitive(true);
                    match res {
                        Ok(summary) => {
                            let msg = format_group_op_result(act_zh, act_en, &summary, loc);
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                            if let Some(p) = pop_fin.upgrade() {
                                p.popdown();
                            }
                            if let Some(rc) = slot_fin.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("整组状态控制失败：{err}"),
                                UiLocale::EnUs => format!("Group state control failed: {err}"),
                            };
                            st_fin.set_text(&msg);
                            coord_fin.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    {
        let pids_c = controllable;
        let group_title = group.display_name.clone();
        let rt_c = rt.clone();
        let st_c = status_lbl.clone();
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
            let st_done = st_c.clone();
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
                                UiLocale::ZhCn => format!("强制终止应用组失败：{err}"),
                                UiLocale::EnUs => format!("Force killing app group failed: {err}"),
                            };
                            st_fin.set_text(&msg);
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

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn grouped_task_manager_copy_and_role_labels_pass_strict_single_language_audit() {
        let all_roles = [
            SubprocessRole::GpuProcess,
            SubprocessRole::Renderer,
            SubprocessRole::Utility,
            SubprocessRole::Zygote,
            SubprocessRole::CrashReporter,
            SubprocessRole::WebHelper,
            SubprocessRole::AudioService,
            SubprocessRole::WineProton,
            SubprocessRole::WaylandBridge,
            SubprocessRole::ShellHelper,
        ];

        let sample_group = ProcessGroup {
            key: "app:1000:google-chrome".into(),
            display_name: "Chrome".into(),
            icon: Some("google-chrome".into()),
            leader_pid: 15855,
            cgroup_label: Some("app-com.google.Chrome-15855.scope".into()),
            total_cpu_percent: 12.5,
            total_mem_kib: 1_800_000,
            total_rss_kib: 4_300_000,
            uses_pss: true,
            all_pss_exact: true,
            uses_drm_gpu: true,
            owned_by_current_user: true,
            controllable_pids: vec![15855, 15876],
            members: Vec::new(),
        };
        let summary = GroupOpSummary {
            requested: 3,
            succeeded: 2,
            already_exited: 1,
            skipped_protected: 0,
            failed: 0,
            first_error: None,
        };

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for role in all_roles {
                let lbl = localize_subprocess_role(role, loc);
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "invalid subprocess role copy ({loc:?}): {lbl}"
                );
            }

            let tip = format_group_mem_tooltip(&sample_group, loc);
            assert_eq!(
                validate_single_language_copy(loc, &tip),
                Ok(()),
                "invalid group memory tooltip ({loc:?}): {tip}"
            );

            let op_msg = format_group_op_result(
                "已发送整组退出信号",
                "Sent group termination signal",
                &summary,
                loc,
            );
            assert_eq!(
                validate_single_language_copy(loc, &op_msg),
                Ok(()),
                "invalid group op message ({loc:?}): {op_msg}"
            );

            let static_labels = [
                tr(loc, "分组树", "Grouped"),
                tr(loc, "平铺", "Flat"),
                tr(loc, "整组", "Group"),
                tr(loc, "结束组", "End Group"),
                tr(loc, "结束整组", "End Group"),
                tr(loc, "结束", "End"),
                tr(loc, "整组即时 CPU 绑核", "Group Live CPU Core Affinity"),
                tr(loc, "整组进程状态控制", "Group State Control"),
                tr(loc, "整组暂停", "Pause Group"),
                tr(loc, "整组恢复", "Resume Group"),
                tr(loc, "整组强制终止", "Force Kill Group"),
                tr(loc, "强制终止整组", "Force Kill Group"),
                tr(
                    loc,
                    "展开或折叠该应用组内的子进程树",
                    "Expand or collapse subprocesses in this app group",
                ),
                tr(
                    loc,
                    "查看应用组汇总占用，或对整组执行核心绑定、暂停/恢复与强制终止",
                    "Inspect group totals or apply CPU pinning, pause/resume, and force kill to the whole group",
                ),
                tr(
                    loc,
                    "将向该应用组内所有当前用户所属进程发送安全退出信号，未保存的数据可能会丢失。",
                    "This sends a graceful termination signal to every user-owned process in the group; unsaved work may be lost.",
                ),
                tr(
                    loc,
                    "该组内无可由当前用户直接控制的进程，仅开放只读统计。",
                    "No user-controllable processes in this group; read-only summary only.",
                ),
                tr(
                    loc,
                    "将立即强制结束组内所有当前用户进程，未保存的数据会直接丢失。",
                    "Immediately kills all user-owned processes in this group without cleanup; unsaved work will be lost.",
                ),
                tr(
                    loc,
                    "未找到符合筛选条件的应用组或进程。",
                    "No app groups or processes match the current filter.",
                ),
            ];
            for copy in static_labels {
                assert_eq!(
                    validate_single_language_copy(loc, copy),
                    Ok(()),
                    "invalid grouped task manager copy ({loc:?}): {copy}"
                );
            }
        }
    }
}
