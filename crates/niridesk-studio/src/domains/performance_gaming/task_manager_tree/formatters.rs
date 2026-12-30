//! Single-language formatting helpers for grouped process trees and batch group operations.
//!
//! Does NOT construct GTK widgets ([`super::tree_render`], [`super::group_row`], [`super::group_popover`]).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GroupOpSummary, ProcessGroup, SubprocessRole};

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

pub(super) fn group_name(group: &ProcessGroup) -> String {
    let clean = crate::domains::sanitize::sanitize_single_line(&group.display_name, 96);
    if clean.is_empty() {
        format!("PID {}", group.leader_pid)
    } else {
        clean
    }
}

/// A search match and a control selection need not be the same set.
/// Use the frozen selection count even when a page shows only one row.
pub(super) fn group_scope(leader: i32, count: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!(
            "主进程 PID {leader}。仅操作本次选定的 {count} 个进程，包括被筛选或分页隐藏的进程。之后加入的进程不受影响。"
        ),
        UiLocale::EnUs => format!(
            "Leader PID {leader}. Selected processes ({count}) include those hidden by filters or on other pages. Processes joining later are excluded."
        ),
    }
}

pub(super) fn format_group_op_result(
    action: &str,
    summary: &GroupOpSummary,
    locale: UiLocale,
) -> String {
    // A process that exited before delivery cannot count as a successful
    // pause, termination request or CPU change. Never show first_error.
    let GroupOpSummary {
        requested,
        succeeded,
        already_exited,
        skipped_protected,
        failed,
        ..
    } = *summary;
    let clean =
        requested == succeeded && already_exited == 0 && skipped_protected == 0 && failed == 0;
    match locale {
        UiLocale::ZhCn if clean => format!("{action} · 选中 {requested} · 成功 {succeeded}"),
        UiLocale::EnUs if clean => {
            format!("{action} · Selected {requested} · Succeeded {succeeded}")
        }
        UiLocale::ZhCn => format!(
            "{action} · 选中 {requested} · 成功 {succeeded} · 已退出 {already_exited} · 受保护 {skipped_protected} · 失败 {failed}"
        ),
        UiLocale::EnUs => format!(
            "{action} · Selected {requested} · Succeeded {succeeded} · Already exited {already_exited} · Protected {skipped_protected} · Failed {failed}"
        ),
    }
}
