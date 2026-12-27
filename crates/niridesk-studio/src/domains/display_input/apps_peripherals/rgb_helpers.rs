//! Hardware RGB/hidraw formatting helpers, device selectors, and blocking ENE/Razer
//! protocol workers shared by `rgb_card` and `rgb_razer_section`.

use std::path::PathBuf;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, BatteryStatus, DpiPair, EneArgbController, EneArgbPlan, HidrawDevice,
    HidrawDeviceInfo, KnownDriver, MouseStatus, PollingRate, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_IDLE_SECS, RazerMouseController, RgbColor, RgbError, RgbMode, ThemeRgbColors,
    find_ene_ms_argb_device, find_razer_control_device, load_active_theme_colors,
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

pub(super) fn select_ene_argb_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::EneMsArgb && d.is_control_interface)
}

pub(super) fn select_razer_control_device(devices: &[HidrawDeviceInfo]) -> Option<&HidrawDeviceInfo> {
    devices
        .iter()
        .find(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface)
}

pub(super) fn format_rgb_summary_badge(
    devices: Option<&[HidrawDeviceInfo]>,
    locale: UiLocale,
) -> (BadgeKind, String) {
    let Some(list) = devices else {
        return (
            BadgeKind::Neutral,
            tr(locale, "正在检测外设…", "Probing Devices…").to_string(),
        );
    };
    let count = usize::from(select_ene_argb_device(list).is_some())
        + usize::from(select_razer_control_device(list).is_some());
    if count > 0 {
        let txt = match locale {
            UiLocale::ZhCn => format!("niridesk-rgb · 已检测 {count} 台设备"),
            UiLocale::EnUs => format!(
                "niridesk-rgb · {count} {} Detected",
                if count == 1 { "Device" } else { "Devices" }
            ),
        };
        (BadgeKind::Ok, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(locale, "niridesk-rgb · 未检测到设备", "niridesk-rgb · No Devices").to_string(),
        )
    }
}

pub(super) fn format_ene_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("主板 ARGB 控制接口已就绪 ({path})，支持即时写入灯效。"),
                UiLocale::EnUs => {
                    format!("ENE MS-ARGB (0cf2:7750) control interface ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::RootOnlyNeedsUdev => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = tr(
                locale,
                "需要权限 · 65-niridesk-rgb.rules",
                "Needs udev · 65-niridesk-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到主板 ARGB 控制器 ({path})，请点击右上角「安装权限规则」一键授予访问权限。"
                ),
                UiLocale::EnUs => format!(
                    "ENE MS-ARGB (0cf2:7750) detected at {path}; click Install udev Rule above for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::ReadOnly => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = tr(
                locale,
                "仅只读 · 65-niridesk-rgb.rules",
                "Read-Only · 65-niridesk-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "当前对主板 ARGB 控制器 ({path}) 仅有只读权限，请点击右上角「安装权限规则」一键启用写入。"
                ),
                UiLocale::EnUs => format!(
                    "Read-only access to ENE MS-ARGB (0cf2:7750) at {path}; click Install udev Rule above for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到设备", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现主板 ARGB 控制器。",
                "ENE MS-ARGB (0cf2:7750) controller not detected in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
}

pub(super) fn format_razer_status_badge(
    dev: Option<&HidrawDeviceInfo>,
    locale: UiLocale,
) -> (BadgeKind, String, String) {
    match dev {
        Some(d) if d.permissions.status == AccessStatus::ReadWrite => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = match locale {
                UiLocale::ZhCn => format!("已就绪 · {path}"),
                UiLocale::EnUs => format!("Ready · {path}"),
            };
            let tip = match locale {
                UiLocale::ZhCn => format!("Razer 无线鼠标控制接口已就绪 ({path})。"),
                UiLocale::EnUs => {
                    format!("Razer DeathAdder V3 HyperSpeed (1532:00c5) ready at {path}.")
                }
            };
            (BadgeKind::Ok, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::RootOnlyNeedsUdev => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = tr(
                locale,
                "需配置权限 · 65-niridesk-rgb.rules",
                "Needs udev · 65-niridesk-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "已检测到 Razer 鼠标 ({path})，当前节点受限，请点击右上角「安装权限规则」一键授权。"
                ),
                UiLocale::EnUs => format!(
                    "Razer mouse detected at {path} (root-only); click Install udev Rule above for user access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(d) if d.permissions.status == AccessStatus::ReadOnly => {
            let path = sanitize_rgb_display_text(&d.dev_path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            let text = tr(
                locale,
                "仅只读 · 65-niridesk-rgb.rules",
                "Read-Only · 65-niridesk-rgb.rules",
            )
            .to_string();
            let tip = match locale {
                UiLocale::ZhCn => format!(
                    "当前对 {path} 仅有只读权限，请点击右上角「安装权限规则」一键启用写入。"
                ),
                UiLocale::EnUs => format!(
                    "Read-only access on {path}; click Install udev Rule above for write access."
                ),
            };
            (BadgeKind::Warn, text, tip)
        }
        Some(_) | None => (
            BadgeKind::Neutral,
            tr(locale, "未检测到鼠标", "Not Detected").to_string(),
            tr(
                locale,
                "未在 /sys/class/hidraw 中发现 Razer 鼠标控制接口。",
                "Razer DeathAdder V3 HyperSpeed (1532:00c5 / 00c4) not found in /sys/class/hidraw.",
            )
            .to_string(),
        ),
    }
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
            tr(locale, "电量：需配置权限规则", "Battery: Needs udev Rule").to_string(),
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
        "设备节点当前写入权限受限，点击上方「安装权限规则」即可通过系统授权一键写入 65-niridesk-rgb.rules 并重载 udev。",
        "Write access to this device node is restricted. Click Install udev Rule above to authorize and apply 65-niridesk-rgb.rules automatically.",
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
            let safe_path = sanitize_rgb_display_text(&path.display().to_string(), RGB_DISPLAY_MAX_CHARS);
            match locale {
                UiLocale::ZhCn => format!(
                    "权限不足，无法访问 {safe_path}：请安装 /etc/udev/rules.d/65-niridesk-rgb.rules 规则。"
                ),
                UiLocale::EnUs => format!(
                    "Permission denied on {safe_path}: install /etc/udev/rules.d/65-niridesk-rgb.rules and reload udev."
                ),
            }
        }
        RgbError::DeviceNotFound(_) => tr(
            locale,
            "未检测到受支持的硬件外设，请检查 USB 连接后重新扫描。",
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
            UiLocale::ZhCn => {
                "硬件操作失败，请检查设备连接与权限规则 65-niridesk-rgb.rules。".to_string()
            }
            UiLocale::EnUs => {
                let safe = sanitize_rgb_display_text(&err.to_string(), RGB_DISPLAY_MAX_CHARS);
                format!("Hardware operation failed: {safe}")
            }
        },
    }
}

pub(super) fn apply_ene_argb_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    color: RgbColor,
    brightness: u8,
) -> Result<EneArgbPlan, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_ene_ms_argb_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = EneArgbController::new(hid);
    ctrl.apply_mode(0, mode, color, brightness, DEFAULT_ENE_ARGB_LEDS)
}

pub(super) fn apply_ene_theme_sync_blocking(
    cached_path: Option<PathBuf>,
    mode: RgbMode,
    brightness: u8,
) -> Result<(ThemeRgbColors, EneArgbPlan), RgbError> {
    let theme_colors = load_active_theme_colors();
    let effective_mode = if mode == RgbMode::Off {
        RgbMode::Static
    } else {
        mode
    };
    let plan = apply_ene_argb_blocking(cached_path, effective_mode, theme_colors.accent, brightness)?;
    Ok((theme_colors, plan))
}

pub(super) fn read_razer_status_blocking(cached_path: Option<PathBuf>) -> Result<MouseStatus, RgbError> {
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    ctrl.query_status()
}

pub(super) struct RazerApplySummary {
    pub(super) dpi: DpiPair,
    pub(super) polling_rate: PollingRate,
    pub(super) idle_sleep_seconds: u16,
    pub(super) battery: Option<BatteryStatus>,
}

pub(super) fn apply_razer_settings_blocking(
    cached_path: Option<PathBuf>,
    dpi: u16,
    polling_rate: PollingRate,
    idle_sleep_seconds: u16,
) -> Result<RazerApplySummary, RgbError> {
    let pair = DpiPair::uniform(dpi)?;
    let dev_path = match cached_path {
        Some(p) => p,
        None => find_razer_control_device()?.dev_path,
    };
    let hid = HidrawDevice::open_read_write(&dev_path)?;
    let mut ctrl = RazerMouseController::new(hid);
    let applied_dpi = ctrl.set_dpi(pair)?;
    let applied_rate = ctrl.set_polling_rate(polling_rate)?;
    let applied_sleep = ctrl.set_idle_time(idle_sleep_seconds)?;
    let battery = ctrl.get_battery().ok();
    Ok(RazerApplySummary {
        dpi: applied_dpi,
        polling_rate: applied_rate,
        idle_sleep_seconds: applied_sleep,
        battery,
    })
}
