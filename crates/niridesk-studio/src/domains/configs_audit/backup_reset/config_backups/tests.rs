//! Display-free unit tests for `configs_audit::backup_reset::config_backups`.
//!
//! - **Owns**: Pure-Rust edge-case tests for badge/footer/error/confirmation/a11y formatters,
//!   timestamp + compact byte-size formatting, single-language purity, and RAII-isolated
//!   containment checks over the `niridesk_sys` config-backup backend.
//! - **Invariants**: Zero hardcoded host paths, zero `env::set_var`, zero GTK display required.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    delete_stored_config_backup_in, list_all_config_backups_in, read_stored_config_backup_in,
};

use super::super::snapshots_card::{
    INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS,
};
use super::helpers::{
    format_backup_count_badge, format_backup_delete_a11y, format_backup_delete_confirm_body,
    format_backup_delete_error, format_backup_footer_note, format_backup_load_error,
    format_backup_meta, format_backup_preview_a11y, format_backup_preview_error,
    format_backup_refresh_error,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type ErrFormatter = fn(&str, UiLocale) -> String;
type A11yFormatter = fn(&str, UiLocale) -> String;
type BadgeCase = (usize, bool, UiLocale, &'static str);
type ByteFormatCase = (u64, &'static str);

const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory rooted under `std::env::temp_dir()`, removed on drop even on panic.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn invisible_bundle() -> String {
    ALL_17_INVISIBLE_CHARS.iter().copied().collect()
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or Bidi/invisible char in {text:?}"
    );
}

#[test]
fn config_backup_constants_satisfy_invariants() {
    const { assert!(INITIAL_BACKUP_CAP > 0) };
    const { assert!(MAX_FETCH_BACKUPS > INITIAL_BACKUP_CAP) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS >= 80) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS <= 512) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
}

#[test]
fn backup_badge_and_footer_notes_cover_boundaries_and_locale_purity() {
    let badge_cases: [BadgeCase; 8] = [
        (0, false, UiLocale::ZhCn, "0 份备份"),
        (0, true, UiLocale::ZhCn, "0 份备份以上"),
        (42, false, UiLocale::ZhCn, "42 份备份"),
        (42, true, UiLocale::ZhCn, "42 份备份以上"),
        (0, false, UiLocale::EnUs, "0 Backups"),
        (0, true, UiLocale::EnUs, "0+ Backups"),
        (42, false, UiLocale::EnUs, "42 Backups"),
        (42, true, UiLocale::EnUs, "42+ Backups"),
    ];
    for (count, capped, loc, expected) in badge_cases {
        let badge = format_backup_count_badge(count, capped, loc);
        assert_eq!(badge, expected);
        assert_no_control_or_bidi(&badge);
        validate_single_language_copy(loc, &badge).unwrap();
    }

    let counts = [
        0usize,
        1,
        INITIAL_BACKUP_CAP - 1,
        INITIAL_BACKUP_CAP,
        INITIAL_BACKUP_CAP + 1,
        MAX_FETCH_BACKUPS,
        usize::MAX,
    ];
    for loc in UiLocale::ALL {
        for count in counts {
            let count_str = count.to_string();
            for capped in [false, true] {
                let badge = format_backup_count_badge(count, capped, loc);
                assert!(badge.contains(&count_str));
                validate_single_language_copy(loc, &badge).unwrap();

                for expanded in [false, true] {
                    let note = format_backup_footer_note(count, expanded, capped, loc);
                    assert_no_control_or_bidi(&note);
                    validate_single_language_copy(loc, &note).unwrap();
                    assert!(note.contains(&count_str));
                    if !expanded {
                        assert!(note.contains(&INITIAL_BACKUP_CAP.to_string()));
                    }
                    if capped {
                        assert!(
                            note.contains("至少")
                                || note.contains("上限")
                                || note.contains('+')
                                || note.contains("cap")
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn backup_error_formatters_strip_bidi_controls_unicode_ws_and_cap_length() {
    let formatters: [ErrFormatter; 4] = [
        format_backup_load_error,
        format_backup_refresh_error,
        format_backup_preview_error,
        format_backup_delete_error,
    ];
    let invis = invisible_bundle();
    let hostile = format!(
        "  {invis}perm\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}denied\x00\x07\x1b\x7f!  "
    );
    let noise_only = format!(" \r\n\t{invis}\x00\x07\x1b\x7f\u{0085}\u{00A0}\u{3000} ");
    let overlong_ascii = "x".repeat(MAX_SNAPSHOT_ERROR_CHARS + 80);
    let overlong_cjk = "误".repeat(MAX_SNAPSHOT_ERROR_CHARS + 40);

    for loc in UiLocale::ALL {
        let sample_err = match loc {
            UiLocale::ZhCn => "权限不足",
            UiLocale::EnUs => "permission denied",
        };
        for fmt_fn in formatters {
            let clean = fmt_fn(sample_err, loc);
            assert_no_control_or_bidi(&clean);
            assert!(clean.contains(sample_err));
            validate_single_language_copy(loc, &clean).unwrap();

            let sanitized = fmt_fn(&hostile, loc);
            assert_no_control_or_bidi(&sanitized);
            assert!(sanitized.contains("perm denied!"));
            assert!(!sanitized.contains('\n'));
            assert!(!sanitized.contains('\r'));
            assert!(!sanitized.contains('\t'));

            let empty_msg = fmt_fn("", loc);
            let noise_msg = fmt_fn(&noise_only, loc);
            assert_eq!(empty_msg, noise_msg);
            assert!(
                !empty_msg.ends_with('：')
                    && !empty_msg.ends_with(": ")
                    && !empty_msg.ends_with(':'),
                "trailing colon leaked on empty/invisible error: {empty_msg:?}"
            );
            assert_no_control_or_bidi(&empty_msg);
            validate_single_language_copy(loc, &empty_msg).unwrap();

            let capped_ascii = fmt_fn(&overlong_ascii, loc);
            let capped_cjk = fmt_fn(&overlong_cjk, loc);
            assert!(capped_ascii.ends_with('…'));
            assert!(capped_cjk.ends_with('…'));
            assert_no_control_or_bidi(&capped_ascii);
            assert_no_control_or_bidi(&capped_cjk);
            // Prefix overhead stays short; body payload is bounded to MAX_SNAPSHOT_ERROR_CHARS.
            assert!(capped_ascii.chars().count() < MAX_SNAPSHOT_ERROR_CHARS + 48);
            assert!(capped_cjk.chars().count() < MAX_SNAPSHOT_ERROR_CHARS + 48);
            // Validate single-language purity using locale-matched overlong payloads.
            match loc {
                UiLocale::ZhCn => validate_single_language_copy(loc, &capped_cjk).unwrap(),
                UiLocale::EnUs => validate_single_language_copy(loc, &capped_ascii).unwrap(),
            }
        }
    }
}

#[test]
fn backup_confirm_and_a11y_formatters_sanitize_hostile_and_overlong_inputs() {
    let a11y_fns: [A11yFormatter; 2] = [format_backup_preview_a11y, format_backup_delete_a11y];
    let invis = invisible_bundle();
    let hostile_spec = format!(" {invis}niri\r\n\u{0085}cfg\x07\x1b ");
    let hostile_bak = format!(" {invis}170000\t\u{00A0}\u{3000}.bak\x7f ");
    let over_spec = "s".repeat(200);
    let over_bak = "份".repeat(200);
    let over_full = "项".repeat(260);

    for loc in UiLocale::ALL {
        let confirm = format_backup_delete_confirm_body("niri-config", "20261225-010203.bak", loc);
        let preview = format_backup_preview_a11y("niri-config/20261225-010203.bak", loc);
        let delete = format_backup_delete_a11y("niri-config/20261225-010203.bak", loc);
        match loc {
            UiLocale::ZhCn => {
                assert_eq!(confirm, "确定删除本地历史备份 niri-config/20261225-010203.bak 吗？");
                assert_eq!(preview, "预览备份内容 niri-config/20261225-010203.bak");
                assert_eq!(delete, "删除备份 niri-config/20261225-010203.bak");
            }
            UiLocale::EnUs => {
                assert_eq!(
                    confirm,
                    "Delete local backup archive niri-config/20261225-010203.bak?"
                );
                assert_eq!(preview, "Preview backup niri-config/20261225-010203.bak");
                assert_eq!(delete, "Delete backup niri-config/20261225-010203.bak");
            }
        }
        for s in [&confirm, &preview, &delete] {
            assert_no_control_or_bidi(s);
            if loc == UiLocale::EnUs {
                validate_single_language_copy(loc, s).unwrap();
            }
        }

        let dirty_confirm = format_backup_delete_confirm_body(&hostile_spec, &hostile_bak, loc);
        assert_no_control_or_bidi(&dirty_confirm);
        assert!(dirty_confirm.contains("niri cfg/170000 .bak"));

        let capped_confirm = format_backup_delete_confirm_body(&over_spec, &over_bak, loc);
        assert_no_control_or_bidi(&capped_confirm);
        // Both spec_id and backup_id are capped at 128 chars with trailing ellipsis.
        assert_eq!(capped_confirm.matches('…').count(), 2);
        assert!(capped_confirm.chars().count() < 128 * 2 + 40);

        let empty_confirm = format_backup_delete_confirm_body(&invis, "\x00\x07\u{0085}", loc);
        assert_no_control_or_bidi(&empty_confirm);
        assert!(empty_confirm.contains('/'));
        validate_single_language_copy(loc, &empty_confirm).unwrap();

        for a11y_fn in a11y_fns {
            let dirty = a11y_fn(&format!("{hostile_spec}/{hostile_bak}"), loc);
            assert_no_control_or_bidi(&dirty);
            // Sanitizing the combined label preserves the collapsed spaces around `/`.
            assert!(dirty.contains("niri cfg / 170000 .bak"));

            let capped = a11y_fn(&over_full, loc);
            assert_no_control_or_bidi(&capped);
            assert!(capped.ends_with('…'));
            assert!(capped.chars().count() <= 160 + 24);
            match loc {
                UiLocale::ZhCn => validate_single_language_copy(loc, &capped).unwrap(),
                UiLocale::EnUs => {
                    let en_capped = a11y_fn(&"x".repeat(260), loc);
                    assert!(en_capped.ends_with('…'));
                    validate_single_language_copy(loc, &en_capped).unwrap();
                }
            }
        }
    }
}

#[test]
fn backup_static_ui_copy_passes_single_language_audit() {
    for loc in UiLocale::ALL {
        for static_copy in [
            tr(loc, "单文件配置历史备份归档", "Config Backup History Archive"),
            tr(
                loc,
                "集中浏览编辑器保存、内核调优、模块策略与 pacnew 处理前自动留存的历史备份，支持内容预览与按需清理。",
                "Browse local .bak backups created before config edits, kernel tuning, module updates, and .pacnew resolutions.",
            ),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "扫描中…", "Loading..."),
            tr(loc, "刷新备份", "Refresh"),
            tr(
                loc,
                "正在读取本地配置备份目录…",
                "Loading local configuration backup archive...",
            ),
            tr(
                loc,
                "已刷新本地配置备份历史列表。",
                "Refreshed config backup archive.",
            ),
            tr(
                loc,
                "当前暂无单文件配置备份记录，修改配置或处理 pacnew 后将自动留存于此。",
                "No single-file config backups recorded yet; edits and .pacnew actions archive here automatically.",
            ),
            tr(loc, "备份内容预览", "Backup Content Preview"),
            tr(loc, "收起预览", "Hide Preview"),
            tr(loc, "读取失败", "Load Failed"),
            tr(loc, "预览内容", "Preview"),
            tr(loc, "删除", "Delete"),
            tr(loc, "删除本地配置备份", "Delete Config Backup"),
            tr(loc, "确认删除", "Delete"),
            tr(
                loc,
                "已清理所选配置备份。",
                "Deleted selected config backup.",
            ),
            tr(loc, "收起列表", "Show Less"),
            tr(loc, "显示全部", "Show All"),
        ] {
            assert_no_control_or_bidi(static_copy);
            validate_single_language_copy(loc, static_copy).unwrap();
        }
    }
}

#[test]
fn format_backup_meta_handles_unit_boundaries_and_timestamp_overflows() {
    let normal = format_backup_meta(1_700_000_000_000, 2048);
    assert!(normal.contains(" · "));
    assert!(normal.ends_with("2KiB"));
    assert_no_control_or_bidi(&normal);
    for loc in UiLocale::ALL {
        validate_single_language_copy(loc, &normal).unwrap();
    }

    // Epoch and sub-second values truncate to 0 seconds without underflow or panic.
    let epoch = format_backup_meta(0, 0);
    let sub_sec = format_backup_meta(999, 0);
    assert_eq!(epoch, sub_sec);
    assert!(epoch.contains(" · "));
    assert!(epoch.ends_with("0B"));

    // Timestamps that fail `i64::try_from` or overflow `glib::DateTime` fall back to size alone.
    for bad_ts in [u64::MAX, u64::MAX - 1, (i64::MAX as u64).saturating_mul(1000)] {
        let fallback = format_backup_meta(bad_ts, 512);
        assert_eq!(fallback, "512B");
    }

    let size_cases: [ByteFormatCase; 7] = [
        (0, "0B"),
        (1, "1B"),
        (1023, "1023B"),
        (1024, "1KiB"),
        (1023 * 1024 + 511, "1023KiB"),
        (1023 * 1024 + 512, "1.0MiB"),
        (1024 * 1024, "1.0MiB"),
    ];
    for (bytes, expected) in size_cases {
        let formatted = format_backup_meta(u64::MAX, bytes);
        assert_eq!(formatted, expected);
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, &formatted).unwrap();
        }
    }

    let max_size = format_backup_meta(u64::MAX, u64::MAX);
    assert!(!max_size.is_empty());
    assert!(max_size.ends_with("TiB"));
    assert_no_control_or_bidi(&max_size);
}

#[test]
fn sys_backup_archive_rejects_symlinks_traversal_and_non_bak_files() {
    let tmp = TempDir::new("config-backups-sec");
    let root = tmp.path().join("config-backups");
    let outside = tmp.path().join("outside");
    let spec_dir = root.join("niri-config");
    let nested_dir = spec_dir.join("sub");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let valid_bak = spec_dir.join("1700000000000.bak");
    fs::write(&valid_bak, "layout { gaps 8 }\n").unwrap();
    let nested_bak = nested_dir.join("1700000000001.bak");
    fs::write(&nested_bak, "nested").unwrap();
    let non_bak = spec_dir.join("1700000000002.conf");
    fs::write(&non_bak, "not-a-bak").unwrap();

    let outside_secret = outside.join("secret.bak");
    fs::write(&outside_secret, "DO_NOT_DELETE").unwrap();
    let sym_bak = spec_dir.join("1700000000003.bak");
    symlink(&outside_secret, &sym_bak).unwrap();
    let sym_spec_dir = root.join("evil-spec");
    symlink(&outside, &sym_spec_dir).unwrap();

    // Limit 0 returns empty cleanly; listing ignores symlinks, nested subdirs, and non-.bak files.
    assert!(list_all_config_backups_in(&root, 0).is_empty());
    let listed = list_all_config_backups_in(&root, 10);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].spec_id, "niri-config");
    assert_eq!(listed[0].backup_id, "1700000000000.bak");
    assert_eq!(listed[0].created_at_ms, 1_700_000_000_000);

    // Formatters handle real `StoredConfigBackupItem` records cleanly in both locales.
    let meta_txt = format_backup_meta(listed[0].created_at_ms, listed[0].byte_len);
    let full_label = format!("{}/{}", listed[0].spec_id, listed[0].backup_id);
    for loc in UiLocale::ALL {
        let preview_a11y = format_backup_preview_a11y(&full_label, loc);
        let delete_a11y = format_backup_delete_a11y(&full_label, loc);
        let confirm_body =
            format_backup_delete_confirm_body(&listed[0].spec_id, &listed[0].backup_id, loc);
        assert_no_control_or_bidi(&meta_txt);
        assert_no_control_or_bidi(&preview_a11y);
        assert_no_control_or_bidi(&delete_a11y);
        assert_no_control_or_bidi(&confirm_body);
        assert!(preview_a11y.contains(&full_label));
        assert!(delete_a11y.contains(&full_label));
        assert!(confirm_body.contains(&full_label));
        validate_single_language_copy(loc, &meta_txt).unwrap();
        if loc == UiLocale::EnUs {
            validate_single_language_copy(loc, &preview_a11y).unwrap();
            validate_single_language_copy(loc, &delete_a11y).unwrap();
            validate_single_language_copy(loc, &confirm_body).unwrap();
        }
    }

    let traversal = spec_dir.join("../outside/secret.bak");
    let trailing_slash = PathBuf::from(format!("{}/", valid_bak.display()));
    let nul_path = PathBuf::from(format!("{}/bad\0.bak", spec_dir.display()));
    let relative = PathBuf::from("niri-config/1700000000000.bak");
    let sym_dir_file = sym_spec_dir.join("secret.bak");

    for bad in [
        relative.as_path(),
        traversal.as_path(),
        trailing_slash.as_path(),
        nul_path.as_path(),
        non_bak.as_path(),
        nested_bak.as_path(),
        sym_bak.as_path(),
        sym_dir_file.as_path(),
        outside_secret.as_path(),
    ] {
        assert!(
            read_stored_config_backup_in(&root, bad).is_err(),
            "expected read rejection for {bad:?}"
        );
        assert!(
            delete_stored_config_backup_in(&root, bad).is_err(),
            "expected delete rejection for {bad:?}"
        );
    }

    assert_eq!(
        fs::read_to_string(&outside_secret).unwrap(),
        "DO_NOT_DELETE"
    );
    assert_eq!(
        read_stored_config_backup_in(&root, &valid_bak).unwrap(),
        "layout { gaps 8 }\n"
    );
    delete_stored_config_backup_in(&root, &valid_bak).unwrap();
    assert!(read_stored_config_backup_in(&root, &valid_bak).is_err());
    assert!(delete_stored_config_backup_in(&root, &valid_bak).is_err());
}
