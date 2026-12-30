//! Unit tests for `display_input::apps_peripherals`.
//!
//! Covers single-language copy invariants, hidraw device selection boundaries, full
//! `AccessStatus` / battery / idle-sleep / `RgbMode` / `RgbError` formatting, and Bidi(17) /
//! control(65) / Unicode-whitespace(18) sanitization at the display boundary.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, BatteryStatus, HidrawDeviceInfo, KnownDriver, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_IDLE_SECS, RgbError, RgbMode,
};
use niridesk_sys::ExtendedMimeRole;

use super::default_apps::extended_mime_role_copy;
use super::rgb_helpers::{
    eligible_mice, format_idle_sleep_label, format_razer_battery_badge, format_razer_status_badge,
    format_rgb_error_copy, format_rgb_mode_label, format_rgb_summary_badge,
    razer_udev_permission_hint, sanitize_rgb_display_text,
};
use crate::domains::BadgeKind;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2028}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1F {
        out.push(char::from(b));
    }
    out.push(char::from(0x7F));
    for b in 0x80u8..=0x9F {
        out.push(char::from(b));
    }
    out
}

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn mk_dev(
    name: &str,
    driver: KnownDriver,
    is_ctrl: bool,
    status: AccessStatus,
) -> HidrawDeviceInfo {
    mk_dev_with_path(
        name,
        PathBuf::from(format!("/dev/{name}")),
        driver,
        is_ctrl,
        status,
    )
}

fn mk_dev_with_path(
    name: &str,
    dev_path: PathBuf,
    driver: KnownDriver,
    is_ctrl: bool,
    status: AccessStatus,
) -> HidrawDeviceInfo {
    HidrawDeviceInfo {
        control: None,
        hidraw_name: name.into(),
        dev_path,
        sysfs_path: PathBuf::from(format!("/sys/class/hidraw/{name}")),
        bus_type: 3,
        vendor_id: 0,
        product_id: 0,
        vid_pid: "0000:0000".into(),
        kernel_driver: Some("hid-generic".into()),
        hid_name: None,
        hid_phys: None,
        hid_uniq: None,
        modalias: None,
        usb_manufacturer: None,
        usb_product: None,
        interface_number: Some(0),
        interface_class: None,
        interface_subclass: None,
        interface_protocol: None,
        permissions: niridesk_rgb::DevicePermissions {
            mode_octal: Some("0600".into()),
            has_posix_acl: status == AccessStatus::ReadWrite,
            readable: status != AccessStatus::RootOnlyNeedsUdev
                && status != AccessStatus::MissingNode,
            writable: status == AccessStatus::ReadWrite,
            status,
        },
        ioctl_info: None,
        report_descriptor: None,
        driver,
        is_control_interface: is_ctrl,
        notes: None,
    }
}

fn assert_clean_display_text(text: &str, context: &str) {
    for ch in text.chars() {
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "leaked Bidi/invisible char {ch:?} in {context}: {text:?}"
        );
        assert!(
            !ch.is_control(),
            "leaked control char {ch:?} in {context}: {text:?}"
        );
        assert!(
            !matches!(
                ch,
                '\n' | '\r' | '\t' | '\u{000B}' | '\u{000C}' | '\u{0085}'
            ),
            "leaked line-break/tab {ch:?} in {context}: {text:?}"
        );
    }
}

#[test]
fn extended_mime_role_copy_passes_single_language_validation() {
    for loc in UiLocale::ALL {
        for role in ExtendedMimeRole::ALL {
            let (title, sub, _icon) = extended_mime_role_copy(role, loc);
            assert_eq!(validate_single_language_copy(loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(loc, sub), Ok(()));
        }
    }
}

#[test]
fn serialized_nodes_never_authorize_mouse_commands_or_grant_access() {
    let mut devices = Vec::new();
    for status in [
        AccessStatus::ReadWrite,
        AccessStatus::RootOnlyNeedsUdev,
        AccessStatus::ReadOnly,
        AccessStatus::MissingNode,
    ] {
        for driver in [
            KnownDriver::EneMsArgb,
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            KnownDriver::MaxsunCompanionHid,
            KnownDriver::Unknown,
        ] {
            devices.push(mk_dev("hidraw5", driver, true, status));
        }
    }
    assert!(eligible_mice(&devices).is_empty());
    for loc in UiLocale::ALL {
        let scan = super::rgb_helpers::MouseScan::from_devices(devices.clone(), loc);
        assert!(scan.detected && scan.mice.is_empty());
        assert!(!scan.summary.1.contains("hidraw5"));
        let d_loc = to_design_locale(loc);
        for snapshot in [None, Some(&[][..]), Some(devices.as_slice())] {
            let (kind, summary) = format_rgb_summary_badge(snapshot, loc);
            assert_eq!(kind, BadgeKind::Neutral);
            validate_single_language_copy(d_loc, &summary).unwrap();
        }
        validate_single_language_copy(d_loc, razer_udev_permission_hint(loc)).unwrap();
        for device in &devices {
            let (_, text, tip) = format_razer_status_badge(Some(device), loc);
            for label in [&text, &tip] {
                assert!(!label.contains("65-niridesk"));
                validate_single_language_copy(d_loc, label).unwrap();
            }
        }
    }

    // Hostile dev_path containing all 17 Bidi chars, all 65 C0/DEL/C1 controls, and all 18 Unicode ws.
    let mut hostile = String::from("/dev/hidraw");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for ch in all_65_controls() {
        hostile.push(ch);
    }
    for ch in ALL_18_UNICODE_WS {
        hostile.push(ch);
    }
    hostile.push_str("tail");

    let hostile_rz = mk_dev_with_path(
        "hidraw7",
        PathBuf::from(&hostile),
        KnownDriver::RazerDeathAdderV3HyperSpeed,
        true,
        AccessStatus::ReadWrite,
    );
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (_rk, rtxt, rtip) = format_razer_status_badge(Some(&hostile_rz), loc);
        assert_clean_display_text(&rtxt, "razer badge");
        assert_clean_display_text(&rtip, "razer tooltip");
        assert!(rtip.contains("/dev/hidraw"));
        assert!(rtip.contains("tail"));
    }

    // Overlong multi-byte CJK path truncates cleanly on scalar boundaries with ellipsis.
    let long_cjk = format!("/dev/{}", "设备节点".repeat(120));
    let sanitized = sanitize_rgb_display_text(&long_cjk, 240);
    assert!(sanitized.chars().count() <= 240);
    assert!(sanitized.ends_with('…'));
    assert_clean_display_text(&sanitized, "long CJK path");
}

#[test]
fn razer_battery_badge_threshold_boundaries_and_fallback_states() {
    let cases = [
        (0u8, false, BadgeKind::Err),
        (9, false, BadgeKind::Err),
        (10, false, BadgeKind::Warn),
        (24, false, BadgeKind::Warn),
        (25, false, BadgeKind::Ok),
        (100, false, BadgeKind::Ok),
        (0, true, BadgeKind::Ok),
        (9, true, BadgeKind::Ok),
        (15, true, BadgeKind::Ok),
        (100, true, BadgeKind::Ok),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for (pct, charging, expected_kind) in cases {
            let batt = BatteryStatus {
                raw_level: pct.saturating_mul(2),
                percent: pct,
                charging,
            };
            let (kind, txt) =
                format_razer_battery_badge(Some(batt), Some(AccessStatus::ReadWrite), loc);
            assert_eq!(
                kind, expected_kind,
                "pct={pct} charging={charging} loc={loc:?}"
            );
            assert!(txt.contains(&format!("{pct}%")));
            assert_eq!(validate_single_language_copy(d_loc, &txt), Ok(()));
        }

        for access in [
            Some(AccessStatus::RootOnlyNeedsUdev),
            Some(AccessStatus::ReadOnly),
            Some(AccessStatus::ReadWrite),
            Some(AccessStatus::MissingNode),
            None,
        ] {
            let (kind, txt) = format_razer_battery_badge(None, access, loc);
            assert_eq!(kind, BadgeKind::Neutral, "access={access:?} loc={loc:?}");
            assert_eq!(validate_single_language_copy(d_loc, &txt), Ok(()));
        }
    }
}

#[test]
fn idle_sleep_label_clamping_and_rgb_mode_labels_cover_all_variants() {
    let expected_min = format!("{RAZER_MIN_IDLE_SECS}s");
    let expected_max = format!("{RAZER_MAX_IDLE_SECS}s");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);

        // Below-min and above-max inputs clamp strictly to protocol bounds.
        for low in [0u16, 1, RAZER_MIN_IDLE_SECS.saturating_sub(1)] {
            let txt = format_idle_sleep_label(low, loc);
            assert!(txt.starts_with(&expected_min), "low={low} -> {txt:?}");
            assert_eq!(validate_single_language_copy(d_loc, &txt), Ok(()));
        }
        for high in [RAZER_MAX_IDLE_SECS.saturating_add(1), u16::MAX] {
            let txt = format_idle_sleep_label(high, loc);
            assert!(txt.starts_with(&expected_max), "high={high} -> {txt:?}");
            assert_eq!(validate_single_language_copy(d_loc, &txt), Ok(()));
        }

        // Exact minute multiples include minute hint; non-multiples stay plain `<N>s`.
        let exact_120 = format_idle_sleep_label(120, loc);
        assert!(exact_120.contains("120s") && exact_120.contains('2'));
        assert_eq!(validate_single_language_copy(d_loc, &exact_120), Ok(()));
        assert_eq!(format_idle_sleep_label(61, loc), "61s");
        assert_eq!(format_idle_sleep_label(150, loc), "150s");
        assert_eq!(format_idle_sleep_label(899, loc), "899s");

        // All 4 RgbMode variants including Direct.
        for mode in [
            RgbMode::Static,
            RgbMode::Breath,
            RgbMode::Off,
            RgbMode::Direct,
        ] {
            let label = format_rgb_mode_label(mode, loc);
            assert!(!label.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, label), Ok(()));
        }
    }
}

#[test]
fn rgb_error_copy_sanitizes_hostile_payloads_and_covers_all_branches() {
    let mut hostile = String::from("bad");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for ch in all_65_controls() {
        hostile.push(ch);
    }
    for ch in ALL_18_UNICODE_WS {
        hostile.push(ch);
    }
    hostile.push_str("end");

    let errors = [
        RgbError::PermissionDenied {
            path: PathBuf::from(format!("/dev/{hostile}")),
        },
        RgbError::DeviceNotFound(hostile.clone()),
        RgbError::RazerBusy { attempts: 0 },
        RgbError::RazerBusy { attempts: u8::MAX },
        RgbError::Timeout {
            timeout_ms: i32::MAX,
        },
        RgbError::OutOfRange {
            name: "brightness",
            value: u64::MAX,
            min: 0,
            max: 100,
        },
        RgbError::UnsupportedPollingRate(u16::MAX),
        RgbError::Cli(hostile),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for err in &errors {
            let txt = format_rgb_error_copy(err, loc);
            assert!(!txt.is_empty());
            assert_clean_display_text(&txt, &format!("{err:?} ({loc:?})"));
            assert_eq!(
                validate_single_language_copy(d_loc, &txt),
                Ok(()),
                "single-language check failed for {err:?} ({loc:?}): {txt:?}"
            );
        }
    }
}
