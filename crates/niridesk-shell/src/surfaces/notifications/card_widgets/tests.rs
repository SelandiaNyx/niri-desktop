//! Unit tests for `notifications::card_widgets` text sanitization and icon path/name guards.

use super::sanitize_and_icon::sanitize_notification_text;
use crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name};

#[test]
fn sanitize_notification_text_strips_bidi_controls_and_caps_action_labels() {
    let dirty = "  Alert\u{202E}\u{0000}\n\tPopup\u{2066}   OK\u{061C}  ";
    assert_eq!(sanitize_notification_text(dirty, 32), "AlertPopup OK");

    let long_label: String = "X".repeat(120);
    assert_eq!(sanitize_notification_text(&long_label, 32).chars().count(), 32);
}

#[test]
fn notification_icon_path_validation_rejects_traversal_devices_and_oversized_names() {
    assert!(is_safe_absolute_icon_file("/dev/zero").is_none());
    assert!(is_safe_absolute_icon_file("/tmp/../etc/passwd.png").is_none());
    assert!(is_safe_absolute_icon_file("/tmp/script.sh").is_none());
    assert!(is_safe_absolute_icon_file("relative/icon.png").is_none());

    assert!(!is_safe_icon_lookup_name("../bad"));
    assert!(!is_safe_icon_lookup_name("foo/bar"));
    assert!(!is_safe_icon_lookup_name("icon\nname"));
    let huge = "a".repeat(256);
    assert!(!is_safe_icon_lookup_name(&huge));
    assert!(is_safe_icon_lookup_name("dialog-information-symbolic"));
}
