//! Pure presentation helpers for passive device metadata and confirmed
//! mouse operations. No worker may select a replacement by VID/PID or path.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, BatteryStatus, HidrawDeviceInfo, KnownDriver, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_IDLE_SECS, RgbError, RgbMode, probe::ControlTarget,
};

use crate::domains::BadgeKind;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_rgb_display_text;

pub(super) const RAZER_DPI_PRESETS: [u16; 5] = [400, 800, 1600, 3200, 6400];
pub(super) const DEFAULT_ENE_ARGB_LEDS: u8 = 16;
const RGB_DISPLAY_MAX_CHARS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArgbColorSource {
    ThemeAccent,
    ThemeSecondary,
    WarmWhite,
}

/// Only the already verified target, access status and short display copy
/// cross the worker boundary. A HID event may include the serial number
/// or physical address of an entirely unrelated keyboard or security key.
pub(super) struct Mouse {
    pub target: ControlTarget,
    pub access: AccessStatus,
    pub badge: (BadgeKind, String, String),
}

pub(super) struct MouseScan {
    pub detected: bool,
    pub summary: (BadgeKind, String),
    pub mice: Vec<Mouse>,
}

impl MouseScan {
    pub fn from_devices(devices: Vec<HidrawDeviceInfo>, loc: UiLocale) -> Self {
        let detected = devices
            .iter()
            .any(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed);
        let summary = format_rgb_summary_badge(Some(&devices), loc);
        let mice = eligible_mice(&devices)
            .into_iter()
            .filter_map(|device| {
                Some(Mouse {
                    target: device.control.clone()?,
                    access: device.permissions.status,
                    badge: format_razer_status_badge(Some(device), loc),
                })
            })
            .collect();
        Self {
            detected,
            summary,
            mice,
        }
    }
}

/// A cached or deserialized status has no live capability. Do not display a
/// successful authorization merely because permissions read as rw.
pub(super) fn eligible_mice(devices: &[HidrawDeviceInfo]) -> Vec<&HidrawDeviceInfo> {
    devices
        .iter()
        .filter(|d| {
            d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed
                && d.is_control_interface
                && d.control
                    .as_ref()
                    .is_some_and(|target| target.driver() == d.driver)
        })
        .collect()
}

pub(super) fn format_rgb_summary_badge(
    devices: Option<&[HidrawDeviceInfo]>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    let Some(devices) = devices else {
        return (
            BadgeKind::Neutral,
            tr(locale, "正在检测外设…", "Checking devices…").into(),
        );
    };
    let count = eligible_mice(devices).len();
    if count == 0 {
        return (
            BadgeKind::Neutral,
            tr(locale, "未确认鼠标接口", "No verified mouse").into(),
        );
    }
    let label = match locale {
        UiLocale::ZhCn => format!("{count} 个鼠标接口"),
        UiLocale::EnUs => format!(
            "{count} mouse {}",
            if count == 1 {
                "interface"
            } else {
                "interfaces"
            }
        ),
    };
    (BadgeKind::Neutral, label)
}

pub(super) fn format_razer_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    let Some(device) = dev else {
        return (
            BadgeKind::Neutral,
            tr(locale, "不可用", "Unavailable").into(),
            tr(locale, "未选择设备。", "No device selected.").into(),
        );
    };
    let path = sanitize_rgb_display_text(
        &device.dev_path.display().to_string(),
        RGB_DISPLAY_MAX_CHARS,
    );
    let (kind, label) = match device.permissions.status {
        AccessStatus::ReadWrite => (BadgeKind::Ok, tr(locale, "可读写", "Read and write")),
        AccessStatus::ReadOnly => (BadgeKind::Warn, tr(locale, "仅可读", "Read only")),
        AccessStatus::RootOnlyNeedsUdev => {
            (BadgeKind::Warn, tr(locale, "无访问权限", "Access denied"))
        }
        AccessStatus::MissingNode => (
            BadgeKind::Neutral,
            tr(locale, "节点不可用", "Node unavailable"),
        ),
    };
    (kind, label.to_string(), format!("{label} · {path}"))
}

pub(super) fn format_razer_battery_badge(
    battery: Option<BatteryStatus>,
    access: Option<AccessStatus>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    if let Some(b) = battery {
        let kind = if b.charging || b.percent >= 25 {
            BadgeKind::Ok
        } else if b.percent >= 10 {
            BadgeKind::Warn
        } else {
            BadgeKind::Err
        };
        let text = match (b.charging, locale) {
            (true, UiLocale::ZhCn) => format!("电量 {}% · 充电中", b.percent),
            (false, UiLocale::ZhCn) => format!("电量 {}%", b.percent),
            (true, UiLocale::EnUs) => format!("Battery {}% · Charging", b.percent),
            (false, UiLocale::EnUs) => format!("Battery {}%", b.percent),
        };
        return (kind, text);
    }
    match access {
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly) => (
            BadgeKind::Neutral,
            tr(locale, "电量不可读", "Battery inaccessible").to_string(),
        ),
        Some(AccessStatus::ReadWrite) => (
            BadgeKind::Neutral,
            tr(locale, "电量：待读取", "Battery: Unread").to_string(),
        ),
        Some(AccessStatus::MissingNode) | None => (
            BadgeKind::Neutral,
            tr(locale, "电量：不可用", "Battery: Unavailable").to_string(),
        ),
    }
}

pub(super) fn razer_udev_permission_hint(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "此接口需要读写权限才能查询电量。当前会话权限不足，系统权限未更改。权限变化后可重新扫描。",
        "A battery query requires read and write access to this interface. Your session lacks access. No permissions changed. Rescan after access changes.",
    )
}

pub(super) fn format_idle_sleep_label(secs: u16, locale: UiLocale) -> String {
    let clamped = secs.clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
    if clamped.is_multiple_of(60) {
        let mins = clamped / 60;
        match locale {
            UiLocale::ZhCn => format!("{clamped}s（{mins} 分钟）"),
            UiLocale::EnUs => format!("{clamped}s ({mins}m)"),
        }
    } else {
        format!("{clamped}s")
    }
}

pub(super) fn format_rgb_mode_label(mode: RgbMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (RgbMode::Static, UiLocale::ZhCn) => "静态常亮",
        (RgbMode::Breath, UiLocale::ZhCn) => "呼吸灯效",
        (RgbMode::Off, UiLocale::ZhCn) => "关闭灯光",
        (RgbMode::Direct, UiLocale::ZhCn) => "直连流式",
        (RgbMode::Static, UiLocale::EnUs) => "Static",
        (RgbMode::Breath, UiLocale::EnUs) => "Breath",
        (RgbMode::Off, UiLocale::EnUs) => "Off",
        (RgbMode::Direct, UiLocale::EnUs) => "Direct",
    }
}

pub(super) fn format_rgb_error_copy(err: &RgbError, locale: UiLocale) -> String {
    match err {
        RgbError::PermissionDenied { path } => {
            let safe_path =
                sanitize_rgb_display_text(&path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            match locale {
                UiLocale::ZhCn => format!("当前会话无法访问 {safe_path}。权限变化后请重新扫描。"),
                UiLocale::EnUs => {
                    format!("Access denied on {safe_path}. Rescan when permissions change.")
                }
            }
        }
        RgbError::DeviceNotFound(_) => tr(
            locale,
            "设备已变化或无法确认，请重新扫描。",
            "Supported hardware device not found; check USB connection and rescan.",
        )
        .to_string(),
        RgbError::RazerBusy { attempts } => match locale {
            UiLocale::ZhCn => format!("Razer 鼠标正忙（已重试 {attempts} 次），请稍后再试。"),
            UiLocale::EnUs => {
                format!("Razer mouse remained busy after {attempts} attempts; please try again.")
            }
        },
        RgbError::Timeout { .. } => tr(
            locale,
            "硬件通信超时，请确认无线鼠标已唤醒并靠近接收器。",
            "Hardware communication timed out; ensure the wireless mouse is awake.",
        )
        .to_string(),
        RgbError::OutOfRange { .. } | RgbError::UnsupportedPollingRate(_) => match locale {
            UiLocale::ZhCn => "参数超出硬件支持范围，请检查输入数值。".to_string(),
            UiLocale::EnUs => {
                let safe = sanitize_rgb_display_text(&err.to_string(), RGB_DISPLAY_MAX_CHARS);
                format!("Parameter out of supported range: {safe}")
            }
        },
        _ => match locale {
            UiLocale::ZhCn => "无法确认硬件状态。请检查设备连接并重新读取。".to_string(),
            UiLocale::EnUs => {
                let safe = sanitize_rgb_display_text(&err.to_string(), RGB_DISPLAY_MAX_CHARS);
                format!("Hardware operation failed: {safe}")
            }
        },
    }
}
