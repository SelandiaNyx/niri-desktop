//! Display-free unit tests for `configs_audit::backup_reset::config_backups`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::super::snapshots_card::INITIAL_BACKUP_CAP;
use super::helpers::{
    format_backup_count_badge, format_backup_delete_a11y, format_backup_delete_confirm_body,
    format_backup_delete_error, format_backup_footer_note, format_backup_load_error,
    format_backup_meta, format_backup_preview_a11y, format_backup_preview_error,
    format_backup_refresh_error,
};

#[test]
fn backup_badge_and_footer_notes_format_all_states_cleanly() {
    for loc in UiLocale::ALL {
        for capped in [false, true] {
            let badge = format_backup_count_badge(42, capped, loc);
            validate_single_language_copy(loc, &badge).unwrap();
            match (loc, capped) {
                (UiLocale::ZhCn, true) => assert_eq!(badge, "42 份备份以上"),
                (UiLocale::ZhCn, false) => assert_eq!(badge, "42 份备份"),
                (UiLocale::EnUs, true) => assert_eq!(badge, "42+ Backups"),
                (UiLocale::EnUs, false) => assert_eq!(badge, "42 Backups"),
            }
            for expanded in [false, true] {
                let note = format_backup_footer_note(100, expanded, capped, loc);
                validate_single_language_copy(loc, &note).unwrap();
                if !expanded {
                    assert!(note.contains(&INITIAL_BACKUP_CAP.to_string()));
                }
                assert!(note.contains("100"));
            }
        }
    }
}

#[test]
fn backup_messages_and_a11y_labels_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        let sample_err = match loc {
            UiLocale::ZhCn => "权限不足",
            UiLocale::EnUs => "permission denied",
        };
        for msg in [
            format_backup_load_error(sample_err, loc),
            format_backup_refresh_error(sample_err, loc),
            format_backup_preview_error(sample_err, loc),
            format_backup_delete_error(sample_err, loc),
        ] {
            validate_single_language_copy(loc, &msg).unwrap();
        }
        match loc {
            UiLocale::ZhCn => {
                assert_eq!(
                    format_backup_delete_confirm_body("niri-config", "20261225-010203.bak", loc),
                    "确定删除本地历史备份 niri-config/20261225-010203.bak 吗？"
                );
                assert_eq!(
                    format_backup_preview_a11y("niri-config/20261225-010203.bak", loc),
                    "预览备份内容 niri-config/20261225-010203.bak"
                );
                assert_eq!(
                    format_backup_delete_a11y("niri-config/20261225-010203.bak", loc),
                    "删除备份 niri-config/20261225-010203.bak"
                );
            }
            UiLocale::EnUs => {
                assert_eq!(
                    format_backup_delete_confirm_body("niri-config", "20261225-010203.bak", loc),
                    "Delete local backup archive niri-config/20261225-010203.bak?"
                );
                assert_eq!(
                    format_backup_preview_a11y("niri-config/20261225-010203.bak", loc),
                    "Preview backup niri-config/20261225-010203.bak"
                );
                assert_eq!(
                    format_backup_delete_a11y("niri-config/20261225-010203.bak", loc),
                    "Delete backup niri-config/20261225-010203.bak"
                );
            }
        }
        for static_copy in [
            tr(loc, "单文件配置历史备份归档", "Config Backup History Archive"),
            tr(loc, "扫描中…", "Loading..."),
            tr(loc, "刷新备份", "Refresh"),
            tr(loc, "备份内容预览", "Backup Content Preview"),
            tr(loc, "收起预览", "Hide Preview"),
            tr(loc, "读取失败", "Load Failed"),
            tr(loc, "预览内容", "Preview"),
            tr(loc, "删除", "Delete"),
            tr(loc, "删除本地配置备份", "Delete Config Backup"),
            tr(loc, "确认删除", "Delete"),
            tr(loc, "收起列表", "Show Less"),
            tr(loc, "显示全部", "Show All"),
        ] {
            validate_single_language_copy(loc, static_copy).unwrap();
        }
    }
}

#[test]
fn format_backup_meta_handles_valid_and_overflow_timestamps() {
    let normal = format_backup_meta(1_700_000_000_000, 2048);
    assert!(normal.contains("·"));
    assert!(normal.ends_with("2KiB"));

    // u64::MAX / 1000 exceeds i64::MAX, so i64::try_from rejects it cleanly and falls back to the
    // compact byte size without wrapping or panicking.
    assert_eq!(format_backup_meta(u64::MAX, 512), "512B");
}
