//! Pure-Rust unit tests for `rgb_razer_section::copy_and_math` and Razer display helpers.
//!
//! What this file owns:
//! - Compile-time invariants over DPI, polling-rate, idle-sleep, and preset constants.
//! - Exhaustive writability and udev-hint matrices across all `AccessStatus` variants.
//! - Finite-guarded DPI clamping, polling-rate round-tripping, and 10-second idle sleep snapping
//!   including monotonicity and idempotence checks.
//! - Single-language tooltip, feedback copy, and Bidi/control/whitespace display sanitization tests
//!   with zero GTK display requirement, zero hardcoded host paths, and zero `env::set_var`.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, BatteryStatus, DevicePermissions, DpiPair, DpiStages, HidrawDeviceInfo,
    KnownDriver, LowBatteryThreshold, MouseStatus, PollingRate, RAZER_MAX_DPI,
    RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS,
};

use super::super::rgb_helpers::{
    RAZER_DPI_PRESETS, format_idle_sleep_label, format_razer_status_badge,
    razer_udev_permission_hint,
};
use super::actions::format_razer_read_status_feedback;
use super::copy_and_math::{
    DEFAULT_RAZER_DPI, DEFAULT_RAZER_IDLE_SECS, DEFAULT_RAZER_POLLING, IDLE_SLEEP_STEP_SECS,
    clamp_dpi_f64, clamp_dpi_i32, clamp_dpi_u16, clamp_idle_sleep_u16,
    format_razer_apply_success_copy, format_razer_read_success_copy, is_razer_writable,
    needs_udev_hint, razer_action_tooltips, snap_idle_sleep_f64,
};

type AccessCase = (bool, Option<AccessStatus>, bool, bool);
type DpiClampCase = (f64, u16, u16);
type SleepSnapCase = (f64, u16, u16);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_ACCESS_OPTIONS: [Option<AccessStatus>; 5] = [
    None,
    Some(AccessStatus::MissingNode),
    Some(AccessStatus::RootOnlyNeedsUdev),
    Some(AccessStatus::ReadOnly),
    Some(AccessStatus::ReadWrite),
];

const ALL_POLLING_RATES: [PollingRate; 3] = [
    PollingRate::Hz125,
    PollingRate::Hz500,
    PollingRate::Hz1000,
];

const _: () = {
    assert!(RAZER_MIN_DPI == 100 && RAZER_MAX_DPI == 26_000);
    assert!(RAZER_MIN_DPI < RAZER_MAX_DPI);
    assert!(DEFAULT_RAZER_DPI >= RAZER_MIN_DPI && DEFAULT_RAZER_DPI <= RAZER_MAX_DPI);

    assert!(RAZER_MIN_IDLE_SECS == 60 && RAZER_MAX_IDLE_SECS == 900);
    assert!(RAZER_MIN_IDLE_SECS < RAZER_MAX_IDLE_SECS);
    assert!(IDLE_SLEEP_STEP_SECS == 10);
    assert!(RAZER_MIN_IDLE_SECS.is_multiple_of(IDLE_SLEEP_STEP_SECS));
    assert!(RAZER_MAX_IDLE_SECS.is_multiple_of(IDLE_SLEEP_STEP_SECS));
    assert!(DEFAULT_RAZER_IDLE_SECS >= RAZER_MIN_IDLE_SECS);
    assert!(DEFAULT_RAZER_IDLE_SECS <= RAZER_MAX_IDLE_SECS);
    assert!(DEFAULT_RAZER_IDLE_SECS.is_multiple_of(IDLE_SLEEP_STEP_SECS));

    assert!(DEFAULT_RAZER_POLLING.as_hz() == 1000);
    assert!(DEFAULT_RAZER_POLLING.wire_code() == 0x01);
    assert!(PollingRate::Hz125.as_hz() == 125 && PollingRate::Hz125.wire_code() == 0x08);
    assert!(PollingRate::Hz500.as_hz() == 500 && PollingRate::Hz500.wire_code() == 0x02);
    assert!(PollingRate::Hz1000.as_hz() == 1000 && PollingRate::Hz1000.wire_code() == 0x01);

    // Ensure DPI presets stay strictly ascending and within hardware bounds.
    assert!(RAZER_DPI_PRESETS.len() == 5);
    let mut i = 0;
    while i < RAZER_DPI_PRESETS.len() {
        let p = RAZER_DPI_PRESETS[i];
        assert!(p >= RAZER_MIN_DPI && p <= RAZER_MAX_DPI);
        if i > 0 {
            assert!(RAZER_DPI_PRESETS[i - 1] < p);
        }
        i += 1;
    }

    // Ensure canonical Bidi list holds 17 strictly ascending unique code points.
    let mut bi = 1;
    while bi < ALL_17_BIDI_CHARS.len() {
        assert!((ALL_17_BIDI_CHARS[bi - 1] as u32) < (ALL_17_BIDI_CHARS[bi] as u32));
        bi += 1;
    }
};

fn design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn contains_bidi_or_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

fn mock_razer_device(dev_path: &str, status: AccessStatus) -> HidrawDeviceInfo {
    HidrawDeviceInfo {
        hidraw_name: "hidraw0".into(),
        dev_path: PathBuf::from(dev_path),
        sysfs_path: PathBuf::from("/sys/class/hidraw/hidraw0"),
        bus_type: 3,
        vendor_id: 0x1532,
        product_id: 0x00c5,
        vid_pid: "1532:00c5".into(),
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
        permissions: DevicePermissions {
            mode_octal: Some("0600".into()),
            has_posix_acl: status == AccessStatus::ReadWrite,
            readable: !matches!(
                status,
                AccessStatus::RootOnlyNeedsUdev | AccessStatus::MissingNode
            ),
            writable: status == AccessStatus::ReadWrite,
            status,
        },
        ioctl_info: None,
        report_descriptor: None,
        driver: KnownDriver::RazerDeathAdderV3HyperSpeed,
        is_control_interface: true,
        notes: None,
    }
}

#[test]
fn writability_and_udev_hint_predicates_match_contract() {
    assert!(is_razer_writable(false, Some(AccessStatus::ReadWrite)));
    assert!(!is_razer_writable(true, Some(AccessStatus::ReadWrite)));
    assert!(!is_razer_writable(false, Some(AccessStatus::ReadOnly)));
    assert!(!is_razer_writable(
        false,
        Some(AccessStatus::RootOnlyNeedsUdev)
    ));
    assert!(!is_razer_writable(false, Some(AccessStatus::MissingNode)));
    assert!(!is_razer_writable(false, None));

    assert!(needs_udev_hint(Some(AccessStatus::RootOnlyNeedsUdev)));
    assert!(needs_udev_hint(Some(AccessStatus::ReadOnly)));
    assert!(!needs_udev_hint(Some(AccessStatus::ReadWrite)));
    assert!(!needs_udev_hint(Some(AccessStatus::MissingNode)));
    assert!(!needs_udev_hint(None));
}

#[test]
fn access_matrix_covers_all_variants_and_modes() {
    let cases: [AccessCase; 10] = [
        (false, None, false, false),
        (false, Some(AccessStatus::MissingNode), false, false),
        (false, Some(AccessStatus::RootOnlyNeedsUdev), false, true),
        (false, Some(AccessStatus::ReadOnly), false, true),
        (false, Some(AccessStatus::ReadWrite), true, false),
        (true, None, false, false),
        (true, Some(AccessStatus::MissingNode), false, false),
        (true, Some(AccessStatus::RootOnlyNeedsUdev), false, true),
        (true, Some(AccessStatus::ReadOnly), false, true),
        (true, Some(AccessStatus::ReadWrite), false, false),
    ];

    for (ro, acc, exp_writable, exp_udev) in cases {
        let writable = is_razer_writable(ro, acc);
        let udev = needs_udev_hint(acc);
        assert_eq!(writable, exp_writable, "ro={ro} acc={acc:?}");
        assert_eq!(udev, exp_udev, "ro={ro} acc={acc:?}");
        assert!(!(writable && udev), "writable and udev hint must be disjoint");
    }
}

#[test]
fn dpi_clamping_guards_bounds_and_non_finite_inputs() {
    assert_eq!(clamp_dpi_u16(0), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_u16(1600), 1600);
    assert_eq!(clamp_dpi_u16(u16::MAX), RAZER_MAX_DPI);

    assert_eq!(clamp_dpi_i32(-500), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_i32(3200), 3200);
    assert_eq!(clamp_dpi_i32(i32::MAX), RAZER_MAX_DPI);

    assert_eq!(clamp_dpi_f64(1599.6, DEFAULT_RAZER_DPI), 1600);
    assert_eq!(clamp_dpi_f64(-10.0, DEFAULT_RAZER_DPI), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_f64(999_999.0, DEFAULT_RAZER_DPI), RAZER_MAX_DPI);
    assert_eq!(clamp_dpi_f64(f64::NAN, 800), 800);
    assert_eq!(clamp_dpi_f64(f64::INFINITY, 50), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_f64(f64::NEG_INFINITY, u16::MAX), RAZER_MAX_DPI);
}

#[test]
fn dpi_clamping_boundaries_rounding_and_monotonicity() {
    for (raw, expected) in [
        (0_u16, RAZER_MIN_DPI),
        (RAZER_MIN_DPI - 1, RAZER_MIN_DPI),
        (RAZER_MIN_DPI, RAZER_MIN_DPI),
        (RAZER_MIN_DPI + 1, RAZER_MIN_DPI + 1),
        (RAZER_MAX_DPI - 1, RAZER_MAX_DPI - 1),
        (RAZER_MAX_DPI, RAZER_MAX_DPI),
        (RAZER_MAX_DPI + 1, RAZER_MAX_DPI),
        (u16::MAX, RAZER_MAX_DPI),
    ] {
        assert_eq!(clamp_dpi_u16(raw), expected);
    }

    for (raw, expected) in [
        (i32::MIN, RAZER_MIN_DPI),
        (-1, RAZER_MIN_DPI),
        (0, RAZER_MIN_DPI),
        (99, RAZER_MIN_DPI),
        (100, RAZER_MIN_DPI),
        (26_000, RAZER_MAX_DPI),
        (26_001, RAZER_MAX_DPI),
        (i32::MAX, RAZER_MAX_DPI),
    ] {
        assert_eq!(clamp_dpi_i32(raw), expected);
    }

    let cases: [DpiClampCase; 16] = [
        (-0.0, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (0.0, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (f64::MIN_POSITIVE, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (-f64::MIN_POSITIVE, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (99.4, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (99.6, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (100.4, DEFAULT_RAZER_DPI, 100),
        (100.5, DEFAULT_RAZER_DPI, 101),
        (1599.5, DEFAULT_RAZER_DPI, 1600),
        (25_999.5, DEFAULT_RAZER_DPI, 26_000),
        (26_000.4, DEFAULT_RAZER_DPI, 26_000),
        (f64::MIN, DEFAULT_RAZER_DPI, RAZER_MIN_DPI),
        (f64::MAX, DEFAULT_RAZER_DPI, RAZER_MAX_DPI),
        (-f64::NAN, 1200, 1200),
        (f64::INFINITY, 0, RAZER_MIN_DPI),
        (f64::NEG_INFINITY, 50_000, RAZER_MAX_DPI),
    ];
    for (val, fallback, expected) in cases {
        assert_eq!(
            clamp_dpi_f64(val, fallback),
            expected,
            "val={val:?} fallback={fallback}"
        );
    }

    let mut prev = 0_u16;
    for raw in (0_u16..=27_000).step_by(50) {
        let clamped = clamp_dpi_u16(raw);
        assert!((RAZER_MIN_DPI..=RAZER_MAX_DPI).contains(&clamped));
        assert!(clamped >= prev);
        assert_eq!(clamp_dpi_u16(clamped), clamped);
        assert_eq!(clamp_dpi_i32(i32::from(clamped)), clamped);
        prev = clamped;
    }
}

#[test]
fn polling_rate_round_trips_and_rejects_unsupported_values() {
    for rate in ALL_POLLING_RATES {
        assert_eq!(PollingRate::from_hz(rate.as_hz()).ok(), Some(rate));
        assert_eq!(PollingRate::from_wire_code(rate.wire_code()).ok(), Some(rate));
    }

    for invalid_hz in [0_u16, 100, 124, 126, 250, 499, 501, 999, 1001, 2000, 4000, 8000, u16::MAX]
    {
        assert!(
            PollingRate::from_hz(invalid_hz).is_err(),
            "expected error for {invalid_hz} Hz"
        );
    }

    for invalid_code in [0x00_u8, 0x03, 0x04, 0x07, 0x09, 0x10, 0xFF] {
        assert!(
            PollingRate::from_wire_code(invalid_code).is_err(),
            "expected error for wire code 0x{invalid_code:02x}"
        );
    }
}

#[test]
fn idle_sleep_snapping_steps_by_ten_and_guards_non_finite_inputs() {
    assert_eq!(clamp_idle_sleep_u16(0), RAZER_MIN_IDLE_SECS);
    assert_eq!(clamp_idle_sleep_u16(300), 300);
    assert_eq!(clamp_idle_sleep_u16(u16::MAX), RAZER_MAX_IDLE_SECS);

    assert_eq!(snap_idle_sleep_f64(64.0, DEFAULT_RAZER_IDLE_SECS), 60);
    assert_eq!(snap_idle_sleep_f64(65.0, DEFAULT_RAZER_IDLE_SECS), 70);
    assert_eq!(snap_idle_sleep_f64(300.0, 60), 300);
    assert_eq!(snap_idle_sleep_f64(0.0, 300), RAZER_MIN_IDLE_SECS);
    assert_eq!(snap_idle_sleep_f64(1e12, 300), RAZER_MAX_IDLE_SECS);
    assert_eq!(snap_idle_sleep_f64(f64::NAN, 240), 240);
    assert_eq!(snap_idle_sleep_f64(f64::INFINITY, 10), RAZER_MIN_IDLE_SECS);
    assert_eq!(
        snap_idle_sleep_f64(f64::NEG_INFINITY, u16::MAX),
        RAZER_MAX_IDLE_SECS
    );
}

#[test]
fn idle_sleep_snapping_exhaustive_grid_and_label_purity() {
    // Pure clamping does not snap non-multiples of 10.
    for (raw, expected) in [
        (0_u16, RAZER_MIN_IDLE_SECS),
        (59, RAZER_MIN_IDLE_SECS),
        (60, 60),
        (65, 65),
        (899, 899),
        (900, 900),
        (901, RAZER_MAX_IDLE_SECS),
        (u16::MAX, RAZER_MAX_IDLE_SECS),
    ] {
        assert_eq!(clamp_idle_sleep_u16(raw), expected);
    }

    let cases: [SleepSnapCase; 14] = [
        (-0.0, 300, RAZER_MIN_IDLE_SECS),
        (f64::MIN_POSITIVE, 300, RAZER_MIN_IDLE_SECS),
        (64.9, 300, 60),
        (65.0, 300, 70),
        (65.1, 300, 70),
        (74.9, 300, 70),
        (75.0, 300, 80),
        (894.9, 300, 890),
        (895.0, 300, 900),
        (900.1, 300, RAZER_MAX_IDLE_SECS),
        (f64::MIN, 300, RAZER_MIN_IDLE_SECS),
        (f64::MAX, 300, RAZER_MAX_IDLE_SECS),
        (-f64::NAN, 125, 125),
        (f64::INFINITY, 5, RAZER_MIN_IDLE_SECS),
    ];
    for (val, fallback, expected) in cases {
        assert_eq!(
            snap_idle_sleep_f64(val, fallback),
            expected,
            "val={val:?} fallback={fallback}"
        );
    }

    let mut prev = 0_u16;
    for secs in 0_u16..=1000 {
        let snapped = snap_idle_sleep_f64(f64::from(secs), DEFAULT_RAZER_IDLE_SECS);
        assert!((RAZER_MIN_IDLE_SECS..=RAZER_MAX_IDLE_SECS).contains(&snapped));
        assert!(snapped.is_multiple_of(IDLE_SLEEP_STEP_SECS));
        assert!(snapped >= prev);
        assert_eq!(
            snap_idle_sleep_f64(f64::from(snapped), DEFAULT_RAZER_IDLE_SECS),
            snapped
        );
        prev = snapped;
    }

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);
        for secs in (RAZER_MIN_IDLE_SECS..=RAZER_MAX_IDLE_SECS).step_by(usize::from(IDLE_SLEEP_STEP_SECS))
        {
            let label = format_idle_sleep_label(secs, loc);
            assert!(label.contains(&secs.to_string()));
            assert!(!contains_bidi_or_control(&label));
            assert_eq!(validate_single_language_copy(d_loc, &label), Ok(()));
        }
    }
}

#[test]
fn razer_tooltips_and_feedback_copy_obey_single_language_rules() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);

        for (ro, acc) in [
            (true, Some(AccessStatus::ReadWrite)),
            (false, Some(AccessStatus::RootOnlyNeedsUdev)),
            (false, Some(AccessStatus::ReadOnly)),
            (false, None),
            (false, Some(AccessStatus::ReadWrite)),
        ] {
            let (read_tip, apply_tip) = razer_action_tooltips(ro, acc, loc);
            assert_eq!(validate_single_language_copy(d_loc, read_tip), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, apply_tip), Ok(()));
            if ro || acc != Some(AccessStatus::ReadWrite) {
                assert_eq!(read_tip, apply_tip);
            } else {
                assert_ne!(read_tip, apply_tip);
            }
        }

        let read_msg = format_razer_read_success_copy(1600, 1000, 82, loc);
        assert!(read_msg.contains("1600"));
        assert!(read_msg.contains("1000"));
        assert!(read_msg.contains("82"));
        assert_eq!(validate_single_language_copy(d_loc, &read_msg), Ok(()));

        let apply_msg = format_razer_apply_success_copy(3200, 500, 300, loc);
        assert!(apply_msg.contains("3200"));
        assert!(apply_msg.contains("500"));
        assert!(apply_msg.contains("300"));
        assert_eq!(validate_single_language_copy(d_loc, &apply_msg), Ok(()));
    }
}

#[test]
fn razer_tooltips_full_matrix_and_feedback_boundary_values() {
    for ro in [false, true] {
        for acc in ALL_ACCESS_OPTIONS {
            let (zh_r, zh_a) = razer_action_tooltips(ro, acc, UiLocale::ZhCn);
            let (en_r, en_a) = razer_action_tooltips(ro, acc, UiLocale::EnUs);
            assert_ne!(zh_r, en_r, "ro={ro} acc={acc:?}");
            assert_ne!(zh_a, en_a, "ro={ro} acc={acc:?}");
            for tip in [zh_r, zh_a, en_r, en_a] {
                assert!(!tip.is_empty());
                assert!(!contains_bidi_or_control(tip));
            }
            assert_eq!(
                validate_single_language_copy(design_locale(UiLocale::ZhCn), zh_r),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(design_locale(UiLocale::ZhCn), zh_a),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(design_locale(UiLocale::EnUs), en_r),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(design_locale(UiLocale::EnUs), en_a),
                Ok(())
            );

            // When writable mode is off and no node is detected/probed, tooltips must NOT claim
            // a udev permission error (matching `needs_udev_hint(acc) == false`).
            if !ro && needs_udev_hint(acc) {
                assert_eq!(zh_r, razer_udev_permission_hint(UiLocale::ZhCn));
                assert_eq!(en_r, razer_udev_permission_hint(UiLocale::EnUs));
            } else if !ro && matches!(acc, None | Some(AccessStatus::MissingNode)) {
                assert_ne!(zh_r, razer_udev_permission_hint(UiLocale::ZhCn));
                assert_ne!(en_r, razer_udev_permission_hint(UiLocale::EnUs));
                assert_eq!(zh_r, "未检测到 Razer 鼠标控制接口");
                assert_eq!(en_r, "Razer mouse control interface not detected");
            }
        }
    }

    for dpi in [0_u16, RAZER_MIN_DPI, DEFAULT_RAZER_DPI, RAZER_MAX_DPI, u16::MAX] {
        for rate in ALL_POLLING_RATES {
            for (batt, sleep) in [(0_u8, 0_u16), (100, RAZER_MAX_IDLE_SECS), (u8::MAX, u16::MAX)] {
                let zh_read = format_razer_read_success_copy(dpi, rate.as_hz(), batt, UiLocale::ZhCn);
                let en_read = format_razer_read_success_copy(dpi, rate.as_hz(), batt, UiLocale::EnUs);
                assert_ne!(zh_read, en_read);
                for (loc, msg) in [(UiLocale::ZhCn, &zh_read), (UiLocale::EnUs, &en_read)] {
                    assert!(msg.contains(&dpi.to_string()));
                    assert!(msg.contains(&rate.as_hz().to_string()));
                    assert!(msg.contains(&batt.to_string()));
                    assert!(!contains_bidi_or_control(msg));
                    assert_eq!(validate_single_language_copy(design_locale(loc), msg), Ok(()));
                }

                let zh_apply =
                    format_razer_apply_success_copy(dpi, rate.as_hz(), sleep, UiLocale::ZhCn);
                let en_apply =
                    format_razer_apply_success_copy(dpi, rate.as_hz(), sleep, UiLocale::EnUs);
                assert_ne!(zh_apply, en_apply);
                for (loc, msg) in [(UiLocale::ZhCn, &zh_apply), (UiLocale::EnUs, &en_apply)] {
                    assert!(msg.contains(&dpi.to_string()));
                    assert!(msg.contains(&rate.as_hz().to_string()));
                    assert!(msg.contains(&sleep.to_string()));
                    assert!(!contains_bidi_or_control(msg));
                    assert_eq!(validate_single_language_copy(design_locale(loc), msg), Ok(()));
                }
            }
        }
    }
}

#[test]
fn razer_read_status_feedback_clamps_out_of_range_dpi_like_ui_projection() {
    for (raw_dpi, expected_dpi) in [
        (0_u16, RAZER_MIN_DPI),
        (50_u16, RAZER_MIN_DPI),
        (RAZER_MIN_DPI, RAZER_MIN_DPI),
        (DEFAULT_RAZER_DPI, DEFAULT_RAZER_DPI),
        (RAZER_MAX_DPI, RAZER_MAX_DPI),
        (RAZER_MAX_DPI + 1, RAZER_MAX_DPI),
        (u16::MAX, RAZER_MAX_DPI),
    ] {
        let status = MouseStatus {
            device_path: PathBuf::from("/dev/hidraw0"),
            model: "Razer DeathAdder V3 HyperSpeed".to_string(),
            battery: BatteryStatus {
                raw_level: 204,
                percent: 80,
                charging: false,
            },
            dpi: DpiPair {
                x: raw_dpi,
                y: raw_dpi,
            },
            dpi_stages: DpiStages {
                active_stage: 1,
                stages: vec![DpiPair {
                    x: raw_dpi,
                    y: raw_dpi,
                }],
            },
            polling_rate_hz: PollingRate::Hz1000.as_hz(),
            idle_sleep_seconds: DEFAULT_RAZER_IDLE_SECS,
            low_battery_threshold: LowBatteryThreshold::from_raw(0x14),
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let msg = format_razer_read_status_feedback(&status, loc);
            let expected = format_razer_read_success_copy(expected_dpi, 1000, 80, loc);
            assert_eq!(msg, expected, "raw_dpi={raw_dpi} loc={loc:?}");
            assert_eq!(validate_single_language_copy(design_locale(loc), &msg), Ok(()));
        }
    }
}

#[test]
fn razer_status_badge_sanitizes_all_17_bidi_controls_and_unicode_whitespace() {
    let mut hostile_path = String::from("/dev/hidraw");
    for ch in ALL_17_BIDI_CHARS {
        hostile_path.push(ch);
    }
    hostile_path.push_str("\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}\x00\x07\x1B\x7F0");

    for status in [
        AccessStatus::ReadWrite,
        AccessStatus::RootOnlyNeedsUdev,
        AccessStatus::ReadOnly,
        AccessStatus::MissingNode,
    ] {
        let dev = mock_razer_device(&hostile_path, status);
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (_kind, text, tip) = format_razer_status_badge(Some(&dev), loc);
            assert!(!contains_bidi_or_control(&text), "text leaked: {text:?}");
            assert!(!contains_bidi_or_control(&tip), "tip leaked: {tip:?}");
            if status != AccessStatus::MissingNode {
                assert!(tip.contains("/dev/hidraw 0"), "unexpected tip: {tip:?}");
            }
        }
    }
}
