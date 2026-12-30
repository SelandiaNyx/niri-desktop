//! Grouped process list filtering, scoring, sorting, and lazy child-row population.
//!
//! Does NOT build individual expandable group headers ([`super::group_row`]) or the group
//! management popover ([`super::group_popover`]).

use std::borrow::Cow;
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
    ProcScopeFilter, ProcSortMode, ProcessRowContext, ProcessViewOptions, TaskSnapshot,
    build_process_row_widget, cmp_cpu_percent_desc,
    paging::{GROUP_ROWS, child_capacity},
};
use crate::domains::{clear_box_children, score_search_match};

pub(super) struct FilteredGroup {
    pub(super) score: u32,
    pub(super) group: ProcessGroup,
    /// When search matched only specific child subprocesses (not the group headline),
    /// store the matching child PIDs so the group auto-expands directly onto them.
    pub(super) matched_child_pids: Option<HashSet<i32>>,
}

pub(super) fn sort_filtered_groups(filtered_groups: &mut [FilteredGroup], sort: ProcSortMode) {
    filtered_groups.sort_unstable_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| match sort {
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
            .then_with(|| a.group.leader_pid.cmp(&b.group.leader_pid))
    });
}

impl FilteredGroup {
    fn count(&self) -> usize {
        self.matched_child_pids
            .as_ref()
            .map_or(self.group.members.len(), HashSet::len)
    }
}

/// Preserve full group totals and action targets. Count and page only the
/// children admitted by the filter when the headline itself did not match.
fn filter_group(g: ProcessGroup, query: &str, locale: UiLocale) -> Option<FilteredGroup> {
    if query.is_empty() {
        return Some(FilteredGroup {
            score: 0,
            group: g,
            matched_child_pids: None,
        });
    }
    let header = score_search_match(query, &[&g.display_name], &[]);
    let mut best = header;
    let mut matches = HashSet::new();
    for member in &g.members {
        let pid = member.process.pid.to_string();
        let friendly = member
            .app_identity
            .as_ref()
            .map(|id| id.display_name.as_str())
            .unwrap_or("");
        let role = member
            .role
            .map(|role| localize_subprocess_role(role, locale))
            .unwrap_or("");
        if let Some(score) =
            score_search_match(query, &[friendly, &member.process.name, role, &pid], &[])
        {
            if header.is_none() {
                matches.insert(member.process.pid);
            }
            let rank = if pid == query { u32::MAX } else { score };
            best = Some(best.map_or(rank, |b| b.max(rank)));
        }
    }
    Some(FilteredGroup {
        score: best?,
        group: g,
        matched_child_pids: header.is_none().then_some(matches),
    })
}

/// Populate one bounded page of expandable application groups.
pub(in crate::domains::performance_gaming) fn populate_grouped_process_tree(
    container: &gtk4::Box,
    count_lbl: &gtk4::Label,
    pager: &gtk4::Box,
    snapshot: &TaskSnapshot,
    opts: &ProcessViewOptions<'_>,
    expanded_groups: &Rc<RefCell<HashSet<String>>>,
    ctx: &ProcessRowContext<'_>,
) {
    clear_box_children(container);
    let locale = ctx.locale;
    let procs = &snapshot.entries;
    let scope = opts.scope;
    let sort = opts.sort;
    let query = opts.query.trim();
    let searching = !query.is_empty();
    let direct_pid = query
        .parse::<i32>()
        .ok()
        .filter(|pid| pid.to_string() == query);
    let group_sort = match sort {
        ProcSortMode::Cpu => ProcessGroupSort::Cpu,
        ProcSortMode::Ram => ProcessGroupSort::Memory,
        ProcSortMode::Name => ProcessGroupSort::Name,
    };

    // Partition by UID scope first, then group so `GpuOnly` preserves every member of a GPU-using
    // application (e.g. Chrome's GPU + renderer tabs stay aggregated into one true total!).
    let base_procs: Cow<'_, [ProcessEntry]> =
        if scope == ProcScopeFilter::User && procs.iter().any(|p| !p.owned_by_current_user) {
            Cow::Owned(
                procs
                    .iter()
                    .filter(|p| p.owned_by_current_user)
                    .cloned()
                    .collect(),
            )
        } else {
            Cow::Borrowed(procs)
        };

    let mut all_groups = build_process_groups(&base_procs, group_sort, ctx.self_pid, |p| {
        snapshot.identity(p.pid).cloned()
    });

    // Distinct service groups can resolve to the same desktop identity.
    // A view cursor must never move the other instance, or keep old keys
    // when a live process disappears during an active search.
    for group in &mut all_groups {
        group.key = format!("{}:{}", group.leader_pid, group.key);
    }
    let live_keys: HashSet<&str> = all_groups.iter().map(|g| g.key.as_str()).collect();
    opts.pages.retain_groups(&live_keys);
    expanded_groups
        .borrow_mut()
        .retain(|k| live_keys.contains(k.as_str()));

    let mut hidden_other_scope: usize = 0;
    if searching && scope == ProcScopeFilter::User {
        for p in procs.iter().filter(|p| !p.owned_by_current_user) {
            let friendly = snapshot
                .identity(p.pid)
                .filter(|id| id.is_desktop_app)
                .map(|id| id.display_name.as_str());
            let pid_str = p.pid.to_string();
            let role = snapshot
                .role(p.pid)
                .map(|role| localize_subprocess_role(role, locale))
                .unwrap_or("");
            if score_search_match(
                query,
                &[friendly.unwrap_or(""), &p.name, &pid_str, role],
                &[],
            )
            .is_some()
            {
                hidden_other_scope += 1;
            }
        }
    }

    let mut filtered_groups: Vec<FilteredGroup> = Vec::with_capacity(all_groups.len());
    for mut g in all_groups {
        // Grouping receives only argument-free rows. Restore the role inferred
        // in the worker before discarding argv, including browser helpers.
        for node in &mut g.members {
            node.role = snapshot.role(node.process.pid);
        }
        let excluded = scope == ProcScopeFilter::GpuOnly && !g.uses_drm_gpu;
        if let Some(group) = filter_group(g, query, locale) {
            if excluded {
                if searching {
                    hidden_other_scope += group.count();
                }
            } else {
                filtered_groups.push(group);
            }
        }
    }

    if searching {
        sort_filtered_groups(&mut filtered_groups, sort);
    }

    let total_groups = filtered_groups.len();
    let matched_proc_count: usize = filtered_groups.iter().map(FilteredGroup::count).sum();
    let total_all = procs.len();
    let visible = opts
        .pages
        .top(pager, container, total_groups, GROUP_ROWS, ctx);
    let summary = match (locale, hidden_other_scope) {
        (UiLocale::ZhCn, 0) => format!(
            "共 {total_groups} 个应用组 / {matched_proc_count} 个进程（系统总计 {total_all} 个）"
        ),
        (UiLocale::ZhCn, _) => format!(
            "共 {total_groups} 个应用组 / {matched_proc_count} 个进程（另有 {hidden_other_scope} 项在「全部进程」中）"
        ),
        (UiLocale::EnUs, 0) => format!(
            "{total_groups} app groups / {matched_proc_count} processes ({total_all} total)"
        ),
        (UiLocale::EnUs, _) => format!(
            "{total_groups} app groups / {matched_proc_count} processes ({hidden_other_scope} more under All)"
        ),
    };
    count_lbl.set_text(&summary);
    count_lbl.set_tooltip_text(Some(&summary));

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

    let expandable = filtered_groups[visible.clone()]
        .iter()
        .filter(|fg| fg.group.members.len() > 1)
        .count();
    let child_limit = child_capacity(expandable);
    for fg in filtered_groups.drain(visible) {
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
            opts.pages,
            child_limit,
            direct_pid,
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
            .filter(|id| {
                id.is_desktop_app && !id.display_name.eq_ignore_ascii_case(group_display_name)
            })
            .map(|id| id.display_name.as_str());
        let icon_spec = node.app_identity.as_ref().and_then(|id| id.icon.as_deref());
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
