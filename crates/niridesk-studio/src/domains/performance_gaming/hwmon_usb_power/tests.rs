//! Pure-Rust unit tests for `performance_gaming::hwmon_usb_power`: single-language copy purity,
//! `HwmonFilter` category/RPM matrix, `classify_temp_severity` ULP/non-finite/extreme bounds, and
//! Canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace sanitization.
//!
//! - **What this file owns**: Headless, deterministic assertions for `HwmonFilter`,
//!   `classify_temp_severity`, `SensorCategory` labels,
//!   and static UI copy across `hwmon_card`, `usb_power_card`, `battery_section`, and `usb_section`.
//! - **Does NOT own**: Live GTK widget rendering, sysfs reads, or Polkit invocations.
//! - **Constraints**: Zero GTK display init, zero `env::set_var`, zero hardcoded host paths.

use std::collections::HashSet;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{HwmonSensorReading, SensorCategory};

use crate::domains::BadgeKind;
use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_error_text};

use super::helpers::{HwmonFilter, classify_temp_severity};

type SeverityExpect = (BadgeKind, &'static str, &'static str);
type SeverityCase = (f32, SensorCategory, BadgeKind, &'static str, &'static str, f64);
type CopyPair = (&'static str, &'static str);
type FilterExpect = (HwmonFilter, &'static str, &'static str);

const ALL_CATEGORIES: [SensorCategory; 5] = [
    SensorCategory::Cpu,
    SensorCategory::Gpu,
    SensorCategory::Storage,
    SensorCategory::Motherboard,
    SensorCategory::Other,
];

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

/// Total count of ASCII C0 (0x00..=0x1F) + DEL (0x7F) + Latin-1 C1 (0x80..=0x9F) control scalars.
const fn control_65_count() -> usize {
    let c0 = 0x1F_usize + 1;
    let del = 1_usize;
    let c1 = 0x9F_usize - 0x80_usize + 1;
    c0 + del + c1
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

fn all_65_control_chars() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

fn assert_clean_single_language(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "UI copy must not be empty for {loc:?}");
    assert_eq!(
        text,
        text.trim(),
        "UI copy must not have outer whitespace for {loc:?}: {text:?}"
    );
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "UI copy contains control/bidi char for {loc:?}: {text:?}"
    );
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language purity failed for {loc:?}: {text:?}"
    );
}

fn make_sensor(
    chip_name: &str,
    label: &str,
    category: SensorCategory,
    temp_c: Option<f32>,
    fan_rpm: Option<u32>,
) -> HwmonSensorReading {
    HwmonSensorReading {
        chip_name: chip_name.to_string(),
        label: label.to_string(),
        temp_c,
        fan_rpm,
        category,
    }
}

#[test]
fn compile_time_invariants_hold() {
    const { assert!(HwmonFilter::ALL.len() == 5) };
    const { assert!(ALL_CATEGORIES.len() == 5) };
    const { assert!(UiLocale::ALL.len() == 2) };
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
fn hwmon_usb_power_static_copy_obeys_strict_single_language_rules() {
    let static_pairs: &[CopyPair] = &[
        // hwmon_card.rs
        (
            "全系统 hwmon 温度与风扇矩阵",
            "Full-System hwmon Thermal & Fan Matrix",
        ),
        (
            "实时读取处理器、显卡、固态存储与主板芯片传感器温度与风扇转速。",
            "Inspect live CPU, GPU, NVMe storage, and motherboard thermal and fan RPM telemetry from hwmon.",
        ),
        ("探测中…", "Probing..."),
        ("刷新传感器", "Refresh"),
        (
            "正在后台采集全系统 hwmon 传感器数据…",
            "Collecting full-system hwmon sensor telemetry in the background...",
        ),
        (
            "当前环境未读取到可读的 hwmon 温度或风扇传感器（常见于虚拟机或受限驱动）。",
            "No readable hwmon temperature or fan sensors were found on this machine.",
        ),
        (
            "当前筛选分类下暂无传感器读数，可切换至「全部」查看。",
            "No sensors match this category; switch to All to view every detected sensor.",
        ),
        ("探测失败", "Probe Failed"),
        // usb_power_card.rs
        (
            "USB 省电、电池限充与电源键策略",
            "USB power, battery limits and power buttons",
        ),
        (
            "单独检查当前 USB 连接的省电策略。电池限充、电源键和合盖设置分别管理。",
            "Review USB power for a single connection. Manage battery limits, power buttons and lid actions separately.",
        ),
        // Battery, login and USB controls have independent widget fixtures.
    ];

    for loc in UiLocale::ALL {
        let mut filter_labels = HashSet::new();
        for f in HwmonFilter::ALL {
            let lbl = f.label(loc);
            assert_clean_single_language(loc, lbl);
            assert!(filter_labels.insert(lbl), "duplicate filter label: {lbl:?}");
        }

        for cat in ALL_CATEGORIES {
            assert_clean_single_language(loc, cat.label(loc.is_zh()));
            for temp in [f32::NAN, 40.0_f32, 76.0, 92.0] {
                let (_, sev, _) = classify_temp_severity(temp, cat, loc);
                assert_clean_single_language(loc, sev);
            }
        }

        for &(zh, en) in static_pairs {
            assert_clean_single_language(loc, tr(loc, zh, en));
        }
    }
}

#[test]
fn hwmon_filter_labels_and_category_rpm_matrix_cover_all_combinations() {
    let expected_labels: [FilterExpect; 5] = [
        (HwmonFilter::All, "全部", "All"),
        (HwmonFilter::Cpu, "CPU", "CPU"),
        (HwmonFilter::Gpu, "GPU", "GPU"),
        (HwmonFilter::Storage, "存储", "Storage"),
        (HwmonFilter::FansAndBoard, "风扇与主板", "Fans & Board"),
    ];
    for (filt, zh, en) in expected_labels {
        assert_eq!(filt.label(UiLocale::ZhCn), zh);
        assert_eq!(filt.label(UiLocale::EnUs), en);
    }

    // Exercise every (filter, category, fan_rpm) cell including 0 RPM and u32::MAX RPM.
    for cat in ALL_CATEGORIES {
        for fan_rpm in [None, Some(0), Some(1850), Some(u32::MAX)] {
            for temp_c in [None, Some(72.0), Some(f32::NAN)] {
                let sensor = make_sensor("chip", "label", cat, temp_c, fan_rpm);
                for filt in HwmonFilter::ALL {
                    let expected = match filt {
                        HwmonFilter::All => true,
                        HwmonFilter::Cpu => cat == SensorCategory::Cpu,
                        HwmonFilter::Gpu => cat == SensorCategory::Gpu,
                        HwmonFilter::Storage => cat == SensorCategory::Storage,
                        HwmonFilter::FansAndBoard => {
                            matches!(cat, SensorCategory::Motherboard | SensorCategory::Other)
                                || fan_rpm.is_some()
                        }
                    };
                    assert_eq!(
                        filt.matches(&sensor),
                        expected,
                        "mismatch for filt={filt:?} cat={cat:?} fan_rpm={fan_rpm:?} temp={temp_c:?}"
                    );
                }
            }
        }
    }

    // Hostile chip_name and label containing all 17 Bidi + 65 controls + 25 Unicode whitespace
    // must not affect HwmonFilter classification or panic.
    let mut hostile = String::new();
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(all_65_control_chars());
    hostile.extend(ALL_25_UNICODE_WHITESPACE);
    let hostile_nvme = make_sensor(&hostile, &hostile, SensorCategory::Storage, Some(72.0), None);
    assert!(HwmonFilter::All.matches(&hostile_nvme));
    assert!(HwmonFilter::Storage.matches(&hostile_nvme));
    assert!(!HwmonFilter::Cpu.matches(&hostile_nvme));
    assert!(!HwmonFilter::FansAndBoard.matches(&hostile_nvme));
}

#[test]
fn classify_temp_severity_handles_exact_ulp_and_category_thresholds() {
    let below = |t: f32| f32::from_bits(t.to_bits() - 1);
    let cases: &[SeverityCase] = &[
        // Storage uses stricter (70.0, 82.0) thresholds.
        (0.0, SensorCategory::Storage, BadgeKind::Ok, "正常", "Normal", 0.0),
        (52.5, SensorCategory::Storage, BadgeKind::Ok, "正常", "Normal", 0.5),
        (below(70.0), SensorCategory::Storage, BadgeKind::Ok, "正常", "Normal", f64::from(below(70.0) / 105.0)),
        (70.0, SensorCategory::Storage, BadgeKind::Warn, "温升注意", "Warm", f64::from(70.0_f32 / 105.0)),
        (below(82.0), SensorCategory::Storage, BadgeKind::Warn, "温升注意", "Warm", f64::from(below(82.0) / 105.0)),
        (82.0, SensorCategory::Storage, BadgeKind::Err, "高温告警", "Critical", f64::from(82.0_f32 / 105.0)),
        (105.0, SensorCategory::Storage, BadgeKind::Err, "高温告警", "Critical", 1.0),
        (150.0, SensorCategory::Storage, BadgeKind::Err, "高温告警", "Critical", 1.0),
        // Non-Storage categories use (75.0, 90.0) thresholds.
        (72.0, SensorCategory::Cpu, BadgeKind::Ok, "正常", "Normal", f64::from(72.0_f32 / 105.0)),
        (below(75.0), SensorCategory::Cpu, BadgeKind::Ok, "正常", "Normal", f64::from(below(75.0) / 105.0)),
        (75.0, SensorCategory::Gpu, BadgeKind::Warn, "温升注意", "Warm", f64::from(75.0_f32 / 105.0)),
        (below(90.0), SensorCategory::Motherboard, BadgeKind::Warn, "温升注意", "Warm", f64::from(below(90.0) / 105.0)),
        (90.0, SensorCategory::Other, BadgeKind::Err, "高温告警", "Critical", f64::from(90.0_f32 / 105.0)),
    ];

    for &(temp, cat, expected_kind, zh, en, expected_frac) in cases {
        let (k_zh, lbl_zh, f_zh) = classify_temp_severity(temp, cat, UiLocale::ZhCn);
        let (k_en, lbl_en, f_en) = classify_temp_severity(temp, cat, UiLocale::EnUs);
        assert_eq!((k_zh, lbl_zh), (expected_kind, zh), "temp={temp} cat={cat:?}");
        assert_eq!((k_en, lbl_en), (expected_kind, en), "temp={temp} cat={cat:?}");
        assert!((f_zh - expected_frac).abs() < 1e-12, "temp={temp} frac={f_zh}");
        assert_eq!(f_zh.to_bits(), f_en.to_bits(), "locale must not alter fraction");
    }

    // Monotonicity across ascending finite grid.
    let grid = [
        -100.0_f32, -1.0, -0.0, 0.0, 25.0, 69.9, 70.0, 74.9, 75.0, 81.9, 82.0, 89.9, 90.0, 105.0,
        150.0, f32::MAX,
    ];
    for cat in ALL_CATEGORIES {
        let mut prev = -1.0_f64;
        for t in grid {
            let (_, _, frac) = classify_temp_severity(t, cat, UiLocale::EnUs);
            assert!(frac.is_finite() && (0.0..=1.0).contains(&frac));
            assert!(frac >= prev, "non-monotonic fraction for {cat:?} at {t}");
            prev = frac;
        }
    }
}

#[test]
fn classify_temp_severity_guards_non_finite_and_extreme_floats() {
    let non_finite: [f32; 6] = [
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7FC0_0001), // quiet NaN with payload
        f32::from_bits(0xFFC0_1234), // negative NaN with payload
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];
    for bad in non_finite {
        for cat in ALL_CATEGORIES {
            let (k_zh, l_zh, f_zh) = classify_temp_severity(bad, cat, UiLocale::ZhCn);
            let (k_en, l_en, f_en) = classify_temp_severity(bad, cat, UiLocale::EnUs);
            assert_eq!((k_zh, l_zh), (BadgeKind::Neutral, "无效"));
            assert_eq!((k_en, l_en), (BadgeKind::Neutral, "Invalid"));
            assert_eq!(f_zh.to_bits(), 0.0_f64.to_bits());
            assert_eq!(f_en.to_bits(), 0.0_f64.to_bits());
        }
    }

    // Extreme finite values and subnormals clamp cleanly into [0.0, 1.0].
    let extremes: [(f32, SeverityExpect, f64); 6] = [
        (f32::MIN, (BadgeKind::Ok, "正常", "Normal"), 0.0),
        (-f32::MIN_POSITIVE, (BadgeKind::Ok, "正常", "Normal"), 0.0),
        (-f32::from_bits(1), (BadgeKind::Ok, "正常", "Normal"), 0.0),
        (f32::from_bits(1), (BadgeKind::Ok, "正常", "Normal"), 0.0),
        (f32::MIN_POSITIVE, (BadgeKind::Ok, "正常", "Normal"), f64::from(f32::MIN_POSITIVE / 105.0)),
        (f32::MAX, (BadgeKind::Err, "高温告警", "Critical"), 1.0),
    ];
    for (temp, (kind, zh, en), expected_frac) in extremes {
        let (k_zh, l_zh, f_zh) = classify_temp_severity(temp, SensorCategory::Cpu, UiLocale::ZhCn);
        let (k_en, l_en, f_en) = classify_temp_severity(temp, SensorCategory::Cpu, UiLocale::EnUs);
        assert_eq!((k_zh, l_zh), (kind, zh));
        assert_eq!((k_en, l_en), (kind, en));
        assert_eq!(f_zh, expected_frac);
        assert_eq!(f_en, expected_frac);
    }

    // Negative zero is finite; verify clamp keeps value == 0.0 and non-NaN.
    let (k, _, f_neg0) = classify_temp_severity(-0.0_f32, SensorCategory::Cpu, UiLocale::EnUs);
    assert_eq!(k, BadgeKind::Ok);
    assert!(f_neg0.is_finite() && f_neg0 == 0.0);
    // NOTE: In IEEE 754 Rust, `(-0.0_f32 / 105.0).clamp(0.0, 1.0)` yields `+0.0` in LLVM/rustc;
    // keep asserting non-negative sign bit only if future helpers replace `clamp`.
    assert!(f_neg0.is_sign_positive() || f_neg0 == 0.0);
}

#[test]
fn error_sanitization_covers_all_controls_bidi_and_unicode_whitespace() {
    let mut hostile = String::from("alpha");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("beta");
    hostile.extend(all_65_control_chars());
    hostile.push_str("gamma");
    hostile.extend(ALL_25_UNICODE_WHITESPACE);
    hostile.push_str("delta");
    assert_eq!(sanitize_error_text(&hostile, 200), "alphabeta gamma delta");
}

#[test]
fn controls_and_invisible_only_messages_are_empty() {
    let raw = ALL_17_BIDI_CHARS
        .into_iter()
        .chain(all_65_control_chars())
        .chain(ALL_25_UNICODE_WHITESPACE)
        .collect::<String>();
    for details in ["", " ", &raw] {
        assert!(sanitize_error_text(details, 200).is_empty());
    }
}

#[test]
fn error_sanitization_respects_utf8_boundaries_and_exact_caps() {
    assert_eq!(sanitize_error_text(&"v".repeat(200), 200), "v".repeat(200));
    assert_eq!(sanitize_error_text(&"v".repeat(201), 200), format!("{}…", "v".repeat(199)));
    for unit in ["错误 ", "🧪", "e\u{0301}", "👨\u{200D}👩\u{200D}👧\u{200D}👦"] {
        let detail = sanitize_error_text(&unit.repeat(220), 200);
        assert!(detail.chars().count() <= 200);
        assert!(detail.ends_with('…'));
        assert!(!detail.ends_with(" …"));
        assert!(!detail.contains('\u{200D}'));
    }
}
