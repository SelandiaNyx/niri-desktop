//! Focused unit tests for Stage 3 D-Bus notification flood and synthetic SNI tray submodules.
//!
//! Covers pure isolation gating (`resolve_dbus_address_from`), toxic payload properties,
//! `SyntheticSniItem` ARGB32 pixmaps/status/activation counters, `SyntheticDbusMenu` layout
//! construction without panics, `SNI_SPECS` invariants, and IPC `NotificationFlood` batches
//! against `MockShellHarness` (never touches the host's live D-Bus session bus).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use niridesk_ipc::WireCodec;
use zbus::{OwnedVariant, Variant};

use crate::mock_daemon::{FaultInjection, MockShellHarness};

use super::super::helpers::connect_client;
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyThresholds};
use super::notify_flood::{
    build_toxic_notification_body, resolve_dbus_address_from, run_ipc_notification_flood_batches,
};
use super::sni_churn::SNI_SPECS;
use super::sni_fakes::{SyntheticDbusMenu, SyntheticSniItem};

#[test]
fn dbus_address_gate_refuses_live_bus_unless_isolated_or_explicit() {
    let live_bus = "unix:path=/run/user/1000/bus";
    let tmp_bus = "unix:path=/tmp/monkey-dbus.sock";
    let nd_bus = "unix:path=/run/user/1000/niridesk-probe.sock";

    assert_eq!(resolve_dbus_address_from(None, None, Some(live_bus)), None);
    assert_eq!(
        resolve_dbus_address_from(Some("   "), Some("0"), Some(live_bus)),
        None
    );
    assert_eq!(
        resolve_dbus_address_from(Some(tmp_bus), None, Some(live_bus)),
        Some(tmp_bus.to_string())
    );
    assert_eq!(
        resolve_dbus_address_from(None, Some("1"), Some(live_bus)),
        Some(live_bus.to_string())
    );
    assert_eq!(
        resolve_dbus_address_from(None, Some("1"), None),
        None
    );
    assert_eq!(
        resolve_dbus_address_from(None, None, Some(tmp_bus)),
        Some(tmp_bus.to_string())
    );
    assert_eq!(
        resolve_dbus_address_from(None, None, Some(nd_bus)),
        Some(nd_bus.to_string())
    );
}

#[test]
fn toxic_notification_body_exceeds_10kb_with_markup_and_bidi_chars() {
    let body = build_toxic_notification_body();
    assert!(body.len() >= 10_400, "expected >= 10_400 bytes, got {}", body.len());
    assert!(body.contains("<b>unclosed<&"));
    assert!(body.contains('\u{202e}'));
    assert!(body.contains("🧪"));
}

#[test]
fn synthetic_sni_item_builds_argb32_pixmaps_status_and_tracks_activations() {
    let color = [255, 0x39, 0xC5, 0xBB];
    let item_active = SyntheticSniItem::new(0, "Fcitx5", "", color);
    let item_attention = SyntheticSniItem::new(2, "Steam", "applications-games-symbolic", color);

    assert_eq!(item_active.id(), "niridesk-monkey-sni-0");
    assert_eq!(item_active.title(), "Fcitx5");
    assert_eq!(item_active.status(), "Active");
    assert_eq!(item_attention.status(), "NeedsAttention");
    assert_eq!(item_active.menu().as_str(), "/MenuBar");

    let pixmaps = item_active.icon_pixmap();
    assert_eq!(pixmaps.len(), 2);
    assert_eq!((pixmaps[0].0, pixmaps[0].1, pixmaps[0].2.len()), (24, 24, 24 * 24 * 4));
    assert_eq!((pixmaps[1].0, pixmaps[1].1, pixmaps[1].2.len()), (16, 16, 16 * 16 * 4));
    assert_eq!(&pixmaps[0].2[0..4], &[255, 255, 255, 255]);
    assert_eq!(&pixmaps[0].2[(24 + 1) * 4..(24 + 2) * 4], &color);

    item_active.activate(10, 12);
    item_active.secondary_activate(10, 12);
    assert_eq!(item_active.activations.load(Ordering::SeqCst), 2);
}

#[test]
fn synthetic_dbus_menu_returns_three_leaves_and_counts_only_clicks() {
    let clicks = Arc::new(AtomicUsize::new(0));
    let menu = SyntheticDbusMenu {
        title: "Tailscale".to_string(),
        clicks: Arc::clone(&clicks),
    };

    assert_eq!(menu.version(), 3);
    assert_eq!(menu.status(), "normal");
    assert!(!menu.about_to_show(0));

    let (rev, (parent_id, props, leaves)) = menu.get_layout(7, -1, Vec::new());
    assert_eq!(rev, 1);
    assert_eq!(parent_id, 7);
    assert!(props.is_empty());
    assert_eq!(leaves.len(), 3);

    let dummy = OwnedVariant::try_from(Variant::Bool(false)).unwrap();
    menu.event(10, "hovered", dummy.clone(), 1);
    assert_eq!(clicks.load(Ordering::SeqCst), 0);
    menu.event(10, "clicked", dummy, 2);
    assert_eq!(clicks.load(Ordering::SeqCst), 1);
}

#[test]
fn sni_specs_cover_two_pixmap_only_and_two_themed_icons() {
    assert_eq!(SNI_SPECS.len(), 4);
    assert_eq!(SNI_SPECS.iter().filter(|(_, icon, _)| icon.is_empty()).count(), 2);
    assert_eq!(SNI_SPECS.iter().filter(|(_, icon, _)| !icon.is_empty()).count(), 2);
}

#[tokio::test]
async fn ipc_notification_flood_batches_pass_against_mock_daemon() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let cfg = MonkeyConfig {
        socket_path: harness.socket_path.clone(),
        seed: 0x5E1A_2026_CAFE_BABE,
        rounds: 1,
        warmup_ops: 0,
        jitter_max_ms: 0,
        reclaim_settle_ms: 0,
        dbus_address: None,
        wayland_input: false,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    };
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .unwrap();
    let mut latency = LatencyTracker::default();
    let mut failures = Vec::new();

    run_ipc_notification_flood_batches(&cfg, &mut client, &mut latency, &mut failures)
        .await
        .unwrap();

    assert!(failures.is_empty(), "unexpected flood failures: {failures:?}");
    assert_eq!(latency.summarize().count, 8);
}
