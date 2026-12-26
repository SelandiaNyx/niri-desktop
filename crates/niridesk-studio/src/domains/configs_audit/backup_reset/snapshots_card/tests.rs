//! Unit tests for `backup_reset::snapshots_card`.

use std::path::{Path, PathBuf};

use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use super::helpers::{
    format_reload_warning_suffix, localize_snapshot_title, sanitize_snapshot_display,
    sanitize_snapshot_label, validate_and_delete_snapshot_dir,
};

const ALL_17_INVISIBLE_CHARS: &str = concat!(
    "\u{061C}",
    "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
    "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
    "\u{2060}",
    "\u{2066}\u{2067}\u{2068}\u{2069}",
    "\u{FEFF}",
);

#[test]
fn sanitize_snapshot_label_strips_bidi_controls_and_caps_length() {
    let raw = format!(
        "  Before\t\n{ALL_17_INVISIBLE_CHARS}monitor\x00\x07\x1b\x7f\u{0085}   \u{00A0}\u{3000}tuning  "
    );
    assert_eq!(
        sanitize_snapshot_label(&raw, UiLocale::EnUs),
        "Before monitor tuning"
    );

    let only_noise = format!(" \r\n\t{ALL_17_INVISIBLE_CHARS}\x00\x07\u{0085} ");
    assert_eq!(
        sanitize_snapshot_label(&only_noise, UiLocale::ZhCn),
        "手动创建快照"
    );
    assert_eq!(
        sanitize_snapshot_label(&only_noise, UiLocale::EnUs),
        "Manual Snapshot"
    );

    let long = "快".repeat(200);
    let capped = sanitize_snapshot_label(&long, UiLocale::ZhCn);
    assert_eq!(capped.chars().count(), 120);
}

#[test]
fn sanitize_snapshot_display_handles_invisible_chars_and_ellipsis() {
    let raw = format!("  foo\r\n{ALL_17_INVISIBLE_CHARS}bar\t\x1b\x7f\u{0085}  baz  ");
    assert_eq!(sanitize_snapshot_display(&raw, 64), "foo bar baz");
    assert_eq!(sanitize_snapshot_display(&raw, 0), "");
    assert_eq!(sanitize_snapshot_display("hello world", 7), "hello…");
    assert_eq!(sanitize_snapshot_display("hello\u{200B}", 5), "hello");
}

#[test]
fn localize_snapshot_title_sanitizes_hostile_disk_labels() {
    let make_meta = |label: String| ConfigSnapshotMeta {
        id: "manual-01".into(),
        label,
        created_at_ms: 1_700_000_000_000,
        file_count: 3,
        snapshot_dir: PathBuf::from("/nonexistent/snap"),
    };

    let hostile_en = make_meta(format!("  pre-edit{ALL_17_INVISIBLE_CHARS}\r\n\x07now  "));
    assert_eq!(
        localize_snapshot_title(&hostile_en, 0, UiLocale::EnUs),
        "pre-edit now"
    );
    assert_eq!(
        localize_snapshot_title(&hostile_en, 0, UiLocale::ZhCn),
        "配置恢复快照 #01"
    );

    let noise = make_meta(format!("{ALL_17_INVISIBLE_CHARS}\x00\x1b\n\t"));
    assert_eq!(
        localize_snapshot_title(&noise, 2, UiLocale::EnUs),
        "Recovery Snapshot #03"
    );
    assert_eq!(
        localize_snapshot_title(&noise, 2, UiLocale::ZhCn),
        "配置恢复快照 #03"
    );

    let oversized = make_meta("a".repeat(200));
    let titled = localize_snapshot_title(&oversized, 0, UiLocale::EnUs);
    assert_eq!(titled.chars().count(), 120);
    assert!(titled.ends_with('…'));
}

#[test]
fn format_reload_warning_suffix_sanitizes_and_handles_empty() {
    assert_eq!(format_reload_warning_suffix(None, UiLocale::ZhCn), "");
    assert_eq!(format_reload_warning_suffix(None, UiLocale::EnUs), "");

    let dirty = format!("line1\n{ALL_17_INVISIBLE_CHARS}\x1bline2\x07");
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::EnUs),
        " (but Niri reload failed: line1 line2)"
    );
    assert_eq!(
        format_reload_warning_suffix(Some(&dirty), UiLocale::ZhCn),
        "（但 Niri 重载失败：line1 line2）"
    );

    let noise = format!("{ALL_17_INVISIBLE_CHARS}\r\n\x00");
    assert_eq!(
        format_reload_warning_suffix(Some(&noise), UiLocale::EnUs),
        " (but Niri reload failed)"
    );
    assert_eq!(
        format_reload_warning_suffix(Some(&noise), UiLocale::ZhCn),
        "（但 Niri 重载失败）"
    );

    let huge = "e".repeat(400);
    let suffix = format_reload_warning_suffix(Some(&huge), UiLocale::EnUs);
    assert!(suffix.contains('…'));
    assert!(suffix.chars().count() < 280);
}

#[test]
fn delete_guard_rejects_bidi_and_invisible_snapshot_ids() {
    let dummy = Path::new("/nonexistent");
    for ch in ALL_17_INVISIBLE_CHARS.chars() {
        let bad_id = format!("manual{ch}01");
        assert!(validate_and_delete_snapshot_dir(dummy, &bad_id, dummy).is_err());
    }
    assert!(validate_and_delete_snapshot_dir(dummy, "manual\u{0085}01", dummy).is_err());
}
