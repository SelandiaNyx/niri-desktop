//! Single-language formatting helpers for grouped process trees and batch group operations.
//!
//! Does NOT construct GTK widgets ([`super::tree_render`], [`super::group_row`], [`super::group_popover`]).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GroupOpSummary, ProcessGroup, SubprocessRole};

use crate::i18n_helpers::format_bytes_compact;

/// Localized short human-readable role tag for a child subprocess inside a multi-process group.
pub(super) fn localize_subprocess_role(
    role: SubprocessRole,
    locale: UiLocale,
) -> &'static str {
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
pub(super) fn format_group_mem_tooltip(
    group: &ProcessGroup,
    locale: UiLocale,
) -> String {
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

pub(super) fn format_group_op_result(
    action_zh: &str,
    action_en: &str,
    summary: &GroupOpSummary,
    locale: UiLocale,
) -> String {
    let handled = summary.succeeded.saturating_add(summary.already_exited);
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
