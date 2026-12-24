//! Pure, unit-tested descriptors, wireless chip formatter, Wave 1–2 cockpit signal classifiers,
//! and plain-language launchpad definitions (zero GTK dependency).
//!
//! - **Owns**: `WirelessChipView`, `build_wireless_chip_view`, `QuickTile`, `CockpitSignal`,
//!   `CockpitSignalView`, `classify_vpn_signal`, `classify_proxy_signal`,
//!   `classify_echo_cancel_signal`, `classify_timers_signal`, `LaunchSpec`, and `LAUNCHPAD`.
//! - **Does NOT own**: GTK widget creation (`tile_widgets.rs`, `controls_card.rs`) or async
//!   probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Pure classification over probed snapshots; raw
//!   interface/device/connection names are marked `detail_is_raw` / `raw_device_name` for
//!   `.nd-user-content` single-language audit hygiene.

use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    EchoCancelStatus, NmSavedConnection, SystemProxyConfig, SystemdTimerInfo,
    WireGuardInterfaceInfo, WirelessBatteryDevice,
};

use crate::domains::BadgeKind;
use crate::domains::performance_gaming::wireless_battery::{
    battery_percent_badge_kind, device_kind_fallback_name,
};

/// Compact summary descriptor for the Home Quick-Controls wireless battery status chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WirelessChipView {
    pub icon_name: &'static str,
    pub raw_device_name: Option<String>,
    pub localized_label: Option<String>,
    pub pct: u8,
    pub badge_kind: BadgeKind,
}

/// Compute the wireless battery status chip view from detected devices, or `None` when none report `%`.
pub fn build_wireless_chip_view(
    devices: &[WirelessBatteryDevice],
    loc: UiLocale,
) -> Option<WirelessChipView> {
    let readable: Vec<&WirelessBatteryDevice> =
        devices.iter().filter(|d| d.percent.is_some()).collect();
    let min_dev = readable.iter().copied().min_by_key(|d| d.percent)?;
    let min_pct = min_dev.percent?;
    let badge_kind = battery_percent_badge_kind(min_pct);

    if readable.len() == 1 {
        let trimmed = min_dev.name.trim();
        let (raw_device_name, localized_label) = if trimmed.is_empty() {
            (
                None,
                Some(device_kind_fallback_name(min_dev.kind, loc).to_string()),
            )
        } else {
            (Some(trimmed.to_string()), None)
        };
        Some(WirelessChipView {
            icon_name: min_dev.kind.icon_name(),
            raw_device_name,
            localized_label,
            pct: min_pct,
            badge_kind,
        })
    } else {
        let count = readable.len();
        let summary = match loc {
            UiLocale::ZhCn => format!("{count} 台无线外设 · 最低"),
            UiLocale::EnUs => format!("{count} Wireless · Min"),
        };
        Some(WirelessChipView {
            icon_name: "battery-good-symbolic",
            raw_device_name: None,
            localized_label: Some(summary),
            pct: min_pct,
            badge_kind,
        })
    }
}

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
            (Self::Performance, UiLocale::ZhCn) => "在游戏满血模式与日常均衡模式之间切换",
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
                "Toggle between Gaming and everyday Balanced profiles"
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

/// Live subsystem indicators powered by Wave 1 & Wave 2 `niridesk-sys` engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CockpitSignal {
    VpnTunnels,
    SystemProxy,
    EchoCancel,
    ActiveTimers,
}

impl CockpitSignal {
    pub const ALL: [Self; 4] = [
        Self::VpnTunnels,
        Self::SystemProxy,
        Self::EchoCancel,
        Self::ActiveTimers,
    ];

    pub const fn title(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::VpnTunnels, UiLocale::ZhCn) => "VPN 隧道",
            (Self::SystemProxy, UiLocale::ZhCn) => "系统代理",
            (Self::EchoCancel, UiLocale::ZhCn) => "降噪回声消除",
            (Self::ActiveTimers, UiLocale::ZhCn) => "定时任务",
            (Self::VpnTunnels, UiLocale::EnUs) => "VPN Tunnels",
            (Self::SystemProxy, UiLocale::EnUs) => "System Proxy",
            (Self::EchoCancel, UiLocale::EnUs) => "Echo & Noise",
            (Self::ActiveTimers, UiLocale::EnUs) => "System Timers",
        }
    }

    pub const fn hint(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::VpnTunnels, UiLocale::ZhCn) => "查看 WireGuard 与 VPN 隧道状态并一键启停",
            (Self::SystemProxy, UiLocale::ZhCn) => "管理独立会话代理环境变量与免代理规则",
            (Self::EchoCancel, UiLocale::ZhCn) => "管理 PipeWire 原生 WebRTC 麦克风降噪与回声消除",
            (Self::ActiveTimers, UiLocale::ZhCn) => "查看系统与用户 systemd 定时任务及下次运行时间",
            (Self::VpnTunnels, UiLocale::EnUs) => {
                "Inspect WireGuard and VPN tunnels and toggle saved profiles"
            }
            (Self::SystemProxy, UiLocale::EnUs) => {
                "Manage isolated session proxy variables and bypass rules"
            }
            (Self::EchoCancel, UiLocale::EnUs) => {
                "Configure PipeWire built-in WebRTC noise suppression and echo cancellation"
            }
            (Self::ActiveTimers, UiLocale::EnUs) => {
                "Inspect system and user systemd timers and next trigger schedules"
            }
        }
    }

    pub const fn icon_name(self) -> (&'static str, &'static str) {
        match self {
            Self::VpnTunnels => ("network-vpn-symbolic", "network-wired-symbolic"),
            Self::SystemProxy => ("network-workgroup-symbolic", "preferences-system-symbolic"),
            Self::EchoCancel => ("audio-input-microphone-symbolic", "audio-speakers-symbolic"),
            Self::ActiveTimers => ("alarm-symbolic", "preferences-system-time-symbolic"),
        }
    }

    pub const fn target(self) -> (StudioTab, &'static str) {
        match self {
            Self::VpnTunnels => (StudioTab::NetworkRemote, "net-vpn"),
            Self::SystemProxy => (StudioTab::NetworkRemote, "net-proxy"),
            Self::EchoCancel => (StudioTab::AudioCapture, "audio-echo-cancel"),
            Self::ActiveTimers => (StudioTab::StorageServices, "services-timers"),
        }
    }
}

/// Resolved presentation state for one live [`CockpitSignal`] indicator tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CockpitSignalView {
    pub badge_kind: BadgeKind,
    pub badge_text: String,
    pub detail_text: String,
    pub detail_is_raw: bool,
}

/// Classify live WireGuard + NetworkManager VPN state into a crisp cockpit indicator.
pub fn classify_vpn_signal(
    wg_ifaces: &[WireGuardInterfaceInfo],
    nm_conns: &[NmSavedConnection],
    loc: UiLocale,
) -> CockpitSignalView {
    let wg_active: Vec<&WireGuardInterfaceInfo> = wg_ifaces
        .iter()
        .filter(|w| w.operstate.eq_ignore_ascii_case("up"))
        .collect();
    let nm_vpn_saved: Vec<&NmSavedConnection> = nm_conns
        .iter()
        .filter(|c| c.is_vpn_or_tunnel)
        .collect();
    let nm_vpn_active: Vec<&&NmSavedConnection> =
        nm_vpn_saved.iter().filter(|c| c.is_active).collect();

    let active_count = wg_active.len().max(nm_vpn_active.len());
    let saved_count = nm_vpn_saved.len().max(wg_ifaces.len());

    if active_count > 0 {
        let badge_text = match loc {
            UiLocale::ZhCn => format!("{active_count} 在线"),
            UiLocale::EnUs => format!("{active_count} Active"),
        };
        if active_count == 1 {
            if let Some(wg) = wg_active.first()
                && !wg.interface.trim().is_empty()
            {
                return CockpitSignalView {
                    badge_kind: BadgeKind::Ok,
                    badge_text,
                    detail_text: wg.interface.trim().to_string(),
                    detail_is_raw: true,
                };
            }
            if let Some(nm) = nm_vpn_active.first()
                && !nm.name.trim().is_empty()
            {
                return CockpitSignalView {
                    badge_kind: BadgeKind::Ok,
                    badge_text,
                    detail_text: nm.name.trim().to_string(),
                    detail_is_raw: true,
                };
            }
        }
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text,
            detail_text: tr(loc, "加密隧道运行中", "Encrypted tunnel up").to_string(),
            detail_is_raw: false,
        }
    } else if saved_count > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{saved_count} 已保存"),
                UiLocale::EnUs => format!("{saved_count} Saved"),
            },
            detail_text: tr(loc, "未连接 · 点击启用", "Disconnected · Open").to_string(),
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "未启用", "Inactive").to_string(),
            detail_text: tr(loc, "暂无隧道配置", "No tunnels saved").to_string(),
            detail_is_raw: false,
        }
    }
}

/// Classify isolated session proxy state (`60-niridesk-proxy.conf`) without leaking secrets.
pub fn classify_proxy_signal(cfg: &SystemProxyConfig, loc: UiLocale) -> CockpitSignalView {
    if !cfg.enabled {
        return CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "直连", "Direct").to_string(),
            detail_text: tr(loc, "未启用会话代理", "No session proxy").to_string(),
            detail_is_raw: false,
        };
    }

    let has_http = !cfg.http_proxy.trim().is_empty() || !cfg.https_proxy.trim().is_empty();
    let has_all = !cfg.all_proxy.trim().is_empty();
    let all_is_socks = cfg
        .all_proxy
        .trim()
        .to_ascii_lowercase()
        .starts_with("socks");

    let detail_text = match (loc, has_http, has_all, all_is_socks) {
        (UiLocale::ZhCn, true, true, true) => "HTTP/HTTPS/SOCKS5",
        (UiLocale::ZhCn, true, true, false) => "HTTP/HTTPS 与全局",
        (UiLocale::ZhCn, true, false, _) => "HTTP/HTTPS",
        (UiLocale::ZhCn, false, true, true) => "SOCKS5 代理",
        (UiLocale::ZhCn, false, true, false) => "全局代理",
        (UiLocale::ZhCn, false, false, _) => "会话代理已启用",
        (UiLocale::EnUs, true, true, true) => "HTTP & SOCKS5",
        (UiLocale::EnUs, true, true, false) => "HTTP/HTTPS & All",
        (UiLocale::EnUs, true, false, _) => "HTTP / HTTPS",
        (UiLocale::EnUs, false, true, true) => "SOCKS5 Proxy",
        (UiLocale::EnUs, false, true, false) => "All Traffic",
        (UiLocale::EnUs, false, false, _) => "Enabled",
    };

    CockpitSignalView {
        badge_kind: BadgeKind::Ok,
        badge_text: tr(loc, "已启用", "Active").to_string(),
        detail_text: detail_text.to_string(),
        detail_is_raw: false,
    }
}

/// Classify PipeWire built-in WebRTC echo-cancel & noise suppression state.
pub fn classify_echo_cancel_signal(st: &EchoCancelStatus, loc: UiLocale) -> CockpitSignalView {
    if !st.is_supported() {
        CockpitSignalView {
            badge_kind: BadgeKind::Warn,
            badge_text: tr(loc, "模块缺失", "Unavailable").to_string(),
            detail_text: tr(loc, "缺少 PipeWire AEC 模块", "PipeWire AEC missing").to_string(),
            detail_is_raw: false,
        }
    } else if st.conf_installed && st.runtime_node_active {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: tr(loc, "运行中", "Active").to_string(),
            detail_text: tr(loc, "WebRTC 降噪已开启", "WebRTC AEC active").to_string(),
            detail_is_raw: false,
        }
    } else if st.conf_installed {
        CockpitSignalView {
            badge_kind: BadgeKind::Accent,
            badge_text: tr(loc, "待重载", "Pending").to_string(),
            detail_text: tr(loc, "配置已写入", "Configured").to_string(),
            detail_is_raw: false,
        }
    } else if st.easyeffects.running {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: tr(loc, "第三方接管", "EasyEffects").to_string(),
            detail_text: tr(loc, "EasyEffects 正在运行", "EasyEffects running").to_string(),
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "未启用", "Off").to_string(),
            detail_text: tr(loc, "点击开启麦克风降噪", "Click to enable noise guard").to_string(),
            detail_is_raw: false,
        }
    }
}

/// Classify active/failed system + user systemd `.timer` scheduled tasks.
pub fn classify_timers_signal(
    sys_timers: &[SystemdTimerInfo],
    user_timers: &[SystemdTimerInfo],
    loc: UiLocale,
) -> CockpitSignalView {
    let sys_active = sys_timers
        .iter()
        .filter(|t| t.active_state == "active")
        .count();
    let user_active = user_timers
        .iter()
        .filter(|t| t.active_state == "active")
        .count();
    let total_active = sys_active + user_active;
    let total_all = sys_timers.len() + user_timers.len();
    let failed = sys_timers
        .iter()
        .chain(user_timers.iter())
        .filter(|t| t.active_state == "failed")
        .count();

    if failed > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Err,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{failed} 异常"),
                UiLocale::EnUs => format!("{failed} Failed"),
            },
            detail_text: match loc {
                UiLocale::ZhCn => format!("{total_active} 个定时器运行中"),
                UiLocale::EnUs => format!("{total_active} active timers"),
            },
            detail_is_raw: false,
        }
    } else if total_active > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Ok,
            badge_text: match loc {
                UiLocale::ZhCn => format!("{total_active} 运行中"),
                UiLocale::EnUs => format!("{total_active} Active"),
            },
            detail_text: match loc {
                UiLocale::ZhCn => format!("{sys_active} 系统 · {user_active} 用户"),
                UiLocale::EnUs => format!("{sys_active} sys · {user_active} user"),
            },
            detail_is_raw: false,
        }
    } else if total_all > 0 {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "均未激活", "Idle").to_string(),
            detail_text: match loc {
                UiLocale::ZhCn => format!("已配置 {total_all} 个任务"),
                UiLocale::EnUs => format!("{total_all} timers configured"),
            },
            detail_is_raw: false,
        }
    } else {
        CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "无活跃", "0 Active").to_string(),
            detail_text: tr(loc, "暂无定时任务数据", "No systemd timers").to_string(),
            detail_is_raw: false,
        }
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
