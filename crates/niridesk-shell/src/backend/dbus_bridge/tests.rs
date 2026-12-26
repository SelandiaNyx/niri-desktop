//! Unit tests for `backend::dbus_bridge` FIFO notification tracker and OSD text sanitization.

use super::net_bt_media::sanitize_osd_text;
use super::notif_relay::NotificationIdTracker;

#[test]
fn notification_id_tracker_uses_fifo_eviction_and_cleans_sync_tags_on_close() {
    let mut tracker = NotificationIdTracker::new(3, 2);

    let id1 = tracker.assign(0, Some("vol"));
    assert_eq!(id1, 1);
    assert_eq!(tracker.assign(0, Some("vol")), id1);

    let id2 = tracker.assign(0, Some("bright"));
    let id3 = tracker.assign(0, Some("net"));
    assert_eq!(tracker.active_len(), 3);
    assert_eq!(tracker.sync_tag_len(), 2);

    // Adding a 4th notification evicts only the oldest (id1), preserving id2 & id3.
    let id4 = tracker.assign(0, None);
    assert_eq!(tracker.active_len(), 3);
    assert!(!tracker.close(id1));
    assert!(tracker.close(id2));
    assert!(tracker.close(id3));
    assert_eq!(tracker.sync_tag_len(), 0);
    assert!(tracker.close(id4));
}

#[test]
fn sanitize_osd_text_strips_bidi_controls_and_caps_length() {
    let dirty = "  Track\u{202E}\u{0000}\n\tTitle\u{2066}   Live\u{061C}  ";
    assert_eq!(sanitize_osd_text(dirty, 96), "TrackTitle Live");

    let long: String = "x".repeat(120);
    assert_eq!(sanitize_osd_text(&long, 96).chars().count(), 96);
}

#[test]
fn notification_id_tracker_skips_active_replaces_id_on_allocation() {
    let mut tracker = NotificationIdTracker::new(4, 2);
    assert_eq!(tracker.assign(1, None), 1);
    assert_eq!(tracker.assign(2, None), 2);
    // Fresh allocation must skip active IDs 1 and 2 rather than colliding with them.
    assert_eq!(tracker.assign(0, None), 3);
    assert_eq!(tracker.active_len(), 3);
    assert!(tracker.close(1));
    assert!(tracker.close(2));
    assert!(tracker.close(3));
}
