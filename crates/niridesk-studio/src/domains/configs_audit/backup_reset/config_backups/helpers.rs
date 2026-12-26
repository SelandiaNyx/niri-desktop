//! Pure single-language formatters and metadata display helpers for `"config-backups-history"`.
//!
//! - **Owns**: count badge text, expandable footer notes, timestamp + byte-size metadata lines,
//!   error messages, delete confirmation prompts, and accessible button labels.
//! - **Does NOT own**: GTK widget construction (`card_build.rs`, `row_build.rs`) or filesystem I/O
//!   (`niridesk_sys`).

use niridesk_ipc::UiLocale;

use super::super::snapshots_card::{
    INITIAL_BACKUP_CAP, MAX_SNAPSHOT_ERROR_CHARS, sanitize_snapshot_display,
};
use crate::i18n_helpers::format_bytes_compact;

pub(super) fn format_backup_count_badge(
    count: usize,
    capped_at_fetch: bool,
    loc: UiLocale,
) -> String {
    match (loc.is_zh(), capped_at_fetch) {
        (true, true) => format!("{count} 份备份以上"),
        (true, false) => format!("{count} 份备份"),
        (false, true) => format!("{count}+ Backups"),
        (false, false) => format!("{count} Backups"),
    }
}

pub(super) fn format_backup_footer_note(
    count: usize,
    expanded: bool,
    capped_at_fetch: bool,
    loc: UiLocale,
) -> String {
    match (expanded, loc.is_zh(), capped_at_fetch) {
        (true, true, true) => format!("已展开最新 {count} 份（达到单次加载上限）。"),
        (true, true, false) => format!("已展开全部 {count} 份历史备份。"),
        (true, false, true) => format!("Showing newest {count} backups (fetch cap reached)."),
        (true, false, false) => format!("Showing all {count} backups."),
        (false, true, true) => {
            format!("仅展示最新 {INITIAL_BACKUP_CAP} 份（至少 {count} 份）。")
        }
        (false, true, false) => {
            format!("仅展示最新 {INITIAL_BACKUP_CAP} 份（共 {count} 份）。")
        }
        (false, false, true) => {
            format!("Showing latest {INITIAL_BACKUP_CAP} of {count}+ backups.")
        }
        (false, false, false) => {
            format!("Showing latest {INITIAL_BACKUP_CAP} of {count} backups.")
        }
    }
}

/// Format backup creation timestamp (local time) and compact file size; falls back to size alone
/// if the timestamp cannot be represented as a local `glib::DateTime`.
pub(super) fn format_backup_meta(created_at_ms: u64, byte_len: u64) -> String {
    let ts_txt = i64::try_from(created_at_ms / 1000)
        .ok()
        .and_then(|ts_secs| glib::DateTime::from_unix_local(ts_secs).ok())
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S").ok())
        .map(|g| g.to_string())
        .unwrap_or_default();
    let size_txt = format_bytes_compact(byte_len);
    if ts_txt.is_empty() {
        size_txt
    } else {
        format!("{ts_txt} · {size_txt}")
    }
}

fn format_backup_error(loc: UiLocale, zh_prefix: &str, en_prefix: &str, err: &str) -> String {
    let safe = sanitize_snapshot_display(err, MAX_SNAPSHOT_ERROR_CHARS);
    match (safe.is_empty(), loc) {
        (true, UiLocale::ZhCn) => zh_prefix.to_string(),
        (true, UiLocale::EnUs) => en_prefix.to_string(),
        (false, UiLocale::ZhCn) => format!("{zh_prefix}：{safe}"),
        (false, UiLocale::EnUs) => format!("{en_prefix}: {safe}"),
    }
}

pub(super) fn format_backup_load_error(err_msg: &str, loc: UiLocale) -> String {
    format_backup_error(
        loc,
        "读取本地配置备份目录失败",
        "Failed loading config backup archive",
        err_msg,
    )
}

pub(super) fn format_backup_refresh_error(err: &str, loc: UiLocale) -> String {
    format_backup_error(
        loc,
        "刷新本地配置备份失败",
        "Failed refreshing backup archive",
        err,
    )
}

pub(super) fn format_backup_preview_error(err: &str, loc: UiLocale) -> String {
    format_backup_error(
        loc,
        "无法读取该备份文件内容",
        "Unable to preview backup file",
        err,
    )
}

pub(super) fn format_backup_delete_error(err: &str, loc: UiLocale) -> String {
    format_backup_error(
        loc,
        "删除配置备份失败",
        "Failed deleting config backup",
        err,
    )
}

pub(super) fn format_backup_delete_confirm_body(
    spec_id: &str,
    backup_id: &str,
    loc: UiLocale,
) -> String {
    let safe_spec = sanitize_snapshot_display(spec_id, 128);
    let safe_bak = sanitize_snapshot_display(backup_id, 128);
    if loc.is_zh() {
        format!("确定删除本地历史备份 {safe_spec}/{safe_bak} 吗？")
    } else {
        format!("Delete local backup archive {safe_spec}/{safe_bak}?")
    }
}

pub(super) fn format_backup_preview_a11y(full_label: &str, loc: UiLocale) -> String {
    let safe = sanitize_snapshot_display(full_label, 160);
    if loc.is_zh() {
        format!("预览备份内容 {safe}")
    } else {
        format!("Preview backup {safe}")
    }
}

pub(super) fn format_backup_delete_a11y(full_label: &str, loc: UiLocale) -> String {
    let safe = sanitize_snapshot_display(full_label, 160);
    if loc.is_zh() {
        format!("删除备份 {safe}")
    } else {
        format!("Delete backup {safe}")
    }
}
