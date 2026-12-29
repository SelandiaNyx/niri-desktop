//! Static descriptors for the 8 Home Quick Control tiles and the 4 plain-language Launchpad
//! shortcuts (zero GTK dependency).
//!
//! - **Owns**: `QuickTile` (`ALL`, `title`, `hint`, `icon_name`, `navigates`), `LaunchSpec`, and
//!   `LAUNCHPAD`.
//! - **Does NOT own**: Live subsystem indicator types (`cockpit_types.rs`), classifiers
//!   (`cockpit_classify.rs`), or GTK tile/card widget construction (`tile_widgets.rs`).
//! - **Fault-isolation & safety boundaries**: Pure `const` metadata with strict single-language
//!   copy (`zh_CN` and `en_US`); zero I/O, zero `unsafe`, zero panicking paths; every launchpad
//!   entry routes to a concrete non-Home Studio tab and registered card anchor.

use niridesk_ipc::{StudioTab, UiLocale};

/// The 8 Quick Control tiles, in grid order (row-major, 4 columns).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickTile {
    ColorMode,
    NightLight,
    Performance,
    Wifi,
    Bluetooth,
    AudioGuard,
    DoNotDisturb,
    HealthBackup,
}

impl QuickTile {
    pub const ALL: [Self; 8] = [
        Self::ColorMode,
        Self::NightLight,
        Self::Performance,
        Self::Wifi,
        Self::Bluetooth,
        Self::AudioGuard,
        Self::DoNotDisturb,
        Self::HealthBackup,
    ];

    pub const fn title(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::ColorMode, UiLocale::ZhCn) => "深色外观",
            (Self::NightLight, UiLocale::ZhCn) => "护眼夜灯",
            (Self::Performance, UiLocale::ZhCn) => "游戏性能",
            (Self::Wifi, UiLocale::ZhCn) => "无线网络",
            (Self::Bluetooth, UiLocale::ZhCn) => "蓝牙设备",
            (Self::AudioGuard, UiLocale::ZhCn) => "防爆音护盾",
            (Self::DoNotDisturb, UiLocale::ZhCn) => "勿扰模式",
            (Self::HealthBackup, UiLocale::ZhCn) => "体检与备份",
            (Self::ColorMode, UiLocale::EnUs) => "Dark Mode",
            (Self::NightLight, UiLocale::EnUs) => "Night Light",
            (Self::Performance, UiLocale::EnUs) => "Gaming Mode",
            (Self::Wifi, UiLocale::EnUs) => "Wi-Fi",
            (Self::Bluetooth, UiLocale::EnUs) => "Bluetooth",
            (Self::AudioGuard, UiLocale::EnUs) => "Anti-Crackle",
            (Self::DoNotDisturb, UiLocale::EnUs) => "Do Not Disturb",
            (Self::HealthBackup, UiLocale::EnUs) => "Health & Backup",
        }
    }

    pub const fn hint(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::ColorMode, UiLocale::ZhCn) => "一键切换深色或浅色外观，全桌面同步生效",
            (Self::NightLight, UiLocale::ZhCn) => "开启暖色护眼滤镜，色温可在显示页细调",
            (Self::Performance, UiLocale::ZhCn) => "在游戏与均衡偏好之间切换，或核对当前电源档位",
            (Self::Wifi, UiLocale::ZhCn) => "查看并管理无线网络连接",
            (Self::Bluetooth, UiLocale::ZhCn) => "查看并管理蓝牙耳机、手柄与键鼠",
            (Self::AudioGuard, UiLocale::ZhCn) => "为高采样率 USB 声卡加大缓冲，消除爆音",
            (Self::DoNotDisturb, UiLocale::ZhCn) => "暂停弹窗提醒，通知仍会收纳到抽屉",
            (Self::HealthBackup, UiLocale::ZhCn) => "打开七层体检、配置快照与恢复",
            (Self::ColorMode, UiLocale::EnUs) => "Switch the whole desktop between dark and light",
            (Self::NightLight, UiLocale::EnUs) => {
                "Warm eye-comfort filter; fine-tune on the Display page"
            }
            (Self::Performance, UiLocale::EnUs) => {
                "Switch Gaming and Balanced preferences or review the active profile"
            }
            (Self::Wifi, UiLocale::EnUs) => "View and manage wireless connections",
            (Self::Bluetooth, UiLocale::EnUs) => "Manage headphones, controllers, and keyboards",
            (Self::AudioGuard, UiLocale::EnUs) => "Extra buffer headroom for high-rate USB audio",
            (Self::DoNotDisturb, UiLocale::EnUs) => {
                "Silence pop-ups; notifications still land in the drawer"
            }
            (Self::HealthBackup, UiLocale::EnUs) => {
                "Open the 7-layer audit, snapshots, and restore"
            }
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::ColorMode => "weather-clear-night-symbolic",
            Self::NightLight => "night-light-symbolic",
            Self::Performance => "input-gaming-symbolic",
            Self::Wifi => "network-wireless-symbolic",
            Self::Bluetooth => "bluetooth-symbolic",
            Self::AudioGuard => "audio-speakers-symbolic",
            Self::DoNotDisturb => "notifications-disabled-symbolic",
            Self::HealthBackup => "security-high-symbolic",
        }
    }

    /// Tiles that open a detail page (instead of toggling in place) show a trailing arrow.
    pub const fn navigates(self) -> bool {
        matches!(self, Self::Wifi | Self::Bluetooth | Self::HealthBackup)
    }
}

/// One plain-language launchpad shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchSpec {
    pub tab: StudioTab,
    pub card_id: &'static str,
    pub icon_name: &'static str,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
}

pub const LAUNCHPAD: [LaunchSpec; 4] = [
    LaunchSpec {
        tab: StudioTab::PackagesSecurity,
        card_id: "pkg-browser",
        icon_name: "system-software-install-symbolic",
        title_zh: "软件与开机自启",
        title_en: "Apps & Startup",
        desc_zh: "搜索全部已装软件，管理开机自启与后台服务",
        desc_en: "Find every installed app and control what starts at login",
    },
    LaunchSpec {
        tab: StudioTab::DisplayInput,
        card_id: "display-canvas",
        icon_name: "video-display-symbolic",
        title_zh: "显示与外设硬件",
        title_en: "Displays & Devices",
        desc_zh: "排列多块屏幕，调整分辨率、刷新率、缩放与键鼠",
        desc_en: "Arrange screens and tune resolution, refresh rate, scaling, and input",
    },
    LaunchSpec {
        tab: StudioTab::PerformanceGaming,
        card_id: "perf-modes",
        icon_name: "speedometer-symbolic",
        title_zh: "性能、调度与进程",
        title_en: "Performance & Tasks",
        desc_zh: "选择性能档位，查看占用并结束卡住的程序",
        desc_en: "Pick a power profile, see what is busy, and end stuck apps",
    },
    LaunchSpec {
        tab: StudioTab::ConfigsAudit,
        card_id: "kernel-tunables",
        icon_name: "preferences-system-symbolic",
        title_zh: "全系统配置与调优",
        title_en: "System Configs & Tuning",
        desc_zh: "安全修改系统配置与内核参数，随时快照与回退",
        desc_en: "Safely edit system configs and kernel tuning with snapshots and undo",
    },
];
