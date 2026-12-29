//! Headless unit tests for `display_input::lighting_color` pure math helpers, backend badge
//! formatting and sanitization, single-language copy purity, preset selection, and timer-slot
//! cancellation invariants.
//!
//! - **What this file owns**: Pure Rust assertions runnable without GTK initialization, display
//!   servers, D-Bus, or `/dev/i2c-*` access.
//! - **Explicitly does NOT touch**: Never spawns GTK widgets, never writes `night-light.json`,
//!   never calls `BrightnessReading::set` on real hardware, never calls `env::set_var`,
//!   and contains zero hardcoded host paths.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::BrightnessBackend;

use super::cancel_timer_slot;
use super::helpers::{
    BRIGHTNESS_FALLBACK_PCT, BRIGHTNESS_MAX_PCT, BRIGHTNESS_MIN_PCT, KELVIN_FALLBACK, KELVIN_MAX,
    KELVIN_MIN, KELVIN_PRESET_VALUES, KELVIN_STEP, clamp_brightness_pct,
    format_brightness_backend_badge, is_kelvin_preset, kelvin_presets, nearest_kelvin_preset,
    snap_kelvin_k,
};
use crate::domains::BadgeKind;
use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

type ClampCase = (f64, u8);
type KelvinCase = (f64, u16);
type PresetCase = (u16, u16);

/// Mirrors private `MAX_BACKEND_LABEL_CHARS` in `lighting_color/brightness/row.rs`.
const EXPECTED_MAX_BACKEND_LABEL_CHARS: usize = 96;

/// Canonical 17 Unicode Bidi and invisible format scalar values (strictly ascending).
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative Unicode whitespace characters including ASCII controls, NBSP, and CJK space.
const UNICODE_WHITESPACE_SAMPLES: [char; 14] = [
    ' ', '\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}',
    '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if (ALL_17_BIDI_CHARS[i - 1] as u32) >= (ALL_17_BIDI_CHARS[i] as u32) {
            return false;
        }
        i += 1;
    }
    true
}

const fn presets_are_strictly_ascending_and_aligned() -> bool {
    let mut i = 0;
    while i < KELVIN_PRESET_VALUES.len() {
        let p = KELVIN_PRESET_VALUES[i];
        if p < KELVIN_MIN || p > KELVIN_MAX || !p.is_multiple_of(KELVIN_STEP) {
            return false;
        }
        if i > 0 && KELVIN_PRESET_VALUES[i - 1] >= p {
            return false;
        }
        i += 1;
    }
    true
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control or bidi character in {text:?}"
    );
}

fn assert_clean_single_language(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "localized copy must not be empty ({loc:?})");
    assert_eq!(
        text,
        text.trim(),
        "localized copy has outer whitespace ({loc:?}): {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language purity violation ({loc:?}): {text:?}"
    );
}

#[test]
fn lighting_color_constants_satisfy_compile_time_invariants() {
    const { assert!(BRIGHTNESS_MIN_PCT == 5) };
    const { assert!(BRIGHTNESS_MAX_PCT == 100) };
    const { assert!(BRIGHTNESS_FALLBACK_PCT == 50) };
    const { assert!(BRIGHTNESS_MIN_PCT < BRIGHTNESS_FALLBACK_PCT) };
    const { assert!(BRIGHTNESS_FALLBACK_PCT < BRIGHTNESS_MAX_PCT) };

    const { assert!(KELVIN_MIN == 2500) };
    const { assert!(KELVIN_MAX == 6500) };
    const { assert!(KELVIN_STEP == 50) };
    const { assert!(KELVIN_FALLBACK == 4500) };
    const { assert!(KELVIN_MIN < KELVIN_FALLBACK && KELVIN_FALLBACK < KELVIN_MAX) };
    const { assert!(KELVIN_MIN.is_multiple_of(KELVIN_STEP)) };
    const { assert!(KELVIN_MAX.is_multiple_of(KELVIN_STEP)) };
    const { assert!(KELVIN_FALLBACK.is_multiple_of(KELVIN_STEP)) };
    const { assert!(KELVIN_PRESET_VALUES.len() == 4) };
    const { assert!(presets_are_strictly_ascending_and_aligned()) };

    const { assert!(EXPECTED_MAX_BACKEND_LABEL_CHARS == 96) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn unavailable_badge_and_kelvin_preset_copy_pass_single_language_purity() {
    let mut unavailable_texts = Vec::new();
    let mut preset_tips_by_locale = Vec::new();

    for loc in UiLocale::ALL {
        let (kind, txt) = format_brightness_backend_badge(&BrightnessBackend::Unavailable, loc);
        assert_eq!(kind, BadgeKind::Warn);
        assert_clean_single_language(loc, &txt);
        assert_eq!(
            sanitize_single_line(&txt, EXPECTED_MAX_BACKEND_LABEL_CHARS),
            txt
        );
        unavailable_texts.push(txt);

        let presets = kelvin_presets(loc);
        let values: Vec<u16> = presets.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(values, KELVIN_PRESET_VALUES);
        let mut tips = Vec::new();
        for (k, lbl, tip) in presets {
            assert_eq!(lbl, format!("{k}K"));
            assert_clean_single_language(loc, lbl);
            assert_clean_single_language(loc, tip);
            assert!(tip.contains(lbl), "tooltip {tip:?} missing label {lbl:?}");
            tips.push(tip);
        }
        preset_tips_by_locale.push(tips);
    }

    assert_ne!(
        unavailable_texts[0], unavailable_texts[1],
        "unavailable badge must be localized distinctly"
    );
    assert_ne!(
        preset_tips_by_locale[0], preset_tips_by_locale[1],
        "preset tooltips must be localized distinctly"
    );
}

#[test]
fn brightness_backend_badges_report_ok_with_hardware_name() {
    let ddc_with_bus = BrightnessBackend::DdcCi {
        output_name: "DP-1".into(),
        i2c_bus: Some(4),
    };
    let ddc_no_bus = BrightnessBackend::DdcCi {
        output_name: "HDMI-A-2".into(),
        i2c_bus: None,
    };
    let sysfs_normal = BrightnessBackend::SysfsBacklight {
        device_name: "mock_backlight_0".into(),
        sysfs_dir: PathBuf::from("mock-sysfs/backlight_0"),
        max_raw: 1200,
    };
    let sysfs_extreme = BrightnessBackend::SysfsBacklight {
        device_name: "mock_backlight_max".into(),
        sysfs_dir: PathBuf::from("mock-sysfs/backlight_max"),
        max_raw: u64::MAX,
    };

    for loc in UiLocale::ALL {
        for (backend, expected_name) in [
            (&ddc_with_bus, "DP-1"),
            (&ddc_no_bus, "HDMI-A-2"),
            (&sysfs_normal, "mock_backlight_0"),
            (&sysfs_extreme, "mock_backlight_max"),
        ] {
            let (kind, txt) = format_brightness_backend_badge(backend, loc);
            assert_eq!(kind, BadgeKind::Ok);
            assert!(txt.contains(expected_name));
            assert_no_control_or_bidi(&txt);
            assert_eq!(
                sanitize_single_line(&txt, EXPECTED_MAX_BACKEND_LABEL_CHARS),
                txt
            );
        }
    }

    let (_, zh_sysfs) = format_brightness_backend_badge(&sysfs_normal, UiLocale::ZhCn);
    let (_, en_sysfs) = format_brightness_backend_badge(&sysfs_normal, UiLocale::EnUs);
    assert_ne!(zh_sysfs, en_sysfs);
    assert!(zh_sysfs.starts_with("内置背光 · "));
    assert!(en_sysfs.starts_with("Backlight · "));

    let (_, ddc_zh) = format_brightness_backend_badge(&ddc_with_bus, UiLocale::ZhCn);
    let (_, ddc_en) = format_brightness_backend_badge(&ddc_with_bus, UiLocale::EnUs);
    assert_eq!(ddc_zh, ddc_en);
    assert_eq!(ddc_zh, "DDC/CI · DP-1");
}

#[test]
fn backend_badge_sanitization_strips_17_bidi_65_controls_and_unicode_whitespace() {
    let make_backends = |name: String| {
        [
            BrightnessBackend::DdcCi {
                output_name: name.clone(),
                i2c_bus: Some(1),
            },
            BrightnessBackend::SysfsBacklight {
                device_name: name,
                sysfs_dir: PathBuf::from("mock-sysfs/panel"),
                max_raw: 100,
            },
        ]
    };

    // Canonical 17 Bidi and invisible format characters must vanish without leaving artifacts.
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
        let hostile = format!("OUT{ch}0");
        for backend in make_backends(hostile) {
            for loc in UiLocale::ALL {
                let (kind, raw) = format_brightness_backend_badge(&backend, loc);
                assert_eq!(kind, BadgeKind::Ok);
                let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
                assert_no_control_or_bidi(&clean);
                assert!(clean.ends_with("OUT0"), "bidi {ch:?} leaked into {clean:?}");
            }
        }
    }

    // Exhaustive check across all 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) controls.
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
    {
        let ch = char::from_u32(code).expect("valid C0/DEL/C1 scalar");
        let hostile = format!("DP{ch}1");
        let expected_suffix = if ch.is_whitespace() { "DP 1" } else { "DP1" };
        for backend in make_backends(hostile) {
            for loc in UiLocale::ALL {
                let (_, raw) = format_brightness_backend_badge(&backend, loc);
                let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
                assert_no_control_or_bidi(&clean);
                assert!(
                    clean.ends_with(expected_suffix),
                    "control U+{code:04X} yielded {clean:?}, expected suffix {expected_suffix:?}"
                );
            }
        }
    }

    // All representative Unicode whitespace characters collapse cleanly into single ASCII spaces.
    for ws in UNICODE_WHITESPACE_SAMPLES {
        let hostile = format!("{ws}PANEL{ws}{ws}A{ws}");
        for backend in make_backends(hostile) {
            for loc in UiLocale::ALL {
                let (_, raw) = format_brightness_backend_badge(&backend, loc);
                let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
                assert_no_control_or_bidi(&clean);
                assert_eq!(clean, clean.trim());
                assert!(
                    clean.ends_with("PANEL A"),
                    "whitespace {ws:?} yielded {clean:?}"
                );
            }
        }
    }

    // Invisible-only or empty hardware names sanitize cleanly without dangling controls.
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_CHARS);
    invisible_only.extend(UNICODE_WHITESPACE_SAMPLES);
    invisible_only.extend(['\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}']);
    for backend in make_backends(invisible_only) {
        for loc in UiLocale::ALL {
            let (_, raw) = format_brightness_backend_badge(&backend, loc);
            let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
            assert_no_control_or_bidi(&clean);
            assert_eq!(clean, clean.trim());
            assert!(clean.ends_with('·'), "expected clean prefix in {clean:?}");
        }
    }
}

#[test]
fn backend_badge_sanitization_enforces_exact_96_char_cap_scalar_safely() {
    let prefix = "DDC/CI · ";
    let prefix_chars = prefix.chars().count();
    let exact_minus_one = "A".repeat(EXPECTED_MAX_BACKEND_LABEL_CHARS - prefix_chars - 1);
    let exact = "A".repeat(EXPECTED_MAX_BACKEND_LABEL_CHARS - prefix_chars);
    let over = "A".repeat(EXPECTED_MAX_BACKEND_LABEL_CHARS - prefix_chars + 1);

    for (name, should_truncate) in [(exact_minus_one, false), (exact, false), (over, true)] {
        let backend = BrightnessBackend::DdcCi {
            output_name: name,
            i2c_bus: Some(0),
        };
        let (_, raw) = format_brightness_backend_badge(&backend, UiLocale::EnUs);
        let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
        assert!(clean.chars().count() <= EXPECTED_MAX_BACKEND_LABEL_CHARS);
        assert_eq!(clean.ends_with('…'), should_truncate, "clean={clean:?}");
    }

    // Multi-byte CJK names must never panic or split UTF-8 scalars or leave `" …"`.
    let cjk_long = "外接显示器 ".repeat(30);
    let backend = BrightnessBackend::SysfsBacklight {
        device_name: cjk_long,
        sysfs_dir: PathBuf::from("mock-sysfs/cjk"),
        max_raw: 255,
    };
    for loc in UiLocale::ALL {
        let (_, raw) = format_brightness_backend_badge(&backend, loc);
        let clean = sanitize_single_line(&raw, EXPECTED_MAX_BACKEND_LABEL_CHARS);
        assert_no_control_or_bidi(&clean);
        assert!(clean.chars().count() <= EXPECTED_MAX_BACKEND_LABEL_CHARS);
        assert!(clean.ends_with('…'));
        assert!(!clean.ends_with(" …"));
    }
}

#[test]
fn clamp_brightness_pct_guards_non_finite_signed_zero_and_extremes() {
    let quiet_nan_payload = f64::from_bits(0x7ff8_0000_0000_0042);
    let subnormal = f64::from_bits(1);

    for bad in [
        f64::NAN,
        -f64::NAN,
        quiet_nan_payload,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(
            clamp_brightness_pct(bad),
            BRIGHTNESS_FALLBACK_PCT,
            "non-finite {bad:?}"
        );
    }

    let cases: [ClampCase; 21] = [
        (-f64::MAX, BRIGHTNESS_MIN_PCT),
        (f64::MIN, BRIGHTNESS_MIN_PCT),
        (-10.0, BRIGHTNESS_MIN_PCT),
        (-f64::MIN_POSITIVE, BRIGHTNESS_MIN_PCT),
        (-0.0, BRIGHTNESS_MIN_PCT),
        (0.0, BRIGHTNESS_MIN_PCT),
        (subnormal, BRIGHTNESS_MIN_PCT),
        (f64::MIN_POSITIVE, BRIGHTNESS_MIN_PCT),
        (f64::EPSILON, BRIGHTNESS_MIN_PCT),
        (4.499_999_999_999_999, BRIGHTNESS_MIN_PCT),
        (4.5, 5),
        (5.499_999_999_999_999, 5),
        (5.5, 6),
        (50.4, 50),
        (50.5, 51),
        (50.6, 51),
        (99.499_999_999_999_99, 99),
        (99.5, BRIGHTNESS_MAX_PCT),
        (100.0, BRIGHTNESS_MAX_PCT),
        (150.0, BRIGHTNESS_MAX_PCT),
        (f64::MAX, BRIGHTNESS_MAX_PCT),
    ];
    for (raw, expected) in cases {
        assert_eq!(clamp_brightness_pct(raw), expected, "raw={raw:?}");
    }
}

#[test]
fn snap_kelvin_k_guards_non_finite_signed_zero_ties_and_extremes() {
    let quiet_nan_payload = f64::from_bits(0x7ff8_0000_0000_0099);
    let subnormal = f64::from_bits(1);

    for bad in [
        f64::NAN,
        -f64::NAN,
        quiet_nan_payload,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(snap_kelvin_k(bad), KELVIN_FALLBACK, "non-finite {bad:?}");
    }

    let cases: [KelvinCase; 23] = [
        (-f64::MAX, KELVIN_MIN),
        (f64::MIN, KELVIN_MIN),
        (-1000.0, KELVIN_MIN),
        (-f64::MIN_POSITIVE, KELVIN_MIN),
        (-0.0, KELVIN_MIN),
        (0.0, KELVIN_MIN),
        (subnormal, KELVIN_MIN),
        (f64::MIN_POSITIVE, KELVIN_MIN),
        (2476.0, KELVIN_MIN),
        (2500.0, KELVIN_MIN),
        (2_524.999_999_999_999_5, KELVIN_MIN),
        (2525.0, 2550),
        (3224.0, 3200),
        (3225.0, 3250),
        (4200.0, 4200),
        (4474.9, 4450),
        (4475.0, 4500),
        (4524.9, 4500),
        (4525.0, 4550),
        (6_474.999_999_999_999, 6450),
        (6475.0, KELVIN_MAX),
        (7000.0, KELVIN_MAX),
        (f64::MAX, KELVIN_MAX),
    ];
    for (raw, expected) in cases {
        assert_eq!(snap_kelvin_k(raw), expected, "raw={raw:?}");
    }
}

#[test]
fn brightness_and_kelvin_helpers_are_monotonic_and_idempotent() {
    let mut prev_b = 0_u8;
    for step in -80..=560 {
        let raw = f64::from(step) * 0.25;
        let clamped = clamp_brightness_pct(raw);
        assert!((BRIGHTNESS_MIN_PCT..=BRIGHTNESS_MAX_PCT).contains(&clamped));
        assert!(clamped >= prev_b, "brightness regressed at {raw}");
        assert_eq!(clamp_brightness_pct(f64::from(clamped)), clamped);
        prev_b = clamped;
    }

    let mut prev_k = 0_u16;
    for raw in (2000..=7000).step_by(25) {
        let snapped = snap_kelvin_k(f64::from(raw));
        assert!((KELVIN_MIN..=KELVIN_MAX).contains(&snapped));
        assert!(snapped.is_multiple_of(KELVIN_STEP));
        assert!(snapped >= prev_k, "kelvin regressed at {raw}");
        assert_eq!(snap_kelvin_k(f64::from(snapped)), snapped);
        prev_k = snapped;
    }
}

#[test]
fn nearest_kelvin_preset_handles_ties_extremes_and_membership() {
    let cases: [PresetCase; 18] = [
        (0, 3200),
        (1, 3200),
        (2500, 3200),
        (3200, 3200),
        (3699, 3200),
        (3700, 3200),
        (3701, 4200),
        (4200, 4200),
        (4699, 4200),
        (4700, 4200),
        (4701, 5200),
        (5200, 5200),
        (5849, 5200),
        (5850, 5200),
        (5851, 6500),
        (6500, 6500),
        (7000, 6500),
        (u16::MAX, 6500),
    ];
    for (kelvin, expected) in cases {
        assert_eq!(nearest_kelvin_preset(kelvin), expected, "kelvin={kelvin}");
    }

    let mut prev_p = 0_u16;
    for k in (0..=8000).step_by(10) {
        let p = nearest_kelvin_preset(k);
        assert!(is_kelvin_preset(p));
        assert!(p >= prev_p, "nearest_kelvin_preset regressed at {k}");
        prev_p = p;
    }

    let preset_count = (0..=7000_u16).filter(|&k| is_kelvin_preset(k)).count();
    assert_eq!(preset_count, KELVIN_PRESET_VALUES.len());
    for non_preset in [0, 2500, 3250, 4500, 6000, u16::MAX] {
        assert!(!is_kelvin_preset(non_preset));
    }
}

#[test]
fn empty_timer_cancel_is_idempotent_and_leak_free() {
    let slot = Rc::new(RefCell::new(None));
    let initial_strong = Rc::strong_count(&slot);

    for _ in 0..3 {
        cancel_timer_slot(&slot);
        assert!(slot.borrow().is_none());
        assert!(slot.try_borrow_mut().is_ok());
        assert_eq!(Rc::strong_count(&slot), initial_strong);
    }
}
