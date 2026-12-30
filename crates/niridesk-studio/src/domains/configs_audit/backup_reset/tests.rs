//! Unit tests for `configs_audit::backup_reset` covering portable bundle copy, snapshot title
//! localization and display sanitization. The backend owns archive safety tests.
//!
//! - **Owns**: Deterministic, display-free pure-Rust edge-case tests without hardcoded host paths,
//!   `env::set_var`, or a live GTK display.
//! - **Does NOT own**: Live GTK file dialogs or `niridesk-sys` archive I/O tests.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigSnapshotMeta, PortableFileCategory};

use super::portable_bundle::{format_bundle_category_badge, format_bundle_preview_summary};
use super::snapshots_card::{
    INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS, MAX_SNAPSHOT_ERROR_CHARS, localize_snapshot_title,
    sanitize_snapshot_display,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type CategoryBadgeCase = (Option<PortableFileCategory>, &'static str, &'static str);
type ByteUnitCase = (u64, &'static str);

const ALL_17_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_snapshot_meta(label: String) -> ConfigSnapshotMeta {
    ConfigSnapshotMeta {
        id: "manual-01".to_string(),
        label,
        created_at_ms: 1_700_000_000_000,
        file_count: 4,
        snapshot_dir: PathBuf::from("recovery-snapshots/manual-01"),
    }
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control/bidi char in {text:?}"
    );
}

#[test]
fn backup_reset_constants_satisfy_bounds() {
    const { assert!(INITIAL_BACKUP_CAP > 0) };
    const { assert!(MAX_FETCH_BACKUPS >= INITIAL_BACKUP_CAP) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS >= 80) };
    const { assert!(MAX_SNAPSHOT_ERROR_CHARS <= 512) };
    const { assert!(ALL_17_INVISIBLE_CHARS.len() == 17) };
}

#[test]
fn portable_bundle_ui_copy_passes_strict_single_language_audit() {
    let category_cases: [CategoryBadgeCase; 4] = [
        (
            Some(PortableFileCategory::NiriConfig),
            "Niri 配置",
            "Niri KDL",
        ),
        (
            Some(PortableFileCategory::DesktopConfig),
            "桌面偏好",
            "Desktop Config",
        ),
        (
            Some(PortableFileCategory::NiriDeskState),
            "系统状态",
            "Studio State",
        ),
        (None, "清单文件", "Manifest"),
    ];

    for loc in UiLocale::ALL {
        for (cat, zh_expected, en_expected) in category_cases {
            let badge = format_bundle_category_badge(cat, loc);
            assert_eq!(
                badge,
                if loc.is_zh() {
                    zh_expected
                } else {
                    en_expected
                }
            );
            validate_single_language_copy(loc, badge).unwrap();
            assert_no_control_or_bidi(badge);
        }
        for has_kdl in [true, false] {
            let summary = format_bundle_preview_summary(12, 48_120, has_kdl, loc);
            validate_single_language_copy(loc, &summary).unwrap();
            assert_no_control_or_bidi(&summary);
            assert_eq!(summary.contains("KDL"), has_kdl);
        }
        for static_copy in [
            tr(loc, "跨机迁移设置", "Portable settings"),
            tr(loc, "预览导出", "Review export"),
            tr(loc, "选择迁移包", "Open bundle"),
            tr(loc, "查看可撤销项", "Review undo"),
        ] {
            validate_single_language_copy(loc, static_copy).unwrap();
            assert_no_control_or_bidi(static_copy);
        }
    }
}

#[test]
fn portable_bundle_preview_summary_handles_edge_counts_and_byte_boundaries() {
    let byte_cases: [ByteUnitCase; 6] = [
        (0, "0B"),
        (1_023, "1023B"),
        (1_024, "1KiB"),
        (1_024 * 1_024 - 1, "1.0MiB"),
        (1_024 * 1_024 * 1_024, "1.00GiB"),
        (u64::MAX, "16777216.00TiB"),
    ];

    for loc in UiLocale::ALL {
        for count in [0_usize, 1, 9_999] {
            for (bytes, expected_token) in byte_cases {
                for has_kdl in [false, true] {
                    let msg = format_bundle_preview_summary(count, bytes, has_kdl, loc);
                    validate_single_language_copy(loc, &msg).unwrap();
                    assert_no_control_or_bidi(&msg);
                    assert!(msg.contains(&count.to_string()), "missing count in {msg:?}");
                    assert!(
                        msg.contains(expected_token),
                        "expected {expected_token:?} in {msg:?}"
                    );
                    assert_eq!(msg.contains("KDL"), has_kdl, "has_kdl mismatch in {msg:?}");
                }
            }
        }
    }
}

#[test]
fn localize_snapshot_title_handles_indices_locales_bidi_and_truncation() {
    let zh_meta = make_snapshot_meta("多屏高刷调优前".to_string());
    assert_eq!(
        localize_snapshot_title(&zh_meta, 0, UiLocale::ZhCn),
        "多屏高刷调优前"
    );
    assert_eq!(
        localize_snapshot_title(&zh_meta, 0, UiLocale::EnUs),
        "Recovery Snapshot #01"
    );

    let en_meta = make_snapshot_meta("Before monitor tuning".to_string());
    assert_eq!(
        localize_snapshot_title(&en_meta, 8, UiLocale::EnUs),
        "Before monitor tuning"
    );
    assert_eq!(
        localize_snapshot_title(&en_meta, 8, UiLocale::ZhCn),
        "配置恢复快照 #09"
    );

    // Noise-only label falls back with zero-padded 2-digit numbers up to 99, then natural width.
    let noise_str: String = ALL_17_INVISIBLE_CHARS.iter().collect();
    let noise = make_snapshot_meta(format!(" \r\n\t{noise_str}\x00\x1b "));
    assert_eq!(
        localize_snapshot_title(&noise, 9, UiLocale::EnUs),
        "Recovery Snapshot #10"
    );
    assert_eq!(
        localize_snapshot_title(&noise, 99, UiLocale::ZhCn),
        "配置恢复快照 #100"
    );
    assert_eq!(
        localize_snapshot_title(&noise, usize::MAX, UiLocale::EnUs),
        format!("Recovery Snapshot #{}", usize::MAX)
    );
    assert_eq!(
        localize_snapshot_title(&noise, usize::MAX, UiLocale::ZhCn),
        format!("配置恢复快照 #{}", usize::MAX)
    );

    // Overlong label caps at 120 Unicode scalars with trailing ellipsis.
    let over_zh = make_snapshot_meta("快照".repeat(90));
    let titled_zh = localize_snapshot_title(&over_zh, 0, UiLocale::ZhCn);
    assert_eq!(titled_zh.chars().count(), 120);
    assert!(titled_zh.ends_with('…'));
    validate_single_language_copy(UiLocale::ZhCn, &titled_zh).unwrap();
}

#[test]
fn display_sanitizer_handles_boundaries() {
    assert_eq!(sanitize_snapshot_display("abc", 0), "");
    assert_eq!(sanitize_snapshot_display("ab", 1), "…");
    assert_eq!(sanitize_snapshot_display("a", 1), "a");
    assert_eq!(sanitize_snapshot_display("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_snapshot_display("alpha\u{200B} ", 5), "alpha");
}
