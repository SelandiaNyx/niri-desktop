//! Unit tests for `wireless_battery::copy_helpers` severity classification, single-language copy
//! purity, summary badge precedence, and raw metadata formatting invariants.
//!
//! - **Covers**: Exhaustive `0..=255` battery percentage thresholds, all `WirelessBatterySource` /
//!   `WirelessChargingState` / `WirelessDeviceKind` / BlueZ / udev copy variants, `icon_name()`
//!   safety, all `summary_badge_copy` precedence branches and large-count formatting,
//!   `format_device_raw_meta` combination matrix, canonical 17 Bidi/invisible format chars,
//!   all 65 C0/DEL/C1 controls, and all 18 non-control Unicode whitespace scalars.
//! - **Environment invariant**: 100% pure Rust — zero GTK display init, zero `env::set_var`,
//!   zero disk/network I/O, and zero hardcoded host paths.

use std::collections::HashSet;

use super::copy_helpers::*;
use crate::domains::BadgeKind;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{
    UnreportedWirelessPeripheral, WirelessBatteryDevice, WirelessBatterySnapshot,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalars (excluding C0/C1 whitespace controls).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ALL_SOURCES: [WirelessBatterySource; 4] = [
    WirelessBatterySource::UPower,
    WirelessBatterySource::BluezBattery1,
    WirelessBatterySource::RazerHidraw,
    WirelessBatterySource::SysfsPowerSupply,
];

const ALL_STATES: [WirelessChargingState; 5] = [
    WirelessChargingState::Unknown,
    WirelessChargingState::Charging,
    WirelessChargingState::Discharging,
    WirelessChargingState::Full,
    WirelessChargingState::NotCharging,
];

const ALL_KINDS: [WirelessDeviceKind; 10] = [
    WirelessDeviceKind::Mouse,
    WirelessDeviceKind::Keyboard,
    WirelessDeviceKind::Headset,
    WirelessDeviceKind::Gamepad,
    WirelessDeviceKind::Phone,
    WirelessDeviceKind::Tablet,
    WirelessDeviceKind::Speaker,
    WirelessDeviceKind::Wearable,
    WirelessDeviceKind::LaptopBattery,
    WirelessDeviceKind::Other,
];

const fn is_strictly_sorted(chars: &[char]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if chars[i - 1] as u32 >= chars[i] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_clean_ui_copy(loc: UiLocale, text: &str, ctx: &str) {
    assert!(!text.is_empty(), "{ctx} empty for {loc:?}");
    assert_eq!(text.trim(), text, "{ctx} untrimmed for {loc:?}: {text:?}");
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "{ctx} leaked control or Bidi char for {loc:?}: {text:?}"
    );
    assert!(
        !text.contains("/home/"),
        "{ctx} leaked hardcoded home path for {loc:?}: {text:?}"
    );
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "{ctx} failed single-language purity for {loc:?}: {text:?}"
    );
}

fn sample_device(
    id: &str,
    percent: Option<u8>,
    needs_udev_permission: bool,
) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: id.into(),
        name: "Wireless Mouse".into(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::UPower,
        percent,
        charging_state: WirelessChargingState::Discharging,
        level: None,
        needs_udev_permission,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    }
}

fn sample_unreported(idx: usize) -> UnreportedWirelessPeripheral {
    UnreportedWirelessPeripheral {
        name: format!("Dongle {idx}"),
        vid_pid: "2dc8:6012".into(),
        kind: WirelessDeviceKind::Keyboard,
        transport_hint: "2.4GHz USB".into(),
    }
}

#[test]
fn unicode_tables_and_battery_percent_thresholds_exhaustive() {
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(is_strictly_sorted(&CANONICAL_17_BIDI)) };
    const { assert!(NON_CONTROL_UNICODE_WS_18.len() == 18) };
    const { assert!(is_strictly_sorted(&NON_CONTROL_UNICODE_WS_18)) };

    for ch in CANONICAL_17_BIDI {
        assert!(
            is_bidi_or_invisible_format(ch),
            "missing Bidi U+{:04X}",
            ch as u32
        );
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            ws.is_whitespace(),
            "expected whitespace U+{:04X}",
            ws as u32
        );
        assert!(!ws.is_control(), "expected non-control U+{:04X}", ws as u32);
        assert!(
            !is_bidi_or_invisible_format(ws),
            "unexpected Bidi U+{:04X}",
            ws as u32
        );
    }

    // Explicit boundary pins plus exhaustive sweep across all 256 u8 values.
    assert_eq!(battery_percent_badge_kind(0), BadgeKind::Err);
    assert_eq!(battery_percent_badge_kind(10), BadgeKind::Err);
    assert_eq!(battery_percent_badge_kind(11), BadgeKind::Warn);
    assert_eq!(battery_percent_badge_kind(25), BadgeKind::Warn);
    assert_eq!(battery_percent_badge_kind(26), BadgeKind::Ok);
    assert_eq!(battery_percent_badge_kind(100), BadgeKind::Ok);
    // NOTE: doc comment specifies `0..=100`, yet out-of-range telemetry (`101..=u8::MAX`)
    // classifies as `BadgeKind::Ok` (no clamping or warning for bogus >100% reports).
    assert_eq!(battery_percent_badge_kind(101), BadgeKind::Ok);
    assert_eq!(battery_percent_badge_kind(u8::MAX), BadgeKind::Ok);

    for pct in 0..=u8::MAX {
        let expected = match pct {
            0..=10 => BadgeKind::Err,
            11..=25 => BadgeKind::Warn,
            26..=u8::MAX => BadgeKind::Ok,
        };
        assert_eq!(battery_percent_badge_kind(pct), expected, "pct={pct}");
    }
}

#[test]
fn labels_status_copy_and_icons_pass_purity_distinctness_and_determinism() {
    for loc in UiLocale::ALL {
        let mut src_seen = HashSet::new();
        for src in ALL_SOURCES {
            let lbl = battery_source_label(src, loc);
            assert_clean_ui_copy(loc, lbl, &format!("source:{src:?}"));
            assert_eq!(battery_source_label(src, loc), lbl);
            assert!(
                src_seen.insert(lbl),
                "duplicate source label {lbl:?} ({loc:?})"
            );
        }

        let mut state_seen = HashSet::new();
        for st in ALL_STATES {
            let lbl = charging_state_label(st, loc);
            assert_clean_ui_copy(loc, lbl, &format!("state:{st:?}"));
            assert_eq!(charging_state_label(st, loc), lbl);
            assert!(
                state_seen.insert(lbl),
                "duplicate state label {lbl:?} ({loc:?})"
            );
        }

        let mut kind_seen = HashSet::new();
        for kind in ALL_KINDS {
            let lbl = device_kind_fallback_name(kind, loc);
            assert_clean_ui_copy(loc, lbl, &format!("kind:{kind:?}"));
            assert_eq!(device_kind_fallback_name(kind, loc), lbl);
            assert!(
                kind_seen.insert(lbl),
                "duplicate kind label {lbl:?} ({loc:?})"
            );

            let icon = kind.icon_name();
            assert!(
                !icon.is_empty() && icon.ends_with("-symbolic"),
                "bad icon {icon:?}"
            );
            assert!(
                icon.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                "non-kebab icon {icon:?}"
            );
        }

        assert_clean_ui_copy(loc, unreported_caption_copy(loc), "unreported_caption");
    }

    // Verify EN vs ZH localization actually differs for translated helpers.
    assert_ne!(
        battery_source_label(WirelessBatterySource::SysfsPowerSupply, UiLocale::ZhCn),
        battery_source_label(WirelessBatterySource::SysfsPowerSupply, UiLocale::EnUs)
    );
    for st in ALL_STATES {
        assert_ne!(
            charging_state_label(st, UiLocale::ZhCn),
            charging_state_label(st, UiLocale::EnUs)
        );
    }
    for kind in ALL_KINDS {
        assert_ne!(
            device_kind_fallback_name(kind, UiLocale::ZhCn),
            device_kind_fallback_name(kind, UiLocale::EnUs)
        );
    }
    assert_ne!(
        unreported_caption_copy(UiLocale::ZhCn),
        unreported_caption_copy(UiLocale::EnUs)
    );
}

#[test]
fn summary_badge_copy_precedence_counts_and_consistency_edges() {
    // 1. Empty snapshot.
    let empty = WirelessBatterySnapshot::default();
    assert_eq!(
        summary_badge_copy(&empty, UiLocale::ZhCn),
        (BadgeKind::Neutral, "暂无电量数据".to_string())
    );
    assert_eq!(
        summary_badge_copy(&empty, UiLocale::EnUs),
        (BadgeKind::Neutral, "No readings".to_string())
    );

    // 2. Unreported 2.4GHz peripherals only (1, 3, and large count).
    for count in [1_usize, 3, 250] {
        let snap = WirelessBatterySnapshot {
            unreported_peripherals: (0..count).map(sample_unreported).collect(),
            ..Default::default()
        };
        let (zh_k, zh_t) = summary_badge_copy(&snap, UiLocale::ZhCn);
        let (en_k, en_t) = summary_badge_copy(&snap, UiLocale::EnUs);
        assert_eq!((zh_k, en_k), (BadgeKind::Neutral, BadgeKind::Neutral));
        assert_eq!(zh_t, format!("{count} 个 USB 设备"));
        assert_eq!(en_t, format!("{count} USB devices"));
        assert_clean_ui_copy(UiLocale::ZhCn, &zh_t, "unreported_summary");
        assert_clean_ui_copy(UiLocale::EnUs, &en_t, "unreported_summary");
    }

    // 3. Devices present, none need permission, zero readable -> Neutral.
    let pending_snap = WirelessBatterySnapshot {
        devices: vec![
            sample_device("p1", None, false),
            sample_device("p2", None, false),
        ],
        unreported_peripherals: vec![sample_unreported(0)],
        ..Default::default()
    };
    assert_eq!(
        summary_badge_copy(&pending_snap, UiLocale::ZhCn),
        (BadgeKind::Neutral, "0 / 2 台已读取".to_string())
    );
    assert_eq!(
        summary_badge_copy(&pending_snap, UiLocale::EnUs),
        (BadgeKind::Neutral, "0 / 2 Readable".to_string())
    );

    // 4. Partial and full readable (including >100% still counted as readable).
    let partial_snap = WirelessBatterySnapshot {
        devices: vec![
            sample_device("r1", Some(75), false),
            sample_device("r2", None, false),
            sample_device("r3", Some(105), false),
        ],
        ..Default::default()
    };
    assert_eq!(
        summary_badge_copy(&partial_snap, UiLocale::ZhCn),
        (BadgeKind::Ok, "2 / 3 台已读取".to_string())
    );
    assert_eq!(
        summary_badge_copy(&partial_snap, UiLocale::EnUs),
        (BadgeKind::Ok, "2 / 3 Readable".to_string())
    );

    // 5. Permission needed dominates readable devices and unreported peripherals.
    let perm_snap = WirelessBatterySnapshot {
        devices: vec![
            sample_device("ok-1", Some(80), false),
            sample_device("perm-1", None, true),
            // NOTE: When a record has BOTH `percent: Some(_)` and `needs_udev_permission: true`,
            // `summary_badge_copy` counts it as needing permission (`Warn`), whereas
            // `snapshot_render.rs` checks `percent.is_some()` first and draws a battery bar.
            sample_device("both-1", Some(45), true),
        ],
        unreported_peripherals: vec![sample_unreported(1)],
        ..Default::default()
    };
    let (zh_k, zh_t) = summary_badge_copy(&perm_snap, UiLocale::ZhCn);
    let (en_k, en_t) = summary_badge_copy(&perm_snap, UiLocale::EnUs);
    assert_eq!((zh_k, en_k), (BadgeKind::Warn, BadgeKind::Warn));
    assert_eq!(zh_t, "3 台外设 · 2 项待授权");
    assert_eq!(en_t, "3 Devices · 2 Need Access");
    assert_clean_ui_copy(UiLocale::ZhCn, &zh_t, "perm_summary");
    assert_clean_ui_copy(UiLocale::EnUs, &en_t, "perm_summary");

    // 6. Large device slice (1000 devices) stays bounded and clean.
    let large_snap = WirelessBatterySnapshot {
        devices: (0..1000)
            .map(|i| sample_device(&format!("d-{i}"), Some(50), false))
            .collect(),
        ..Default::default()
    };
    assert_eq!(
        summary_badge_copy(&large_snap, UiLocale::EnUs),
        (BadgeKind::Ok, "1000 / 1000 Readable".to_string())
    );
    assert_eq!(
        summary_badge_copy(&large_snap, UiLocale::ZhCn),
        (BadgeKind::Ok, "1000 / 1000 台已读取".to_string())
    );
}

#[test]
fn format_device_raw_meta_matrix_and_whitespace_trimming() {
    let cases = [
        (None, None, None, None),
        (Some("1532:00c5"), None, None, Some("1532:00c5")),
        (
            None,
            Some("AA:BB:CC:DD:EE:FF"),
            None,
            Some("AA:BB:CC:DD:EE:FF"),
        ),
        (None, None, Some("/dev/hidraw7"), Some("/dev/hidraw7")),
        (
            Some("1532:00c5"),
            Some("AA:BB:CC:DD:EE:FF"),
            None,
            Some("1532:00c5 · AA:BB:CC:DD:EE:FF"),
        ),
        (
            Some("1532:00c5"),
            None,
            Some("/dev/hidraw7"),
            Some("1532:00c5 · /dev/hidraw7"),
        ),
        (
            None,
            Some("AA:BB:CC:DD:EE:FF"),
            Some("/dev/hidraw7"),
            Some("AA:BB:CC:DD:EE:FF · /dev/hidraw7"),
        ),
        (
            Some("  1532:00c5\t"),
            Some("\nAA:BB:CC:DD:EE:FF\r"),
            Some("  /dev/hidraw7  "),
            Some("1532:00c5 · AA:BB:CC:DD:EE:FF · /dev/hidraw7"),
        ),
        (
            Some(""),
            Some("   \t\r\n  "),
            Some("\u{000B}\u{000C}\u{0085}"),
            None,
        ),
    ];

    for (vp, mac, path, expected) in cases {
        let mut dev = sample_device("m", Some(50), false);
        dev.vid_pid = vp.map(str::to_string);
        dev.mac_address = mac.map(str::to_string);
        dev.dev_path = path.map(str::to_string);
        assert_eq!(format_device_raw_meta(&dev).as_deref(), expected);
    }

    // All 18 non-control Unicode whitespace scalars trim cleanly to None or stripped value.
    for ws in NON_CONTROL_UNICODE_WS_18 {
        let mut only_ws = sample_device("ws", Some(50), false);
        only_ws.vid_pid = Some(ws.to_string());
        only_ws.mac_address = Some(format!("{ws}{ws}"));
        only_ws.dev_path = Some(ws.to_string());
        assert_eq!(
            format_device_raw_meta(&only_ws),
            None,
            "ws U+{:04X}",
            ws as u32
        );

        let mut padded = sample_device("pad", Some(50), false);
        padded.vid_pid = Some(format!("{ws}1532:00c5{ws}"));
        assert_eq!(
            format_device_raw_meta(&padded).as_deref(),
            Some("1532:00c5")
        );
    }
}

#[test]
fn format_device_raw_meta_strips_all_17_bidi_and_65_controls() {
    // `copy_helpers::format_device_raw_meta` sanitizes every field via
    // `sanitize_single_line(..., usize::MAX)`, stripping all 17 canonical Bidi/invisible format
    // scalars and all 65 C0/DEL/C1 controls (returning `None` when nothing visible remains).
    for ch in CANONICAL_17_BIDI {
        let mut dev = sample_device("bidi", Some(50), false);
        dev.vid_pid = Some(ch.to_string());
        assert_eq!(
            format_device_raw_meta(&dev),
            None,
            "expected Bidi U+{:04X} to be stripped",
            ch as u32
        );

        let mut embedded = sample_device("bidi-emb", Some(50), false);
        embedded.vid_pid = Some(format!("15{ch}32:00c5"));
        assert_eq!(
            format_device_raw_meta(&embedded).as_deref(),
            Some("1532:00c5"),
            "embedded Bidi U+{:04X}",
            ch as u32
        );
    }

    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let mut dev = sample_device("ctrl", Some(50), false);
        dev.dev_path = Some(ch.to_string());
        assert_eq!(
            format_device_raw_meta(&dev),
            None,
            "control U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(ctrl_count, 65);

    let mut mixed = sample_device("mixed", Some(50), false);
    mixed.vid_pid = Some("\u{202E}\x07\u{FEFF}".to_string());
    mixed.mac_address = Some("AA\u{200B}:BB\x07:CC".to_string());
    mixed.dev_path = Some("  \t\r\n  ".to_string());
    assert_eq!(format_device_raw_meta(&mixed).as_deref(), Some("AA:BB:CC"));
}
