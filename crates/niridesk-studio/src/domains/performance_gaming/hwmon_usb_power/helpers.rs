//! Pure hardware filter and thermal severity labels. Privileged controls
//! translate typed outcomes in their individual cards, without forwarding
//! helper status strings to the UI.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{HwmonSensorReading, SensorCategory};

use crate::domains::BadgeKind;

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
