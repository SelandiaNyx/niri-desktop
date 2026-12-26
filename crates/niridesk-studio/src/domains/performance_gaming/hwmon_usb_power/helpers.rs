//! Shared types, thermal severity classifier, probe snapshot, and Polkit error formatter for
//! `performance_gaming::hwmon_usb_power` (and sibling `power_endurance_ui` / `wireless_battery`).
//!
//! - **What this file owns**: `RefreshSlot`, `RefreshWeakSlot`, [`HwmonFilter`],
//!   [`classify_temp_severity`], `UsbPowerSnapshot`, `probe_usb_power_snapshot`, and
//!   `format_polkit_err` (with canonical 17-char Bidi/control whitespace-first sanitization).
//! - **Does NOT own**: GTK card builders (`hwmon_card.rs`, `usb_power_card.rs`, `usb_section.rs`,
//!   `battery_section.rs`).
//! - **Safety boundaries**: Pure classification and read-only sysfs snapshot collection.

use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BATTERY_THRESHOLD_TMPFILES_PATH, HwmonSensorReading, PowerHardwareStatus, SensorCategory,
    SystemOpsError, UsbPeripheralInfo, probe_power_hardware_status, probe_usb_peripherals,
};

use crate::domains::BadgeKind;

pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type RefreshWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// UI filter category for `"perf-hwmon-matrix"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwmonFilter {
    All,
    Cpu,
    Gpu,
    Storage,
    FansAndBoard,
}

impl HwmonFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Cpu,
        Self::Gpu,
        Self::Storage,
        Self::FansAndBoard,
    ];

    pub fn label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::All => tr(loc, "全部", "All"),
            Self::Cpu => tr(loc, "CPU", "CPU"),
            Self::Gpu => tr(loc, "GPU", "GPU"),
            Self::Storage => tr(loc, "存储", "Storage"),
            Self::FansAndBoard => tr(loc, "风扇与主板", "Fans & Board"),
        }
    }

    pub fn matches(self, sensor: &HwmonSensorReading) -> bool {
        match self {
            Self::All => true,
            Self::Cpu => sensor.category == SensorCategory::Cpu,
            Self::Gpu => sensor.category == SensorCategory::Gpu,
            Self::Storage => sensor.category == SensorCategory::Storage,
            Self::FansAndBoard => {
                matches!(
                    sensor.category,
                    SensorCategory::Motherboard | SensorCategory::Other
                ) || sensor.fan_rpm.is_some()
            }
        }
    }
}

/// Thermal severity classification for a temperature reading (`°C`).
/// Guards non-finite inputs so `gtk4::ProgressBar::set_fraction` never receives `NaN`.
pub fn classify_temp_severity(
    temp_c: f32,
    category: SensorCategory,
    loc: UiLocale,
) -> (BadgeKind, &'static str, f64) {
    if !temp_c.is_finite() {
        return (BadgeKind::Neutral, tr(loc, "无效", "Invalid"), 0.0);
    }
    let (warn_c, crit_c) = if category == SensorCategory::Storage {
        (70.0_f32, 82.0_f32)
    } else {
        (75.0_f32, 90.0_f32)
    };
    let frac = f64::from((temp_c / 105.0).clamp(0.0, 1.0));
    if temp_c >= crit_c {
        (BadgeKind::Err, tr(loc, "高温告警", "Critical"), frac)
    } else if temp_c >= warn_c {
        (BadgeKind::Warn, tr(loc, "温升注意", "Warm"), frac)
    } else {
        (BadgeKind::Ok, tr(loc, "正常", "Normal"), frac)
    }
}

#[derive(Debug, Clone)]
pub(super) struct UsbPowerSnapshot {
    pub(super) usb_devices: Vec<UsbPeripheralInfo>,
    pub(super) power_hw: PowerHardwareStatus,
    pub(super) battery_persisted_conf: bool,
}

pub(super) fn probe_usb_power_snapshot() -> UsbPowerSnapshot {
    UsbPowerSnapshot {
        usb_devices: probe_usb_peripherals(),
        power_hw: probe_power_hardware_status(),
        battery_persisted_conf: Path::new(BATTERY_THRESHOLD_TMPFILES_PATH).is_file(),
    }
}

/// Maximum characters preserved from an untrusted Polkit error payload in toast/tooltip copy.
const MAX_POLKIT_ERR_CHARS: usize = 200;

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark, zero-width, word
/// joiner, and BOM format characters that can reorder or conceal glyphs in single-line UI text.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Whitespace-first, in-loop bounded canonical 17-char Bidi/control sanitizer for error text:
/// 1. Collapse `\r`, `\n`, `\t`, and Unicode whitespace into single ASCII `' '` *before*
///    `char::is_control()` so line breaks and tabs never fuse adjacent tokens.
/// 2. Strip remaining control characters and the canonical 17 Bidi/BOM/ZWSP format characters.
/// 3. Bound output length inside the loop to `max_chars` (reserving `'…'` on truncation).
fn sanitize_polkit_err_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace (including \r, \n, \t, NBSP) BEFORE is_control() so line breaks
        // separate tokens cleanly instead of fusing them together.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(in crate::domains::performance_gaming) fn format_polkit_err(
    err: &SystemOpsError,
    cancel_zh: &'static str,
    cancel_en: &'static str,
    fail_zh: &'static str,
    fail_en: &'static str,
    loc: UiLocale,
) -> String {
    match err {
        SystemOpsError::PermissionDenied(_) => tr(loc, cancel_zh, cancel_en).to_string(),
        other => {
            let detail = sanitize_polkit_err_text(&other.to_string(), MAX_POLKIT_ERR_CHARS);
            let prefix = tr(loc, fail_zh, fail_en);
            if detail.is_empty() {
                prefix.to_string()
            } else {
                match loc {
                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                }
            }
        }
    }
}
