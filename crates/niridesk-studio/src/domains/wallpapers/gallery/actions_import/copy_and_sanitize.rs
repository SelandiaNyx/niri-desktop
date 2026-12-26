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

use crate::i18n_helpers::format_bytes_compact;

/// Maximum displayed character count (including trailing `'…'`) for backend error strings.
pub(super) const IMPORT_ERROR_MAX_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters
/// that can spoof visual reading order or hide characters inside GTK labels, tooltips, or toasts.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted backend errors (which may embed arbitrary filenames via `Path::display()`)
/// before inserting them into single-line GTK status labels or toast notifications.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace BEFORE checking
///   `c.is_control()` so adjacent words never glue together.
/// - Strips the canonical 17 Unicode Bidi/zero-width/BOM format chars (`U+061C`,
///   `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and C0/C1
///   control characters.
/// - Trims leading/trailing spaces and truncates to `max_chars` scalar values ending with `'…'`,
///   trimming any trailing space immediately before `'…'`.
pub(super) fn sanitize_import_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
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
