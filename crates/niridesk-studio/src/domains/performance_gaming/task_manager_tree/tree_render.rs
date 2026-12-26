//! Grouped process list filtering, scoring, sorting, and lazy child-row population.
//!
//! Does NOT build individual expandable group headers ([`super::group_row`]) or the group
//! management popover ([`super::group_popover`]).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ProcessEntry, ProcessGroup, ProcessGroupSort, ProcessTreeNode, build_process_groups,
};

use super::formatters::localize_subprocess_role;
use super::group_row::build_expandable_group_widget;
use crate::domains::performance_gaming::task_manager::{
    DEFAULT_GROUP_DISPLAY_CAP, ProcScopeFilter, ProcSortMode, ProcessRowContext,
    build_process_row_widget, cmp_cpu_percent_desc,
};
use crate::domains::{DesktopAppIndex, clear_box_children, score_search_match};

pub(super) struct FilteredGroup {
    pub(super) score: u32,
    pub(super) group: ProcessGroup,
    /// When search matched only specific child subprocesses (not the group headline),
    /// store the matching child PIDs so the group auto-expands directly onto them.
    pub(super) matched_child_pids: Option<HashSet<i32>>,
}

pub(super) fn sort_filtered_groups(filtered_groups: &mut [FilteredGroup], sort: ProcSortMode) {
    filtered_groups.sort_unstable_by(|a, b| {
        b.score.cmp(&a.score).then_with(|| match sort {
            ProcSortMode::Cpu => {
                cmp_cpu_percent_desc(a.group.total_cpu_percent, b.group.total_cpu_percent)
                    .then_with(|| b.group.total_mem_kib.cmp(&a.group.total_mem_kib))
            }
            ProcSortMode::Ram => b.group.total_mem_kib.cmp(&a.group.total_mem_kib),
            ProcSortMode::Name => a
                .group
                .display_name
                .to_ascii_lowercase()
                .cmp(&b.group.display_name.to_ascii_lowercase()),
        })
    });
}

/// Populate `container` with Windows-style expandable application process groups.
// Single internal call site (`task_manager::card_shell::lifecycle`); passes 11 distinct list/filter/context handles directly.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::performance_gaming) fn populate_grouped_process_tree(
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
        ProcScopeFilter::User => procs
            .iter()
            .filter(|p| p.owned_by_current_user)
            .cloned()
            .collect(),
        ProcScopeFilter::All | ProcScopeFilter::GpuOnly => procs.to_vec(),
    };

    let all_groups = build_process_groups(&base_procs, group_sort, ctx.self_pid, |p| {
        app_index.resolve_process_app_identity(p, locale)
    });

    let mut hidden_other_scope: usize = 0;
    if searching && scope != ProcScopeFilter::All {
        for p in procs {
            let excluded = match scope {
                ProcScopeFilter::User => !p.owned_by_current_user,
                ProcScopeFilter::GpuOnly | ProcScopeFilter::All => false,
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
        sort_filtered_groups(&mut filtered_groups, sort);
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

pub(super) fn populate_group_children(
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
