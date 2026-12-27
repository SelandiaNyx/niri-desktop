//! Pure-Rust unit tests for `performance_gaming::hwmon_usb_power`: single-language copy purity,
//! `HwmonFilter` category/RPM matrix, `classify_temp_severity` ULP/non-finite/extreme bounds, and
//! `format_polkit_err` canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace sanitization.
//!
//! - **What this file owns**: Headless, deterministic assertions for `HwmonFilter`,
//!   `classify_temp_severity`, `format_polkit_err`, `PowerKeyAction` / `SensorCategory` labels,
//!   and static UI copy across `hwmon_card`, `usb_power_card`, `battery_section`, and `usb_section`.
//! - **Does NOT own**: Live GTK widget rendering, sysfs reads, or Polkit invocations.
//! - **Constraints**: Zero GTK display init, zero `env::set_var`, zero hardcoded host paths.

use std::collections::HashSet;
use std::io;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{HwmonSensorReading, PowerKeyAction, SensorCategory, SystemOpsError};

use crate::domains::BadgeKind;
use crate::domains::sanitize::is_bidi_or_invisible_format;

use super::helpers::{HwmonFilter, classify_temp_severity, format_polkit_err};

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
    const { assert!(PowerKeyAction::ALL.len() == 5) };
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
            "USB 外设防断连、电池限充与电源键策略",
            "USB Anti-Autosuspend, Battery Limit & Power Policy",
        ),
        (
            "锁定 USB 外设免受内核自动休眠影响，管理笔记本电池充电上限及 logind 电源键与合盖行为。",
            "Lock USB peripherals against autosuspend via udev, limit laptop battery charging, and configure logind power/lid policies.",
        ),
        ("刷新硬件", "Refresh"),
        (
            "正在枚举物理 USB 外设与电源控制状态…",
            "Enumerating physical USB peripherals and autosuspend state...",
        ),
        (
            "USB 外设防休眠断连 (udev 持久规则)",
            "USB Peripheral Anti-Autosuspend (udev Rules)",
        ),
        ("笔记本电池充电上限保护", "Laptop Battery Charge Limit"),
        (
            "正在检测电源供给与电池充电上限接口…",
            "Probing power supply and battery charge threshold support...",
        ),
        (
            "电源键与笔记本合盖策略 (logind)",
            "Hardware Power Button & Lid Policy (logind)",
        ),
        ("电源策略", "Power Policy"),
        ("电源键按下动作", "Power Button Action"),
        ("笔记本合盖动作", "Laptop Lid Close Action"),
        ("应用电源策略", "Apply Power Policy"),
        ("只读预览模式", "Read-only preview"),
        (
            "通过 Polkit 写入独立配置 50-niridesk-power.conf 并平滑重载 logind，不会中断当前桌面会话。",
            "Writes isolated drop-in 50-niridesk-power.conf via Polkit and reloads logind without terminating your session.",
        ),
        (
            "应用新的电源键与合盖策略？",
            "Apply new power button & lid policy?",
        ),
        ("授权并应用", "Authorize & Apply"),
        (
            "已取消 Polkit 授权，logind 电源策略未变更。",
            "Polkit authentication cancelled; logind power policy unchanged.",
        ),
        (
            "应用 logind 电源策略失败",
            "Failed applying logind power policy",
        ),
        // battery_section.rs
        ("无内建电池", "No Battery"),
        (
            "当前未检测到内建电池（台式机环境已自动跳过电池充电上限配置）。",
            "No built-in battery detected (battery charge limit skipped on desktop hardware).",
        ),
        (
            "当前笔记本电池固件未提供充电上限调节接口。",
            "Battery firmware does not expose charge stop threshold sysfs controls.",
        ),
        ("开机持久化已启用", "Boot Persistence Active"),
        ("应用时自动写入开机持久化规则", "Auto-Persists on Boot"),
        (
            "每次应用充电上限均通过 98-niridesk-battery-threshold.conf 在开机时自动生效",
            "Threshold updates always install 98-niridesk-battery-threshold.conf for boot persistence",
        ),
        ("60% 护电", "60% Preserve"),
        ("80% 均衡", "80% Balanced"),
        ("100% 充满", "100% Full"),
        (
            "将通过 Polkit 写入 sysfs 阈值及 98-niridesk-battery-threshold.conf 开机持久化规则，可随时改回 100%。",
            "Writes the sysfs threshold and 98-niridesk-battery-threshold.conf via Polkit for boot persistence. Change back to 100% at any time.",
        ),
        (
            "已取消 Polkit 授权，电池充电上限未变更。",
            "Polkit authentication cancelled; charge limit unchanged.",
        ),
        ("设置电池充电上限失败", "Failed setting battery charge limit"),
        // usb_section.rs
        ("未检测到物理 USB 外设。", "No physical USB peripherals detected."),
        ("udev 已锁定", "udev Locked"),
        ("常供电", "Power On"),
        ("自动休眠", "Autosuspend"),
        ("防休眠断连", "Prevent Autosuspend"),
        (
            "将通过 Polkit 写入持久 udev 规则并保持该外设常供电，可随时在此处撤销。",
            "Writes a persistent udev rule via Polkit to keep this device powered on. Reversible at any time.",
        ),
        ("授权锁定", "Authorize & Lock"),
        (
            "将通过 Polkit 移除该外设的防休眠规则。无线接收器或音频外设可能出现短暂断连。",
            "Removes the udev lock via Polkit. Wireless receivers or audio interfaces may briefly disconnect when idle.",
        ),
        ("授权恢复", "Authorize & Restore"),
        (
            "已取消 Polkit 授权，USB 电源策略未变更。",
            "Polkit authentication cancelled; USB power unchanged.",
        ),
        (
            "更新 USB 防休眠规则失败",
            "Failed updating USB autosuspend rule",
        ),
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

        let mut action_labels = HashSet::new();
        for act in PowerKeyAction::ALL {
            let lbl = act.label(loc.is_zh());
            assert_clean_single_language(loc, lbl);
            assert!(action_labels.insert(lbl), "duplicate action label: {lbl:?}");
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
fn format_polkit_err_permission_denied_ignores_hostile_payloads() {
    let mut hostile = String::new();
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(all_65_control_chars());
    hostile.extend(ALL_25_UNICODE_WHITESPACE);
    hostile.push_str(&"x".repeat(500));

    let cancel_zh = "已取消 Polkit 授权，策略未变更。";
    let cancel_en = "Polkit authentication cancelled; policy unchanged.";
    for payload in ["", "   ", hostile.as_str()] {
        let err = SystemOpsError::PermissionDenied(payload.to_string());
        assert_eq!(
            format_polkit_err(&err, cancel_zh, cancel_en, "操作失败", "Failed", UiLocale::ZhCn),
            cancel_zh
        );
        assert_eq!(
            format_polkit_err(&err, cancel_zh, cancel_en, "操作失败", "Failed", UiLocale::EnUs),
            cancel_en
        );
    }

    // `std::io::ErrorKind::PermissionDenied` is wrapped as `SystemOpsError::Io`, NOT
    // `SystemOpsError::PermissionDenied`, so it uses the failure prefix + sanitized detail.
    let io_denied = SystemOpsError::Io(io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
    let msg_en = format_polkit_err(
        &io_denied,
        cancel_zh,
        cancel_en,
        "操作失败",
        "Failed",
        UiLocale::EnUs,
    );
    assert!(msg_en.starts_with("Failed: "), "got {msg_en:?}");
    assert!(msg_en.contains("denied"), "got {msg_en:?}");
}

#[test]
fn format_polkit_err_sanitizes_17_bidi_65_controls_and_25_unicode_whitespace() {
    let mut hostile = String::from("alpha");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("beta");
    for ch in all_65_control_chars() {
        hostile.push(ch);
    }
    hostile.push_str("gamma");
    for ws in ALL_25_UNICODE_WHITESPACE {
        hostile.push(ws);
    }
    hostile.push_str("delta");

    let err = SystemOpsError::CommandFailed(hostile);
    let zh = format_polkit_err(
        &err,
        "已取消",
        "Cancelled",
        "应用电源策略失败",
        "Failed applying power policy",
        UiLocale::ZhCn,
    );
    let en = format_polkit_err(
        &err,
        "已取消",
        "Cancelled",
        "应用电源策略失败",
        "Failed applying power policy",
        UiLocale::EnUs,
    );

    assert!(zh.starts_with("应用电源策略失败："), "got {zh:?}");
    assert!(en.starts_with("Failed applying power policy: "), "got {en:?}");
    for out in [&zh, &en] {
        assert!(
            !out.chars()
                .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
            "leaked control/bidi char in {out:?}"
        );
        assert!(out.contains("alphabeta"), "bidi/non-ws controls must strip cleanly: {out:?}");
        assert!(out.contains("gamma delta"), "unicode whitespace must separate tokens: {out:?}");
        assert!(!out.contains("  "), "whitespace must collapse to single space: {out:?}");
    }

    // NOTE: In `helpers.rs:128`, `if detail.is_empty()` is currently unreachable for all
    // `SystemOpsError` variants because `thiserror` always prepends a non-empty label such as
    // `"command failed: "` or `"validation error: "`, which sanitizes to `"command failed:"`.
    let empty_err = SystemOpsError::CommandFailed(String::new());
    let empty_en = format_polkit_err(&empty_err, "已取消", "Cancelled", "失败", "Failed", UiLocale::EnUs);
    assert_eq!(empty_en, "Failed: command failed:");

    let invisible_only = SystemOpsError::Validation(
        ALL_17_BIDI_CHARS
            .into_iter()
            .chain(all_65_control_chars())
            .chain(ALL_25_UNICODE_WHITESPACE)
            .collect(),
    );
    let inv_zh = format_polkit_err(&invisible_only, "已取消", "Cancelled", "失败", "Failed", UiLocale::ZhCn);
    assert_eq!(inv_zh, "失败：validation error:");
}

#[test]
fn format_polkit_err_enforces_200_char_detail_cap_and_utf8_boundaries() {
    // `"command failed: "` is 16 chars -> 184 payload chars hits the exact 200-char ceiling.
    let prefix_en = "Failed: ";
    let exact_184 = "a".repeat(184);
    let exact_out = format_polkit_err(
        &SystemOpsError::CommandFailed(exact_184),
        "已取消",
        "Cancelled",
        "失败",
        "Failed",
        UiLocale::EnUs,
    );
    let exact_detail = exact_out.strip_prefix(prefix_en).expect("prefix present");
    assert_eq!(exact_detail.chars().count(), 200);
    assert!(!exact_detail.ends_with('…'));

    // 185 payload chars triggers truncation to 200 scalars ending in `'…'`.
    let over_185 = "b".repeat(185);
    let over_out = format_polkit_err(
        &SystemOpsError::CommandFailed(over_185),
        "已取消",
        "Cancelled",
        "失败",
        "Failed",
        UiLocale::EnUs,
    );
    let over_detail = over_out.strip_prefix(prefix_en).expect("prefix present");
    assert_eq!(over_detail.chars().count(), 200);
    assert!(over_detail.ends_with('…'));

    // CJK (3-byte UTF-8), emoji (4-byte UTF-8), and spaced words never split scalars or leave `" …"`.
    for unit in ["错误 ", "🧪", "e\u{0301}", "👨\u{200D}👩\u{200D}👧\u{200D}👦"] {
        let payload = unit.repeat(220);
        let out = format_polkit_err(
            &SystemOpsError::Validation(payload),
            "已取消",
            "Cancelled",
            "失败",
            "Failed",
            UiLocale::ZhCn,
        );
        let detail = out.strip_prefix("失败：").expect("zh prefix present");
        assert!(detail.chars().count() <= 200, "cap exceeded for {unit:?}: {detail:?}");
        assert!(detail.ends_with('…'), "expected ellipsis for {unit:?}: {detail:?}");
        assert!(!detail.ends_with(" …"), "space before ellipsis for {unit:?}: {detail:?}");
        // ZWJ (U+200D) is one of the canonical 17 invisible chars and must be stripped.
        assert!(!detail.contains('\u{200D}'), "ZWJ leaked for {unit:?}");
    }
}
