//! Unit tests for `backend::dbus_bridge` FIFO notification tracker, relay worker, OSD text
//! sanitization, and client-absent `DbusBridge` degradation.
//!
//! ## Coverage
//! - Bounded FIFO eviction, `sync_tag` reuse/eviction/compaction, `replaces_id` collision
//!   avoidance, zero-capacity clamping, idempotent closes, and invariant stress tests.
//! - `spawn_notification_relay` command routing, timed-out `Notify`/`Close` skipping, closed
//!   `ui_tx`, and clean shutdown.
//! - Whitespace-first collapsing (`\r`, `\n`, `\t`, `\x0B`, `\x0C`, `\u{0085}`, and all 18
//!   non-control Unicode whitespace chars before `is_control()`), stripping of all 17 Bidi/invisible
//!   format chars and remaining C0/DEL/C1 controls, RTL/ZWJ/combining behavior, overflow-safe caps,
//!   and zero-ellipsis truncation.
//! - Graceful no-op / empty-event degradation when every `DbusBridge` client is `None`.

use tokio::sync::{mpsc, oneshot, watch};

use super::DbusBridge;
use super::net_bt_media::sanitize_osd_text;
use super::notif_relay::{
    MAX_ACTIVE_NOTIFICATION_IDS, MAX_SYNC_TAG_ENTRIES, NotificationIdTracker,
    spawn_notification_relay,
};
use crate::notifications_dbus::{DbusNotificationCommand, IncomingDbusNotification};
use crate::state::UiEvent;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalars (excluding ASCII `' '`).
const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn sample_notification(
    replaces_id: u32,
    sync_tag: Option<&str>,
) -> Box<IncomingDbusNotification> {
    Box::new(IncomingDbusNotification {
        app_name: "TestApp".to_string(),
        replaces_id,
        sync_tag: sync_tag.map(str::to_string),
        app_icon: String::new(),
        summary: "Hello".to_string(),
        body: "World".to_string(),
        category: String::new(),
        desktop_entry: String::new(),
        urgency: 1,
        actions: Vec::new(),
        expire_timeout_ms: 5000,
    })
}

fn empty_bridge() -> (DbusBridge, mpsc::UnboundedReceiver<UiEvent>) {
    let (ui_tx, ui_rx) = mpsc::unbounded_channel();
    let (latest_bt_tx, latest_bt_rx) = watch::channel(None);
    let bridge = DbusBridge {
        dbus_notif_conn: None,
        sni_conn: None,
        nm_client: None,
        bluez_client: None,
        latest_bt_tx,
        latest_bt_rx,
        logind_mgr: None,
        logind_inhibit_guard: None,
        polkit_reg: None,
        mpris_client: None,
        ephemeral: true,
        ui_tx,
    };
    (bridge, ui_rx)
}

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
    assert_eq!(sanitize_osd_text(dirty, 96), "Track Title Live");

    let long: String = "x".repeat(120);
    let capped = sanitize_osd_text(&long, 96);
    assert_eq!(capped.chars().count(), 96);
    assert!(!capped.contains('…'));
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

#[test]
fn notification_id_tracker_clamps_zero_capacities_to_one() {
    let mut tracker = NotificationIdTracker::new(0, 0);
    let id1 = tracker.assign(0, Some("a"));
    assert_eq!(id1, 1);
    assert_eq!(tracker.active_len(), 1);
    assert_eq!(tracker.sync_tag_len(), 1);

    let id2 = tracker.assign(0, Some("b"));
    assert_eq!(id2, 2);
    assert_eq!(tracker.active_len(), 1);
    assert_eq!(tracker.sync_tag_len(), 1);
    assert!(!tracker.close(id1));
    assert!(tracker.close(id2));
    assert_eq!(tracker.active_len(), 0);
    assert_eq!(tracker.sync_tag_len(), 0);
}

#[test]
fn notification_id_tracker_replaces_id_keeps_fifo_order_and_preserves_sync_tags() {
    let mut tracker = NotificationIdTracker::new(2, 2);
    let id1 = tracker.assign(0, Some("vol"));
    let id2 = tracker.assign(0, None);
    assert_eq!(id1, 1);
    assert_eq!(id2, 2);

    // Re-inserting an active ID via `replaces_id` must not duplicate it or move it behind `id2`.
    assert_eq!(tracker.assign(id1, Some("vol")), id1);
    assert_eq!(tracker.active_len(), 2);
    assert_eq!(tracker.sync_tag_len(), 1);

    let id3 = tracker.assign(0, None);
    assert_eq!(id3, 3);
    assert_eq!(tracker.active_len(), 2);
    assert_eq!(tracker.sync_tag_len(), 0);
    assert!(!tracker.close(id1));
    assert!(tracker.close(id2));
    assert!(tracker.close(id3));

    // Explicit `replaces_id` must not overwrite an existing `sync_tag` mapping.
    let mut tagged = NotificationIdTracker::new(4, 2);
    let orig = tagged.assign(0, Some("vol"));
    assert_eq!(tagged.assign(42, Some("vol")), 42);
    assert_eq!(tagged.sync_tag_len(), 1);
    assert_eq!(tagged.assign(0, Some("vol")), orig);
    assert_eq!(tagged.active_len(), 2);
}

#[test]
fn notification_id_tracker_close_is_idempotent_and_frees_sync_tag_for_reuse() {
    let mut tracker = NotificationIdTracker::new(4, 2);
    assert!(!tracker.close(0));
    let id1 = tracker.assign(0, Some("vol"));
    assert_eq!(tracker.assign(0, Some("vol")), id1);

    assert!(!tracker.close(999));
    assert!(tracker.close(id1));
    assert!(!tracker.close(id1));
    assert_eq!(tracker.active_len(), 0);
    assert_eq!(tracker.sync_tag_len(), 0);

    // Reuse after close allocates a new ID rather than reviving the closed one.
    let id2 = tracker.assign(0, Some("vol"));
    assert_eq!(id2, 2);
    assert_eq!(tracker.active_len(), 1);
    assert_eq!(tracker.sync_tag_len(), 1);
}

#[test]
fn notification_id_tracker_ignores_zero_close_and_tracks_empty_sync_tag() {
    let mut tracker = NotificationIdTracker::new(1, 1);
    assert!(!tracker.close(0));
    let id1 = tracker.assign(0, Some(""));
    assert_eq!(id1, 1);
    assert_eq!(tracker.assign(0, Some("")), id1);
    assert_eq!(tracker.active_len(), 1);
    assert_eq!(tracker.sync_tag_len(), 1);

    // Fresh allocation with max_active == 1 skips active ID 1, allocates 2, and evicts 1.
    let id2 = tracker.assign(0, None);
    assert_eq!(id2, 2);
    assert!(!tracker.close(id1));
    assert_eq!(tracker.sync_tag_len(), 0);
    assert!(tracker.close(id2));
}

#[test]
fn notification_id_tracker_repeated_sync_tag_keeps_fifo_position() {
    let mut tracker = NotificationIdTracker::new(2, 2);
    let id1 = tracker.assign(0, Some("a"));
    let id2 = tracker.assign(0, Some("b"));
    assert_eq!((id1, id2), (1, 2));

    // Refreshing "a" reuses id1 without moving it behind id2 in eviction order.
    assert_eq!(tracker.assign(0, Some("a")), id1);
    let id3 = tracker.assign(0, Some("c"));
    assert_eq!(id3, 3);
    assert!(!tracker.close(id1));
    assert!(tracker.close(id2));
    assert!(tracker.close(id3));
}

#[test]
fn notification_id_tracker_sync_tag_eviction_leaves_active_id_alive() {
    let mut tracker = NotificationIdTracker::new(4, 2);
    let id1 = tracker.assign(0, Some("t1"));
    let id2 = tracker.assign(0, Some("t2"));
    let id3 = tracker.assign(0, Some("t3"));
    assert_eq!((id1, id2, id3), (1, 2, 3));
    assert_eq!(tracker.active_len(), 3);
    assert_eq!(tracker.sync_tag_len(), 2);

    // "t1" was evicted from `sync_tag_ids` when "t3" arrived, so reusing "t1" allocates id4
    // and evicts "t2" while keeping id1 and id2 active in the active-ID set.
    let id4 = tracker.assign(0, Some("t1"));
    assert_eq!(id4, 4);
    assert_eq!(tracker.active_len(), 4);
    assert_eq!(tracker.sync_tag_len(), 2);

    assert!(tracker.close(id1));
    assert!(tracker.close(id2));
    assert_eq!(tracker.sync_tag_len(), 2);
    assert!(tracker.close(id3));
    assert_eq!(tracker.sync_tag_len(), 1);
    assert!(tracker.close(id4));
    assert_eq!(tracker.active_len(), 0);
    assert_eq!(tracker.sync_tag_len(), 0);
}

#[test]
fn notification_id_tracker_active_eviction_compacts_sync_tag_order() {
    let mut tracker = NotificationIdTracker::new(2, 3);
    let id1 = tracker.assign(0, Some("a"));
    let id2 = tracker.assign(0, Some("b"));
    let id3 = tracker.assign(0, Some("c"));
    assert_eq!((id1, id2, id3), (1, 2, 3));
    // Evicting id1 must also purge sync tag "a" from both the map and FIFO order deque.
    assert_eq!(tracker.active_len(), 2);
    assert_eq!(tracker.sync_tag_len(), 2);

    let id4 = tracker.assign(0, Some("a"));
    assert_eq!(id4, 4);
    assert_eq!(tracker.active_len(), 2);
    assert_eq!(tracker.sync_tag_len(), 2);
    assert!(!tracker.close(id1));
    assert!(!tracker.close(id2));
    assert!(tracker.close(id3));
    assert_eq!(tracker.sync_tag_len(), 1);
    assert!(tracker.close(id4));
    assert_eq!(tracker.active_len(), 0);
    assert_eq!(tracker.sync_tag_len(), 0);
}

#[test]
fn notification_id_tracker_handles_u32_max_replaces_id_and_full_window_collision() {
    let mut tracker = NotificationIdTracker::new(4, 2);
    assert_eq!(tracker.assign(u32::MAX, Some("max")), u32::MAX);
    assert_eq!(tracker.sync_tag_len(), 0);
    assert_eq!(tracker.assign(1, None), 1);
    assert_eq!(tracker.assign(2, None), 2);
    assert_eq!(tracker.assign(0, None), 3);
    assert_eq!(tracker.active_len(), 4);
    assert!(tracker.close(u32::MAX));
    assert!(tracker.close(1));
    assert!(tracker.close(2));
    assert!(tracker.close(3));

    // When `active_ids` occupies 1..=max_active, bounded probing must find `max_active + 1`.
    let mut full = NotificationIdTracker::new(3, 2);
    assert_eq!(full.assign(1, None), 1);
    assert_eq!(full.assign(2, None), 2);
    assert_eq!(full.assign(3, None), 3);
    assert_eq!(full.assign(0, None), 4);
    assert_eq!(full.active_len(), 3);
    assert!(!full.close(1));
    assert!(full.close(2));
    assert!(full.close(3));
    assert!(full.close(4));
}

#[test]
fn notification_id_tracker_enforces_default_capacity_constants() {
    let mut tracker =
        NotificationIdTracker::new(MAX_ACTIVE_NOTIFICATION_IDS, MAX_SYNC_TAG_ENTRIES);
    let total = MAX_ACTIVE_NOTIFICATION_IDS + 5;
    let tagged_total = MAX_SYNC_TAG_ENTRIES + 5;

    for i in 0..total {
        let tag = (i < tagged_total).then(|| format!("tag-{i}"));
        let id = tracker.assign(0, tag.as_deref());
        assert_eq!(id, (i + 1) as u32);
    }
    assert_eq!(tracker.active_len(), MAX_ACTIVE_NOTIFICATION_IDS);
    assert_eq!(tracker.sync_tag_len(), MAX_SYNC_TAG_ENTRIES);

    for evicted in 1..=5_u32 {
        assert!(!tracker.close(evicted));
    }
    assert!(tracker.close(6));
    assert_eq!(tracker.active_len(), MAX_ACTIVE_NOTIFICATION_IDS - 1);
    assert_eq!(tracker.sync_tag_len(), MAX_SYNC_TAG_ENTRIES - 1);
}

#[test]
fn notification_id_tracker_stress_preserves_capacity_invariants() {
    for (max_active, max_sync_tags) in [(5, 12), (12, 5)] {
        let mut tracker = NotificationIdTracker::new(max_active, max_sync_tags);
        for step in 0_u32..300 {
            let replaces_id = if step % 17 == 0 {
                u32::MAX.wrapping_sub(step % 3)
            } else {
                0
            };
            let tag = (step % 3 != 0).then(|| format!("k{}", step % 9));
            let id = tracker.assign(replaces_id, tag.as_deref());
            assert_ne!(id, 0);
            if step % 5 == 0 {
                let _ = tracker.close(id);
            }
            assert!(tracker.active_len() <= max_active);
            assert!(tracker.sync_tag_len() <= max_sync_tags);
            assert!(tracker.sync_tag_len() <= tracker.active_len());
        }
    }
}

#[tokio::test]
async fn notification_relay_assigns_reuses_closes_and_skips_timed_out_notify() {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
    let handle = spawn_notification_relay(cmd_rx, ui_tx);

    // Timed-out Notify (dropped reply_tx) is skipped without consuming ID 1 or emitting UiEvent.
    let (dead_tx, dead_rx) = oneshot::channel();
    drop(dead_rx);
    cmd_tx
        .send(DbusNotificationCommand::Notify {
            payload: sample_notification(0, Some("ghost")),
            reply_tx: dead_tx,
        })
        .unwrap();

    let (tx1, rx1) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Notify {
            payload: sample_notification(0, Some("vol")),
            reply_tx: tx1,
        })
        .unwrap();
    assert_eq!(rx1.await.unwrap(), 1);
    assert!(matches!(
        ui_rx.recv().await,
        Some(UiEvent::DbusNotificationArrived { assigned_id: 1, .. })
    ));

    // Reuse same sync_tag.
    let (tx2, rx2) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Notify {
            payload: sample_notification(0, Some("vol")),
            reply_tx: tx2,
        })
        .unwrap();
    assert_eq!(rx2.await.unwrap(), 1);
    assert!(matches!(
        ui_rx.recv().await,
        Some(UiEvent::DbusNotificationArrived { assigned_id: 1, .. })
    ));

    // Explicit replaces_id.
    let (tx3, rx3) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Notify {
            payload: sample_notification(42, None),
            reply_tx: tx3,
        })
        .unwrap();
    assert_eq!(rx3.await.unwrap(), 42);
    assert!(matches!(
        ui_rx.recv().await,
        Some(UiEvent::DbusNotificationArrived {
            assigned_id: 42,
            ..
        })
    ));

    // Close unknown returns false and emits nothing; close active returns true and emits close.
    let (c0_tx, c0_rx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 999,
            reply_tx: c0_tx,
        })
        .unwrap();
    assert!(!c0_rx.await.unwrap());

    let (c1_tx, c1_rx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 1,
            reply_tx: c1_tx,
        })
        .unwrap();
    assert!(c1_rx.await.unwrap());
    assert!(matches!(
        ui_rx.recv().await,
        Some(UiEvent::DbusNotificationCloseRequested(1))
    ));

    // Second close on same ID is idempotent false.
    let (c2_tx, c2_rx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 1,
            reply_tx: c2_tx,
        })
        .unwrap();
    assert!(!c2_rx.await.unwrap());

    // Timed-out `Close` (dropped reply_tx) is skipped, matching `Notify`, so active ID 42 remains
    // open until a live close request arrives.
    let (dead_close_tx, dead_close_rx) = oneshot::channel();
    drop(dead_close_rx);
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 42,
            reply_tx: dead_close_tx,
        })
        .unwrap();
    let (c42_tx, c42_rx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 42,
            reply_tx: c42_tx,
        })
        .unwrap();
    assert!(c42_rx.await.unwrap());
    assert!(matches!(
        ui_rx.recv().await,
        Some(UiEvent::DbusNotificationCloseRequested(42))
    ));

    drop(cmd_tx);
    handle.await.unwrap();
    assert!(ui_rx.try_recv().is_err());
}

#[tokio::test]
async fn notification_relay_survives_dropped_ui_receiver() {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel();
    drop(ui_rx);
    let handle = spawn_notification_relay(cmd_rx, ui_tx);

    let (tx, rx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Notify {
            payload: sample_notification(0, None),
            reply_tx: tx,
        })
        .unwrap();
    assert_eq!(rx.await.unwrap(), 1);

    let (ctx, crx) = oneshot::channel();
    cmd_tx
        .send(DbusNotificationCommand::Close {
            id: 1,
            reply_tx: ctx,
        })
        .unwrap();
    assert!(crx.await.unwrap());

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn dbus_bridge_degrades_gracefully_with_all_clients_absent() {
    let (mut bridge, mut ui_rx) = empty_bridge();
    assert!(bridge.logind_cloned().is_none());
    assert!(bridge.latest_bt_rx().borrow().is_none());

    bridge.refresh_network();
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(UiEvent::NetworkUpdated {
            status: None,
            access_points,
            cache: crate::state::WifiCache::Unavailable,
            scan: None,
        }) if access_points.is_empty()
    ));

    bridge.request_wifi_scan(1);
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(UiEvent::NetworkUpdated {
            status: None,
            access_points,
            cache: crate::state::WifiCache::Unavailable,
            scan: Some(false),
        }) if access_points.is_empty()
    ));

    bridge.set_bluetooth_powered(true).await;
    assert!(matches!(
        ui_rx.try_recv(),
        Ok(UiEvent::BluetoothUpdated(_))
    ));

    bridge.refresh_bluetooth().await;
    bridge
        .set_bluetooth_device_connected("/org/bluez/hci0/dev_AA_BB_CC", true)
        .await;
    bridge.set_idle_inhibit_guard(true).await;
    bridge.set_idle_inhibit_guard(false).await;
    bridge.media_control(niridesk_ipc::MediaCommand::PlayPause).await;
    bridge.refresh_mpris().await;
    assert!(ui_rx.try_recv().is_err());

    bridge.shutdown_drop();
    bridge.shutdown_drop();
}

#[test]
fn sanitize_osd_text_handles_empty_zero_cap_and_invisible_only() {
    assert_eq!(sanitize_osd_text("", 96), "");
    assert_eq!(sanitize_osd_text("   \u{00A0}\u{2003}\u{3000}  ", 96), "");
    assert_eq!(sanitize_osd_text("\u{202E}\u{2066}\u{0000}\n\t\r\x1b", 96), "");
    assert_eq!(sanitize_osd_text("Track Title", 0), "");
    assert_eq!(sanitize_osd_text("   Track", 0), "");
}

#[test]
fn sanitize_osd_text_strips_all_17_bidi_and_65_c0_c1_controls() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_osd_text(&wrapped, 16), "ab", "wrap {ch:?}");
        let alone = ch.to_string();
        assert_eq!(sanitize_osd_text(&alone, 16), "", "alone {ch:?}");
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let sample = format!("a{ch}b");
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(sanitize_osd_text(&sample, 16), expected, "control {ch:?}");
    }
    assert_eq!(seen, 65);

    assert_eq!(sanitize_osd_text("a\x0Bb\x0Cc\u{0085}d\0e", 32), "a b c de");
    assert_eq!(sanitize_osd_text("\t\n\ra\r\n\tb\tc\r\u{00A0}d\n", 32), "a b c d");
    assert_eq!(sanitize_osd_text("a\u{202E}\n\t\x00b", 32), "a b");
}

#[test]
fn sanitize_osd_text_collapses_all_18_non_control_unicode_whitespace() {
    for ws in NON_CONTROL_UNICODE_WS {
        let sample = format!("{ws}a{ws}{ws}b{ws}");
        assert_eq!(sanitize_osd_text(&sample, 32), "a b", "ws {ws:?}");
        assert_eq!(sanitize_osd_text(&ws.to_string(), 32), "", "ws alone {ws:?}");
    }
    assert_eq!(
        sanitize_osd_text("\u{00A0}a\u{2003}b\u{2028}c\u{2029}d\u{3000}", 32),
        "a b c d"
    );
}

#[test]
fn sanitize_osd_text_caps_unicode_scalars_overflow_and_trims_trailing_space() {
    assert_eq!(sanitize_osd_text("你好世界", 2), "你好");
    assert_eq!(sanitize_osd_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_osd_text("🦀é你a", 3), "🦀é你");
    assert_eq!(sanitize_osd_text("🦀", 1), "🦀");
    assert_eq!(sanitize_osd_text("\u{202E}\x00🦀", 1), "🦀");

    // Multi-byte UTF-8 and pending collapsed space boundary behavior (no ellipsis).
    assert_eq!(sanitize_osd_text("🦀é 你好", 4), "🦀é 你");
    assert_eq!(sanitize_osd_text("🦀é 你好", 3), "🦀é");
    assert_eq!(sanitize_osd_text("a\r\nb", 2), "a");
    assert_eq!(sanitize_osd_text("a\r\nb", 3), "a b");
    assert_eq!(sanitize_osd_text("ab cd", 3), "ab");
    assert_eq!(sanitize_osd_text("ab cd", 4), "ab c");
    assert_eq!(sanitize_osd_text("a ", 1), "a");
    assert_eq!(sanitize_osd_text("a  ", 2), "a");
    assert_eq!(sanitize_osd_text("a \u{202E} ", 5), "a");
    assert_eq!(sanitize_osd_text("a \u{202E} b", 10), "a b");
    assert_eq!(sanitize_osd_text("a\t \r\n b", 10), "a b");
    assert_eq!(sanitize_osd_text("  a  ", 10), "a");

    // Saturating capacity math: `max_chars * 4` would overflow without `saturating_mul`.
    assert_eq!(sanitize_osd_text("a b", usize::MAX / 4 + 1), "a b");
    assert_eq!(sanitize_osd_text("a b", usize::MAX), "a b");

    // RTL letters survive while Bidi override and ZWJ (`U+200D`) are stripped.
    assert_eq!(sanitize_osd_text("\u{202E}שלום\u{202C}", 16), "שלום");
    assert_eq!(sanitize_osd_text("👩\u{200D}💻", 16), "👩💻");

    let dirty = "  \u{202E}Now\tPlaying:\u{2066} 你好🦀  Live\x07  ";
    let once = sanitize_osd_text(dirty, 16);
    assert!(once.chars().count() <= 16);
    assert!(!once.ends_with(' '));
    assert_eq!(sanitize_osd_text(&once, 16), once);
}
