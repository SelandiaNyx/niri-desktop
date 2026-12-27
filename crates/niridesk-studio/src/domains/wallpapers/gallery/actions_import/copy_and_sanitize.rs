//! Pure Bidi/control text sanitization and single-language copy formatters for
//! `"wallpapers-gallery"` import, open-folder, and duplicate-cleanup flows.
//!
//! - **Owns**: [`sanitize_import_display_text`] and pure localized status/toast/dialog formatters
//!   for `import_local` and `folder_and_dedupe`.
//! - **Does NOT own**: GTK widgets, async task orchestration, or raw filesystem paths (raw
//!   `PathBuf` values are passed untouched to backend APIs and never sanitized before I/O).
//! - **Safety**: pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::sanitize::sanitize_single_line;
use crate::i18n_helpers::format_bytes_compact;

/// Maximum displayed character count (including trailing `'…'`) for backend error strings.
pub(super) const IMPORT_ERROR_MAX_CHARS: usize = 240;

/// Sanitize untrusted backend errors (which may embed arbitrary filenames via `Path::display()`)
/// before inserting them into single-line GTK status labels or toast notifications.
///
/// Delegates to [`sanitize_single_line`] so all Unicode whitespace (including `\r`, `\n`, `\t`,
/// VT `\u{000B}`, FF `\u{000C}`, and NEL `\u{0085}`) collapses to `' '` before `is_control()`,
/// the canonical 17 Bidi/zero-width/BOM format chars and C0/C1 controls are stripped, and output
/// is scalar-bounded to `max_chars` with `'…'`.
pub(super) fn sanitize_import_display_text(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

pub(super) fn format_import_error_message(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_import_display_text(err, IMPORT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("导入失败：{safe}"),
        UiLocale::EnUs => format!("Import failed: {safe}"),
    }
}

pub(super) fn format_import_outcome_message(
    newly_copied: bool,
    applied: bool,
    loc: UiLocale,
) -> &'static str {
    match (newly_copied, applied, loc) {
        (true, true, UiLocale::ZhCn) => "已导入本地壁纸目录并立即应用。",
        (false, true, UiLocale::ZhCn) => "检测到内容完全相同的壁纸，已自动去重并应用已有文件。",
        (true, false, UiLocale::ZhCn) => "已导入本地壁纸目录（未连接到桌面守护进程）。",
        (false, false, UiLocale::ZhCn) => "检测到相同壁纸，已自动去重并选中已有文件。",
        (true, true, UiLocale::EnUs) => "Imported into local wallpaper directory and applied.",
        (false, true, UiLocale::EnUs) => {
            "Identical file already exists; deduplicated and applied existing wallpaper."
        }
        (true, false, UiLocale::EnUs) => {
            "Imported into local wallpaper directory; shell daemon unreachable."
        }
        (false, false, UiLocale::EnUs) => {
            "Identical file already exists; deduplicated and selected existing wallpaper."
        }
    }
}

pub(super) fn format_open_dir_error_message(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_import_display_text(err, IMPORT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("无法创建本地壁纸目录：{safe}"),
        UiLocale::EnUs => format!("Could not create local wallpaper folder: {safe}"),
    }
}

pub(super) fn format_dedupe_scan_error_message(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_import_display_text(err, IMPORT_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("扫描重复壁纸失败：{safe}"),
        UiLocale::EnUs => format!("Failed scanning duplicate wallpapers: {safe}"),
    }
}

pub(super) fn format_dedupe_confirm_copy(
    count: usize,
    total_bytes: u64,
    loc: UiLocale,
) -> (String, String, &'static str) {
    let size_str = format_bytes_compact(total_bytes);
    let heading = match loc {
        UiLocale::ZhCn => format!("将 {count} 个重复壁纸移至回收站？"),
        UiLocale::EnUs => format!("Move {count} Duplicate Wallpapers to Trash?"),
    };
    let body = match loc {
        UiLocale::ZhCn => format!(
            "检测到 {count} 个完全相同的本地重复文件（共占用 {size_str}），清理后各组仍保留一份原文件。文件将移入回收站而非永久删除。"
        ),
        UiLocale::EnUs => format!(
            "Found {count} byte-identical duplicate files ({size_str} total). One original copy of each file will be kept, and duplicates will be moved to Trash."
        ),
    };
    let accept = tr(loc, "移至回收站", "Move to Trash");
    (heading, body, accept)
}

pub(super) fn format_dedupe_result_message(
    trashed: usize,
    failed: usize,
    loc: UiLocale,
) -> String {
    match (loc, failed) {
        (UiLocale::ZhCn, 0) => format!("已将 {trashed} 个重复壁纸移入回收站。"),
        (UiLocale::ZhCn, f) => format!("已移入回收站 {trashed} 个文件，另有 {f} 个移动失败。"),
        (UiLocale::EnUs, 0) => format!("Moved {trashed} duplicate wallpaper(s) to Trash."),
        (UiLocale::EnUs, f) => format!("Trashed {trashed} file(s); {f} failed."),
    }
}
