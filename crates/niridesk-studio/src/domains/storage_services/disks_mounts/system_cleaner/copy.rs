//! Bilingual policy summaries. Archive size is not the space a snapshotting
//! filesystem will release. No subprocess diagnostic enters a GTK label.

use super::{Issue, Policy, Review, UiLocale, format_bytes_compact, tr};
use niridesk_sys::system_ops::storage_and_packages::system_cleanup::Outcome;

pub(super) fn issue(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::NoCandidates => tr(
            loc,
            "当前没有可清理的项目。",
            "Nothing to clean at present.",
        ),
        Issue::ToolMissing => tr(
            loc,
            "缺少对应的系统清理工具。",
            "The cleanup tool is unavailable.",
        ),
        Issue::NoJournal => tr(
            loc,
            "未找到本机的持久日志目录。",
            "No persistent journal on this system.",
        ),
        Issue::OtherVolume => tr(
            loc,
            "位置在其他分区或为只读，已跳过。",
            "Location is on another filesystem or read-only. Skipped.",
        ),
        Issue::Unavailable => tr(
            loc,
            "无法核实位置或内容，已停止。",
            "Could not verify this location or its contents. Stopped.",
        ),
        Issue::Stale => tr(
            loc,
            "预览已失效，请重新检查。",
            "Preview expired. Check again.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Issue::Authorization => tr(
            loc,
            "未获得授权或无法启动工具。",
            "Authorization or tool launch failed.",
        ),
        Issue::Timeout => tr(
            loc,
            "操作超时，结果未确认。请重新检查。",
            "Timed out. Check again to verify the result.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法确认清理结果，可能已部分完成。请重新检查。",
            "Cleanup may be partial. Check again to verify the result.",
        ),
    }
}

pub(super) fn summary(loc: UiLocale, review: &Review) -> String {
    preview(loc, review.policy(), review.count(), review.bytes())
}

pub(super) fn preview(loc: UiLocale, policy: Policy, count: usize, bytes: u64) -> String {
    let (msg, value) = match policy {
        Policy::Packages(keep) => (
            tr(
                loc,
                "每个软件包保留最近 {n} 版。可清理 {count} 个旧安装包及对应签名，约 {size}。",
                "Keep the latest {n} versions per package. {count} older archives and their signatures total about {size}.",
            ),
            keep.to_string(),
        ),
        Policy::Journals(days) => (
            tr(
                loc,
                "现有 {count} 份归档，共 {size}。仅按 {n} 天期限清理，实际可清理量由系统核定。",
                "{count} archived logs use {size}. Only archives eligible under the {n}-day policy are removed. The system determines how much.",
            ),
            days.to_string(),
        ),
    };
    msg.replace("{n}", &value)
        .replace("{count}", &count.to_string())
        .replace("{size}", &format_bytes_compact(bytes))
}

pub(super) fn outcome(loc: UiLocale, result: Outcome) -> String {
    if result.removed_files == 0 {
        return tr(
            loc,
            "预览中的文件均已保留。",
            "All files in the preview were kept.",
        )
        .into();
    }
    tr(loc,"已确认移除预览中的 {count} 个文件，合计 {size}。实际释放空间以磁盘读数为准。",
        "Verified removal of {count} files from the preview totaling {size}. Check disk usage for the actual space freed.")
        .replace("{count}",&result.removed_files.to_string())
        .replace("{size}",&format_bytes_compact(result.removed_bytes))
}
