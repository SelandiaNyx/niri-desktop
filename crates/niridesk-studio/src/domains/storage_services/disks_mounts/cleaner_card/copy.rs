//! Bilingual copy for a cache review and its actual outcome. Never report
//! logical file lengths as reclaimed blocks, nor show paths from Trash Info.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CleanupIssue, CleanupResult, CleanupSummary, SafeCacheTarget as Target};

use crate::i18n_helpers::format_bytes_compact;

pub(in crate::domains::storage_services) fn format_cache_stat(
    bytes: u64,
    files: usize,
    loc: UiLocale,
) -> String {
    let size = format_bytes_compact(bytes);
    let text = if files == 1 {
        tr(
            loc,
            "文件大小 {size}（共 1 个文件）",
            "Size: {size} (1 file)",
        )
    } else {
        tr(
            loc,
            "文件大小 {size}（共 {count} 个文件）",
            "Size: {size} ({count} files)",
        )
    };
    text.replace("{size}", &size)
        .replace("{count}", &files.to_string())
}

fn counts(loc: UiLocale, stats: CleanupSummary, done: bool) -> String {
    let text = if done {
        tr(
            loc,
            "已清理 {items} 项，未清理 {skipped} 项",
            "{items} removed · {skipped} left",
        )
    } else {
        tr(
            loc,
            "可清理 {items} 项，保留 {skipped} 项",
            "{items} eligible · {skipped} kept",
        )
    };
    text.replace("{items}", &stats.items.to_string())
        .replace("{skipped}", &stats.skipped.to_string())
}

pub(super) fn overview(loc: UiLocale, stats: CleanupSummary) -> String {
    if stats.items == 0 {
        if stats.skipped == 0 {
            return tr(loc, "没有可清理的项目。", "Nothing to clean.").into();
        }
        return tr(
            loc,
            "没有可安全清理的项目，已保留 {n} 项。",
            "Nothing to clean. Kept {n}.",
        )
        .replace("{n}", &stats.skipped.to_string());
    }
    format!(
        "{}\n{}",
        counts(loc, stats, false),
        format_cache_stat(stats.bytes, stats.files, loc)
    )
}

pub(super) fn confirmation(loc: UiLocale, target: Target, summary: &str) -> (&'static str, String) {
    let (title, warning) = match target {
        Target::Thumbnails => (
            tr(loc, "删除已核对的缩略图？", "Delete reviewed thumbnails?"),
            tr(
                loc,
                "原图会保留。应用可能需要重新生成预览。",
                "Originals stay in place. Apps may need to rebuild previews.",
            ),
        ),
        Target::Trash => (
            tr(
                loc,
                "选择要永久删除的项目",
                "Choose items to delete permanently",
            ),
            tr(
                loc,
                "只删除勾选的项目及其恢复信息，无法撤销。其他磁盘的回收站不受影响。",
                "Selected items and their restore records will be lost. This cannot be undone. Other drives are unaffected.",
            ),
        ),
    };
    (title, format!("{summary}\n\n{warning}"))
}

pub(super) fn feedback(loc: UiLocale, done: CleanupResult) -> String {
    let counts = counts(loc, done.removed, true);
    if done.interrupted {
        let warning = tr(
            loc,
            "清理中断。已删除 {files} 个文件，目录可能只清理了一部分。请重新检查。",
            "Stopped early. Deleted {files}. Some folders may be partly cleaned. Review again.",
        )
        .replace("{files}", &done.removed.files.to_string());
        return format!("{counts}\n{warning}");
    }
    counts
}

pub(super) fn issue(loc: UiLocale, error: CleanupIssue) -> &'static str {
    match error {
        CleanupIssue::Changed => tr(
            loc,
            "内容已变化，未删除任何内容。请重新检查。",
            "The folder changed. Nothing was deleted. Review again.",
        ),
        CleanupIssue::Busy => tr(
            loc,
            "另一次清理正在进行，请稍后检查。",
            "Another cleanup is in progress. Try again later.",
        ),
        CleanupIssue::Limit => tr(
            loc,
            "项目过多或目录过深，已停止检查。未删除任何内容。",
            "Too many entries or nested folders. Nothing was deleted.",
        ),
        CleanupIssue::Unavailable => tr(
            loc,
            "无法安全访问这个目录，未删除任何内容。",
            "Could not verify this folder. Nothing was deleted.",
        ),
    }
}

#[test]
fn no_claim_about_disk_space_or_unlocalized_errors() {
    use niridesk_design::validate_single_language_copy;
    let example = CleanupSummary {
        items: 3,
        files: 6,
        bytes: 8192,
        skipped: 4,
    };
    for loc in UiLocale::ALL {
        let review = overview(loc, example);
        for target in [Target::Thumbnails, Target::Trash] {
            let (heading, body) = confirmation(loc, target, &review);
            for line in heading
                .lines()
                .chain(body.lines())
                .filter(|s| !s.is_empty())
            {
                assert_eq!(validate_single_language_copy(loc, line), Ok(()));
            }
        }
        for error in [
            CleanupIssue::Unavailable,
            CleanupIssue::Changed,
            CleanupIssue::Busy,
            CleanupIssue::Limit,
        ] {
            assert_eq!(
                validate_single_language_copy(loc, issue(loc, error)),
                Ok(())
            );
        }
        for interrupted in [true, false] {
            let message = feedback(
                loc,
                CleanupResult {
                    removed: example,
                    interrupted,
                },
            );
            assert!(message.contains('3') && message.contains('4'));
            assert_eq!(message.contains('6'), interrupted);
            assert!(!message.contains("KiB"));
            for line in message.lines() {
                assert_eq!(validate_single_language_copy(loc, line), Ok(()));
            }
        }
    }
}
