//! Pure-Rust unit tests for Stage 3 D-Bus notification flood and synthetic SNI tray submodules.
//!
//! - **What this file owns**: Isolation gating (`resolve_dbus_address_from`), toxic payload UTF-8
//!   and markup invariants, `SyntheticSniItem` ARGB32 pixmap/status/activation/property matrices,
//!   `SyntheticDbusMenu` layout/event matrices, `SNI_SPECS` invariants, and IPC
//!   `NotificationFlood` batch verification against `MockShellHarness`.
//! - **Safety boundaries**: Never touches the host's live D-Bus session bus, zero `env::set_var`,
//!   zero hardcoded host paths, zero GTK/EGL display initialization.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use niridesk_ipc::WireCodec;
use zbus::{OwnedVariant, Variant};

use crate::mock_daemon::{FaultInjection, MockShellHarness};

use super::super::helpers::connect_client;
use super::super::types::{LatencyTracker, MonkeyConfig, MonkeyThresholds};
use super::notify_flood::{
    build_toxic_notification_body, flood_batch_count, resolve_dbus_address_from,
    run_ipc_notification_flood_batches,
};
use super::sni_churn::SNI_SPECS;
use super::sni_fakes::{SyntheticDbusMenu, SyntheticSniItem};

type DbusGateCase = (Option<&'static str>, Option<&'static str>, Option<&'static str>, Option<&'static str>);
type MenuLayoutCase = (i32, i32, &'static [&'static str]);
type MenuEventCase = (&'static str, usize);

/// Exact canonical 17 Unicode Bidi / invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 25 Unicode `White_Space` code points (control whitespace + non-control spaces).
const ALL_25_UNICODE_WHITESPACE: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

const fn control_65_count() -> usize {
    (0x1F_usize + 1) + 1 + (0x9F_usize - 0x80_usize + 1)
}

const fn is_strictly_sorted(chars: &[char]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if (chars[i - 1] as u32) >= (chars[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

const fn all_are_unicode_whitespace(chars: &[char]) -> bool {
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_whitespace() {
            return false;
        }
        i += 1;
    }
    true
}

const fn all_sni_colors_opaque() -> bool {
    let mut i = 0;
    while i < SNI_SPECS.len() {
        if SNI_SPECS[i].2[0] != 255 {
            return false;
        }
        i += 1;
    }
    true
}

fn all_65_control_chars() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

fn hostile_text() -> String {
    let mut s = String::new();
    s.extend(ALL_17_BIDI_CHARS);
    s.extend(all_65_control_chars());
    s.extend(ALL_25_UNICODE_WHITESPACE);
    s
}

fn is_bidi_or_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn make_test_config(socket_path: std::path::PathBuf, rounds: u32) -> MonkeyConfig {
    MonkeyConfig {
        socket_path,
        seed: 0x5E1A_2026_CAFE_BABE,
        rounds,
        warmup_ops: 0,
        jitter_max_ms: 0,
        reclaim_settle_ms: 0,
        dbus_address: None,
        wayland_input: false,
        report_path: None,
        thresholds: MonkeyThresholds::default(),
    }
}

#[test]
fn compile_time_invariants_hold() {
    const { assert!(SNI_SPECS.len() == 4) };
    const { assert!(all_sni_colors_opaque()) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(ALL_25_UNICODE_WHITESPACE.len() == 25) };
    const { assert!(control_65_count() == 65) };
    const { assert!(is_strictly_sorted(&ALL_17_BIDI_CHARS)) };
    const { assert!(is_strictly_sorted(&ALL_25_UNICODE_WHITESPACE)) };
    const { assert!(all_are_unicode_whitespace(&ALL_25_UNICODE_WHITESPACE)) };
    assert_eq!(all_65_control_chars().len(), 65);
    assert!(all_65_control_chars().into_iter().all(char::is_control));
}

#[test]
fn dbus_address_gate_refuses_live_bus_unless_isolated_or_explicit() {
    // Synthetic D-Bus address strings only; never connected or opened on the filesystem.
    const LIVE: &str = "unix:path=/var/run/user/9999/bus";
    const TMP: &str = "unix:path=/tmp/monkey-dbus.sock";
    const ND: &str = "unix:path=/var/run/user/9999/niridesk-probe.sock";

    let cases: &[DbusGateCase] = &[
        // All empty / absent.
        (None, None, None, None),
        (Some(""), Some(""), Some(""), None),
        // Live bus rejected across every non-"1" probe value.
        (None, None, Some(LIVE), None),
        (None, Some(""), Some(LIVE), None),
        (None, Some("0"), Some(LIVE), None),
        (None, Some("true"), Some(LIVE), None),
        (None, Some("yes"), Some(LIVE), None),
        (None, Some(" 1 "), Some(LIVE), None),
        (None, Some("1\n"), Some(LIVE), None),
        (None, Some("2"), Some(LIVE), None),
        // Whitespace-only explicit value ignored and falls through.
        (Some("   "), Some("0"), Some(LIVE), None),
        (Some("\t\r\n"), Some("0"), Some(LIVE), None),
        (Some("   "), Some("0"), Some(TMP), Some(TMP)),
        (Some("   "), Some("1"), Some(LIVE), Some(LIVE)),
        // Explicit non-empty overrides live bus and probe="0".
        (Some(TMP), None, Some(LIVE), Some(TMP)),
        (Some(TMP), Some("0"), Some(LIVE), Some(TMP)),
        // Explicit private probe requires a present session address.
        (None, Some("1"), Some(LIVE), Some(LIVE)),
        (None, Some("1"), None, None),
        // Isolated path heuristics.
        (None, None, Some(TMP), Some(TMP)),
        (None, None, Some(ND), Some(ND)),
        // Near-misses rejected.
        (None, None, Some("unix:path=/var/tmpbus/sock"), None),
        (None, None, Some("unix:path=/var/run/niridesk/bus"), None),
        (None, None, Some("unix:path=/tmp"), None),
    ];
    for &(explicit, probe, session, expected) in cases {
        assert_eq!(
            resolve_dbus_address_from(explicit, probe, session).as_deref(),
            expected,
            "gate mismatch for explicit={explicit:?} probe={probe:?} session={session:?}"
        );
    }

    // All 25 Unicode whitespace characters as sole `explicit` input are trimmed to empty.
    let all_ws: String = ALL_25_UNICODE_WHITESPACE.into_iter().collect();
    assert_eq!(resolve_dbus_address_from(Some(&all_ws), None, Some(LIVE)), None);

    // Strict isolation checks:
    // 1. When `private_probe == Some("1")`, empty/whitespace-only `session_addr` is rejected.
    assert_eq!(resolve_dbus_address_from(None, Some("1"), Some("")), None);
    assert_eq!(resolve_dbus_address_from(None, Some("1"), Some("   ")), None);
    assert_eq!(resolve_dbus_address_from(None, Some("1"), Some(&all_ws)), None);
    // 2. Strict `unix:path=` parsing rejects non-path substrings, control/Bidi chars, traversal,
    //    percent-encoding, multi-address chains, duplicate/mutually-exclusive keys, and empty
    //    `/tmp/` targets.
    for rejected in [
        "unix:path=/var/run/user/9999/bus,guid=niridesk-spoof",
        "\x00\u{202E}unix:path=/tmp/fake",
        "unix:path=/tmp/fake\u{202E}",
        "unix:path=/tmp/",
        "unix:path=/tmp/.",
        "unix:path=/tmp/../var/run/user/9999/bus",
        "unix:path=/var/run/user/9999/niridesk-evil/../bus",
        "unix:path=/tmp%2f..%2fvar/run/user/9999/bus",
        "unix:path=/var/run/user/9999/bus;unix:path=/tmp/fake",
        "unix:path=/tmp/a,path=/var/run/user/9999/bus",
        "unix:path=/tmp/a,abstract=/tmp/b",
        "unix:abstract=/tmp/monkey",
        "unix:tmpdir=/tmp",
        "unix:path=relative/tmp/sock",
        "tcp:host=127.0.0.1,port=1234",
        "unix:path=/tmp/sock,guid=",
        " unix:path=/tmp/sock",
    ] {
        assert_eq!(
            resolve_dbus_address_from(None, None, Some(rejected)),
            None,
            "expected strict rejection for {rejected:?}"
        );
    }
    // Valid isolated `unix:path=` with extra safe parameter (e.g. `guid=`) is accepted.
    let tmp_with_guid = "unix:path=/tmp/monkey-dbus.sock,guid=0123456789abcdef";
    assert_eq!(
        resolve_dbus_address_from(None, None, Some(tmp_with_guid)).as_deref(),
        Some(tmp_with_guid)
    );
    let nd_dir = "unix:path=/var/run/user/9999/niridesk-probe-123/bus";
    assert_eq!(
        resolve_dbus_address_from(None, None, Some(nd_dir)).as_deref(),
        Some(nd_dir)
    );
}

#[test]
fn toxic_notification_body_properties_and_utf8_integrity() {
    let body = build_toxic_notification_body();
    let body2 = build_toxic_notification_body();
    assert_eq!(body, body2, "payload builder must be deterministic");
    assert!(body.len() >= 10_400, "expected >= 10_400 bytes, got {}", body.len());
    assert!(body.len() < 11_000, "unexpected bloat: {} bytes", body.len());
    assert!(body.contains("<b>unclosed<&"));
    assert!(body.contains("<span foreground='bad'>"));
    assert!(body.contains("<script>x</script></i>"));
    assert!(body.contains("空间猫娘通知洪泛测试"));
    assert!(body.contains('\u{202E}')); // RLO bidi override
    assert!(body.contains('\u{200D}')); // ZWJ inside family emoji sequence
    assert!(body.contains("🧪"));
    assert!(!body.contains('\0'), "must not embed NUL bytes");

    let chunk_count = body.matches("<b>unclosed<&").count();
    assert!(chunk_count >= 50, "expected repeated toxic chunks, got {chunk_count}");
    assert_eq!(body.len() % chunk_count, 0, "body must be an exact multiple of chunk bytes");
}

#[test]
fn synthetic_sni_item_argb32_pixmaps_properties_and_activation_matrix() {
    let color = [255, 0x39, 0xC5, 0xBB];
    let item_0 = SyntheticSniItem::new(0, "Fcitx5", "", color);
    let item_2 = SyntheticSniItem::new(2, "Steam", "applications-games-symbolic", color);
    let item_max = SyntheticSniItem::new(usize::MAX, "Max", "icon-symbolic", [0, 0, 0, 0]);
    let hostile = hostile_text();
    let item_hostile = SyntheticSniItem::new(1, &hostile, &hostile, [255, 255, 255, 255]);

    assert_eq!(item_0.id(), "niridesk-monkey-sni-0");
    assert_eq!(item_0.title(), "Fcitx5");
    assert_eq!(item_0.status(), "Active");
    assert_eq!(item_2.id(), "niridesk-monkey-sni-2");
    assert_eq!(item_2.status(), "NeedsAttention");
    assert_eq!(item_max.id(), format!("niridesk-monkey-sni-{}", usize::MAX));
    assert_eq!(item_max.status(), "Active");
    assert_eq!(item_0.menu().as_str(), "/MenuBar");
    assert_eq!(item_hostile.title(), hostile);

    // Exhaustively check every pixel of both 24x24 and 16x16 ARGB32 pixmaps.
    for (item, expected_interior) in [(&item_0, color), (&item_max, [0, 0, 0, 0])] {
        let pixmaps = item.icon_pixmap();
        assert_eq!(pixmaps.len(), 2);
        for ((w, h, bytes), dim) in pixmaps.iter().zip([24_usize, 16_usize]) {
            assert_eq!((*w, *h), (dim as i32, dim as i32));
            assert_eq!(bytes.len(), dim * dim * 4);
            for y in 0..dim {
                for x in 0..dim {
                    let off = (y * dim + x) * 4;
                    let pixel = &bytes[off..off + 4];
                    let is_edge = x == 0 || y == 0 || x + 1 == dim || y + 1 == dim;
                    if is_edge {
                        assert_eq!(pixel, &[255, 255, 255, 255], "edge ({x},{y}) dim={dim}");
                    } else {
                        assert_eq!(pixel, &expected_interior, "interior ({x},{y}) dim={dim}");
                    }
                }
            }
        }
    }

    // Extreme coordinate activation counting across shared Arc handle.
    let shared = Arc::clone(&item_0.activations);
    item_0.activate(i32::MIN, i32::MAX);
    item_0.activate(0, 0);
    item_0.secondary_activate(-1, i32::MIN);
    item_0.secondary_activate(i32::MAX, 42);
    assert_eq!(shared.load(Ordering::SeqCst), 4);
}

#[test]
fn synthetic_dbus_menu_layout_props_and_event_matrix() {
    let clicks = Arc::new(AtomicUsize::new(0));
    let menu = SyntheticDbusMenu {
        title: "Tailscale".to_string(),
        clicks: Arc::clone(&clicks),
    };

    assert_eq!(menu.version(), 3);
    assert_eq!(menu.status(), "normal");
    for id in [i32::MIN, -1, 0, 1, i32::MAX] {
        assert!(!menu.about_to_show(id));
    }

    let layout_cases: &[MenuLayoutCase] = &[
        (0, -1, &[]),
        (7, 0, &["label"]),
        (i32::MIN, i32::MAX, &["label", "enabled", "visible"]),
        (i32::MAX, i32::MIN, &["type"]),
    ];
    for &(parent_id, depth, props_req) in layout_cases {
        let req_vec = props_req.iter().map(|s| (*s).to_string()).collect();
        let (rev, (echo_parent, root_props, leaves)) = menu.get_layout(parent_id, depth, req_vec);
        assert_eq!(rev, 1);
        assert_eq!(echo_parent, parent_id);
        assert!(root_props.is_empty());
        assert_eq!(leaves.len(), 3);

        // Leaf `id=12` (quit entry) derives its label from `self.title` rather than hardcoding.
        let leaf_ids: Vec<i32> = leaves
            .iter()
            .filter_map(|ov| match &**ov {
                Variant::Structure(st) => st.fields().first().and_then(|f| match f {
                    Variant::I32(id) => Some(*id),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(leaf_ids, vec![10, 11, 12]);
        let quit_dbg = format!("{:?}", leaves[2]);
        assert!(
            quit_dbg.contains("Quit Tailscale"),
            "expected dynamic quit label for self.title, got {quit_dbg}"
        );
        assert!(
            !quit_dbg.contains("Fcitx5"),
            "quit label must not hardcode Fcitx5, got {quit_dbg}"
        );
    }

    // Only exact ASCII "clicked" increments the click counter.
    let hostile = hostile_text();
    let dummy = OwnedVariant::try_from(Variant::Bool(false)).expect("bool variant");
    let event_cases: &[MenuEventCase] = &[
        ("", 0),
        ("hovered", 0),
        ("opened", 0),
        ("closed", 0),
        ("CLICKED", 0),
        (" clicked", 0),
        ("clicked ", 0),
        ("clicked\u{200B}", 0),
        ("clicked\0", 0),
        ("clicked", 1),
        ("clicked", 2),
    ];
    for &(ev, expected) in event_cases {
        menu.event(10, ev, dummy.clone(), 0);
        assert_eq!(clicks.load(Ordering::SeqCst), expected, "event={ev:?}");
    }
    menu.event(i32::MIN, &hostile, dummy.clone(), u32::MAX);
    menu.event(i32::MAX, "clicked", dummy, u32::MAX);
    assert_eq!(clicks.load(Ordering::SeqCst), 3);
}

#[test]
fn sni_specs_uniqueness_icon_coverage_and_hygiene() {
    assert_eq!(SNI_SPECS.len(), 4);
    assert_eq!(SNI_SPECS.iter().filter(|(_, icon, _)| icon.is_empty()).count(), 2);
    assert_eq!(SNI_SPECS.iter().filter(|(_, icon, _)| !icon.is_empty()).count(), 2);

    let mut titles = std::collections::HashSet::new();
    let mut colors = std::collections::HashSet::new();
    for (title, icon_name, argb) in SNI_SPECS {
        assert!(!title.is_empty() && title == title.trim());
        assert!(titles.insert(title), "duplicate SNI title: {title}");
        assert!(colors.insert(argb), "duplicate SNI color: {argb:?}");
        assert_eq!(argb[0], 255, "alpha must be opaque for {title}");
        for text in [title, icon_name] {
            assert!(
                !text
                    .chars()
                    .any(|ch| ch.is_control() || is_bidi_or_invisible(ch)),
                "control/bidi char in SNI spec {text:?}"
            );
        }
        if !icon_name.is_empty() {
            assert!(
                icon_name.ends_with("-symbolic"),
                "expected symbolic theme icon, got {icon_name:?}"
            );
        }
    }
}

#[tokio::test]
async fn ipc_notification_flood_batches_pass_against_mock_daemon() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    let cfg = make_test_config(harness.socket_path.clone(), 1);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect mock ipc");
    let mut latency = LatencyTracker::default();
    let mut failures = Vec::new();

    run_ipc_notification_flood_batches(&cfg, &mut client, &mut latency, &mut failures)
        .await
        .expect("flood batches ok");

    assert!(failures.is_empty(), "unexpected flood failures: {failures:?}");
    assert_eq!(latency.summarize().count, 8);
    // Mock daemon clamps urgency 255 down to 2 (critical).
    let state = harness.state.lock().await;
    assert!(state.notifications.values().all(|(_, _, u)| *u <= 2));
}

#[tokio::test]
async fn ipc_notification_flood_batches_handle_zero_and_multiple_rounds() {
    assert_eq!(flood_batch_count(0), 0);
    assert_eq!(flood_batch_count(2), 60);
    assert_eq!(flood_batch_count(u32::MAX), u32::MAX);
    for (rounds, expected_min_notifs) in [(0_u32, 0_usize), (2_u32, 60_usize)] {
        let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
        let cfg = make_test_config(harness.socket_path.clone(), rounds);
        let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
            .await
            .expect("connect mock ipc");
        let mut latency = LatencyTracker::default();
        let mut failures = Vec::new();

        run_ipc_notification_flood_batches(&cfg, &mut client, &mut latency, &mut failures)
            .await
            .expect("flood batches ok");

        assert!(failures.is_empty(), "rounds={rounds} failures={failures:?}");
        assert_eq!(latency.summarize().count, 8);
        let state = harness.state.lock().await;
        if rounds == 0 {
            assert!(state.notifications.is_empty());
        } else {
            assert!(state.notifications.len() >= expected_min_notifs);
            assert!(state.notifications.len() <= 200, "mock daemon caps ring at 200");
        }
    }
}

#[tokio::test]
async fn ipc_notification_flood_batches_record_warnings_and_not_ok_from_daemon() {
    let harness = MockShellHarness::spawn(false, FaultInjection::default()).await;
    {
        let mut state = harness.state.lock().await;
        state
            .warnings
            .push("Gtk-WARNING: synthetic markup parse error".to_string());
    }
    let cfg = make_test_config(harness.socket_path.clone(), 1);
    let mut client = connect_client(&cfg.socket_path, WireCodec::Bincode)
        .await
        .expect("connect mock ipc");
    let mut latency = LatencyTracker::default();
    let mut failures = Vec::new();

    run_ipc_notification_flood_batches(&cfg, &mut client, &mut latency, &mut failures)
        .await
        .expect("transport succeeds even when daemon reports warnings");

    assert_eq!(latency.summarize().count, 8);
    // Each of the 4 urgency batches records both `ok=false` and non-empty `warnings`.
    assert_eq!(failures.len(), 8, "unexpected failures: {failures:?}");
    assert!(failures.iter().any(|f| f.contains("urgency=0") && f.contains("ok=false")));
    assert!(
        failures
            .iter()
            .any(|f| f.contains("urgency=255") && f.contains("ok=false"))
    );
    assert!(
        failures
            .iter()
            .any(|f| f.contains("batch #3") && f.contains("markup/GTK warnings"))
    );
}
