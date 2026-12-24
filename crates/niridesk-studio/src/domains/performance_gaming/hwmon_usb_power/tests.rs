//! Unit tests for `performance_gaming::hwmon_usb_power` single-language copy and severity
//! filter thresholds.
//!
//! - **What this file owns**: Pure headless assertions for `HwmonFilter`,
//!   `classify_temp_severity`, `PowerKeyAction` labels, and card static copy.
//! - **Safety boundaries**: Zero GTK initialization, sysfs reads, or Polkit calls.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{HwmonSensorReading, PowerKeyAction, SensorCategory};

use crate::domains::BadgeKind;

use super::helpers::{HwmonFilter, classify_temp_severity};

#[test]
fn hwmon_usb_power_static_copy_obeys_strict_single_language_rules() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for f in HwmonFilter::ALL {
            assert_eq!(
                validate_single_language_copy(loc, f.label(loc)),
                Ok(()),
                "filter label failed ({loc:?}): {:?}",
                f.label(loc)
            );
        }
        for cat in [
            SensorCategory::Cpu,
            SensorCategory::Gpu,
            SensorCategory::Storage,
            SensorCategory::Motherboard,
            SensorCategory::Other,
        ] {
            let lbl = cat.label(loc.is_zh());
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            for temp in [40.0_f32, 76.0, 92.0] {
                let (_, sev, _) = classify_temp_severity(temp, cat, loc);
                assert_eq!(validate_single_language_copy(loc, sev), Ok(()));
            }
        }
        for act in PowerKeyAction::ALL {
            let lbl = act.label(loc.is_zh());
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }

        let strings = [
            tr(
                loc,
                "全系统 hwmon 温度与风扇矩阵",
                "Full-System hwmon Thermal & Fan Matrix",
            ),
            tr(
                loc,
                "实时读取处理器、显卡、固态存储与主板芯片传感器温度与风扇转速。",
                "Inspect live CPU, GPU, NVMe storage, and motherboard thermal and fan RPM telemetry from hwmon.",
            ),
            tr(
                loc,
                "USB 外设防断连、电池限充与电源键策略",
                "USB Anti-Autosuspend, Battery Limit & Power Policy",
            ),
            tr(
                loc,
                "锁定 USB 外设免受内核自动休眠影响，管理笔记本电池充电上限及 logind 电源键与合盖行为。",
                "Lock USB peripherals against autosuspend via udev, limit laptop battery charging, and configure logind power/lid policies.",
            ),
            tr(
                loc,
                "USB 外设防休眠断连 (udev 持久规则)",
                "USB Peripheral Anti-Autosuspend (udev Rules)",
            ),
            tr(loc, "防休眠断连", "Prevent Autosuspend"),
            tr(loc, "udev 已锁定", "udev Locked"),
            tr(loc, "常供电", "Power On"),
            tr(loc, "自动休眠", "Autosuspend"),
            tr(loc, "笔记本电池充电上限保护", "Laptop Battery Charge Limit"),
            tr(
                loc,
                "当前未检测到内建电池（台式机环境已自动跳过电池充电上限配置）。",
                "No built-in battery detected (battery charge limit skipped on desktop hardware).",
            ),
            tr(loc, "开机持久化已启用", "Boot Persistence Active"),
            tr(
                loc,
                "电源键与笔记本合盖策略 (logind)",
                "Hardware Power Button & Lid Policy (logind)",
            ),
            tr(loc, "电源键按下动作：", "Power Button Action:"),
            tr(loc, "笔记本合盖动作：", "Laptop Lid Close Action:"),
            tr(loc, "应用电源策略", "Apply Power Policy"),
            tr(
                loc,
                "通过 Polkit 写入独立配置 50-niridesk-power.conf 并平滑重载 logind，不会中断当前桌面会话。",
                "Writes isolated drop-in 50-niridesk-power.conf via Polkit and reloads logind without terminating your session.",
            ),
        ];
        for s in strings {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy failed ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn hwmon_filter_and_severity_thresholds_work_as_expected() {
    let nvme = HwmonSensorReading {
        chip_name: "nvme".into(),
        label: "Composite".into(),
        temp_c: Some(72.0),
        fan_rpm: None,
        category: SensorCategory::Storage,
    };
    let cpu = HwmonSensorReading {
        chip_name: "coretemp".into(),
        label: "Package id 0".into(),
        temp_c: Some(72.0),
        fan_rpm: None,
        category: SensorCategory::Cpu,
    };
    let gpu_fan = HwmonSensorReading {
        chip_name: "amdgpu".into(),
        label: "fan1".into(),
        temp_c: None,
        fan_rpm: Some(1850),
        category: SensorCategory::Gpu,
    };

    assert_eq!(
        classify_temp_severity(72.0, SensorCategory::Storage, UiLocale::EnUs).0,
        BadgeKind::Warn
    );
    assert_eq!(
        classify_temp_severity(72.0, SensorCategory::Cpu, UiLocale::EnUs).0,
        BadgeKind::Ok
    );
    assert!(HwmonFilter::All.matches(&nvme));
    assert!(HwmonFilter::Storage.matches(&nvme));
    assert!(!HwmonFilter::Cpu.matches(&nvme));
    assert!(HwmonFilter::Cpu.matches(&cpu));
    assert!(HwmonFilter::Gpu.matches(&gpu_fan));
    // Fans are also shown under Fans & Board even when mounted on a GPU/CPU hwmon chip.
    assert!(HwmonFilter::FansAndBoard.matches(&gpu_fan));
}
