//! Unit tests for `backup_reset::snapshots_card`.

use niridesk_ipc::UiLocale;

use super::helpers::sanitize_snapshot_label;

#[test]
fn sanitize_snapshot_label_strips_bidi_controls_and_caps_length() {
    let raw = "  Before\t\n\u{202E}monitor\x07   tuning\u{2066}  ";
    assert_eq!(
        sanitize_snapshot_label(raw, UiLocale::EnUs),
        "Before monitor tuning"
    );

    assert_eq!(
        sanitize_snapshot_label(" \u{202E}\n\t ", UiLocale::ZhCn),
        "手动创建快照"
    );
    assert_eq!(
        sanitize_snapshot_label(" \u{202E}\n\t ", UiLocale::EnUs),
        "Manual Snapshot"
    );

    let long = "快".repeat(200);
    let capped = sanitize_snapshot_label(&long, UiLocale::ZhCn);
    assert_eq!(capped.chars().count(), 120);
}
