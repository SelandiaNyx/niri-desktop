//! Log presentation for the service viewer. Format bounded results away
//! from GTK and translate errors without including stderr or raw filters.
//! Queries and generation checks stay in journal_logs.rs.

use super::super::disks_mounts::{MAX_ERROR_DISPLAY_CHARS, sanitize_display_text};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{JournalLogEntry, SystemOpsError};

pub(super) fn journal_error_text(error: &SystemOpsError, loc: UiLocale) -> &'static str {
    match error {
        SystemOpsError::Validation(_) => tr(
            loc,
            "单元名称无效。请核对名称或明确清空筛选。",
            "Invalid unit name. Check it or clear the filter explicitly.",
        ),
        SystemOpsError::PermissionDenied(_) => tr(
            loc,
            "无权读取这些日志。请切换到用户会话。",
            "Access denied. Switch to the user session.",
        ),
        SystemOpsError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => tr(
            loc,
            "系统缺少日志查询组件。",
            "The journal reader is unavailable.",
        ),
        _ => tr(
            loc,
            "日志查询未完成。请缩小筛选范围后重试。",
            "Journal query failed. Narrow the filters and retry.",
        ),
    }
}

pub(super) fn format_journal_entries(entries: &[JournalLogEntry], locale: UiLocale) -> String {
    if entries.is_empty() {
        return tr(
            locale,
            "-- 当前筛选条件下没有匹配的日志 --",
            "-- no journal entries matched current filter --",
        )
        .to_string();
    }
    let mut out = String::new();
    for e in entries {
        let secs = (e.timestamp_usec / 1_000_000) as i64;
        let ts = glib::DateTime::from_unix_local(secs)
            .and_then(|dt| dt.format("%H:%M:%S"))
            .map(|g| g.to_string())
            .unwrap_or_else(|_| "00:00:00".to_string());
        let prio_tag = match e.priority {
            0..=3 => tr(locale, "错误", "ERR "),
            4 => tr(locale, "警告", "WARN"),
            5 => tr(locale, "通知", "NOTE"),
            6 => tr(locale, "信息", "INFO"),
            _ => tr(locale, "调试", "DBG "),
        };
        let clean_unit = sanitize_display_text(&e.unit, MAX_ERROR_DISPLAY_CHARS);
        let clean_msg = niridesk_sys::sanitize_journal_message(&e.message);
        out.push_str(&format!("[{ts}] [{prio_tag}] {clean_unit}: {clean_msg}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn journal_formatting_and_copy_pass_single_language_audit() {
        let empty_zh = format_journal_entries(&[], UiLocale::ZhCn);
        let empty_en = format_journal_entries(&[], UiLocale::EnUs);
        assert!(empty_zh.contains("没有匹配的日志"));
        assert!(empty_en.contains("no journal entries matched"));

        let logs = vec![
            JournalLogEntry {
                timestamp_usec: 1_700_000_000_000_000,
                unit: "niridesk-shell.service".into(),
                priority: 3,
                pid: Some(1234),
                message: "GPU probe recovered".into(),
            },
            JournalLogEntry {
                timestamp_usec: 1_700_000_005_000_000,
                unit: "pipewire.service".into(),
                priority: 4,
                pid: None,
                message: "\x1b[33mXRUN\x1b[0m avoided".into(),
            },
        ];
        let rendered = format_journal_entries(&logs, UiLocale::EnUs);
        assert!(rendered.contains("[ERR ] niridesk-shell.service: GPU probe recovered"));
        assert!(rendered.contains("[WARN] pipewire.service: XRUN avoided"));
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains("[0m"));

        for loc in UiLocale::ALL {
            for s in [
                journal_error_text(&SystemOpsError::Validation("ignored".into()), loc),
                journal_error_text(&SystemOpsError::PermissionDenied("ignored".into()), loc),
                journal_error_text(&SystemOpsError::CommandFailed("ignored".into()), loc),
                tr(
                    loc,
                    "journalctl 系统与会话日志",
                    "Live journalctl Log Viewer",
                ),
                tr(
                    loc,
                    "按服务单元、严重级别与关键词实时筛选结构化系统日志（自动清洗 ANSI 终端控制符）。",
                    "Filter live structured journalctl entries by unit name, severity priority, and keyword (ANSI escape codes stripped automatically).",
                ),
                tr(loc, "当前：会话日志", "Scope: Session"),
                tr(loc, "当前：系统日志", "Scope: System"),
                tr(loc, "复制日志", "Copy"),
                tr(loc, "查询日志", "Query Logs"),
            ] {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
        }
    }
}
