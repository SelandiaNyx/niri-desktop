//! Home Submodule — 2×4 Quick Controls (`"home-quick"`), Live Wave 1–2 Cockpit Telemetry Strip,
//! Wireless Battery Status Chip & 2×2 Plain-Language Launchpad (`"home-launchpad"`).
//!
//! - **Owns**:
//!   1. Card 2 (`"home-quick"`):
//!      - 8 tactile quick-control tiles (`QuickTile`): Dark/Light (`on_theme_changed` synced),
//!        Night Light (`night-light.json`), Gaming/Balanced (`performance.json` + IPC), Wi-Fi jump,
//!        Bluetooth jump, Anti-Crackle Guard (`probe_audio_xrun_guard_status` + toggle), Do Not
//!        Disturb (daemon IPC), and Health & Backup status jump (driven via `HealthTileSyncFn`).
//!      - Live wireless battery summary chip in the header (`WirelessChipView` ->
//!        `"perf-wireless-battery"`).
//!      - Compact 4-tile **Live Subsystem Telemetry** strip (`CockpitSignal`) integrating Wave 1–2
//!        engines off-thread via `DomainCoordinator::spawn_scoped`:
//!        - `net_advanced` VPN / WireGuard tunnels (`probe_wireguard_interfaces` +
//!          `probe_nm_saved_connections`) -> jumps to Domain 5 `"net-vpn"`.
//!        - `net_advanced` isolated system proxy (`probe_system_proxy_config`) -> jumps to Domain 5
//!          `"net-proxy"`.
//!        - `audio_profiles` PipeWire WebRTC echo-cancel (`probe_echo_cancel_status`) -> jumps to
//!          Domain 4 `"audio-echo-cancel"`.
//!        - `timers_smart` active systemd timers (`list_systemd_timers` System + User) -> jumps to
//!          Domain 7 `"services-timers"`.
//!   2. Card 3 (`"home-launchpad"`): 4 plain-language shortcuts (`LAUNCHPAD`) into Domains 3, 6, 8, 10.
//! - **Does NOT own**: Card 1 overview grid (`hero_overview.rs`), health/pacnew strips
//!   (`auto_fixes.rs`), or any privileged Polkit writes.
//! - **Fault-isolation & safety boundaries**: Every async subsystem probe runs bounded with
//!   explicit timeouts and `spawn_scoped`; absent `nmcli`/`wg`/`pactl`/`systemctl` backends
//!   degrade calmly without blocking or crashing; `read_only_mode` disables mutating quick tiles
//!   while keeping read-only jump navigation active.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, tr};
use niridesk_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use niridesk_sys::{
    AudioGuardStatus, EchoCancelStatus, NmSavedConnection, SystemProxyConfig, SystemdTimerInfo,
    TimerScope, WireGuardInterfaceInfo, WirelessBatteryDevice, WirelessBatterySnapshot,
    apply_audio_xrun_guard, list_systemd_timers, probe_audio_xrun_guard_status,
    probe_echo_cancel_status, probe_nm_saved_connections, probe_system_proxy_config,
    probe_wireguard_interfaces, state_root_dir,
};

use super::auto_fixes::{HealthTileSyncFn, WirelessChipSyncFn, deep_link_destination_label};
use crate::domains::performance_gaming::wireless_battery::{
    battery_percent_badge_kind, device_kind_fallback_name,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::perf_mode_copy;
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

// ============================================================================
// Pure, unit-tested descriptors & Wave 1-2 cockpit classifiers (no GTK)
// ============================================================================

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

// ============================================================================
// GTK widgets & Card 2 / Card 3 builders
// ============================================================================

#[derive(Clone)]
struct QuickTileWidgets {
    btn: gtk4::Button,
    badge: gtk4::Label,
}

fn build_quick_tile(kind: QuickTile, loc: UiLocale) -> QuickTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = safe_icon(Some(kind.icon_name()), "emblem-system-symbolic");
    icon.set_pixel_size(18);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_halign(gtk4::Align::Start);
    icon.set_hexpand(true);
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&badge, 12);
    top.append(&icon);
    top.append(&badge);

    let title = gtk4::Label::new(Some(kind.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    title_row.append(&title);
    if kind.navigates() {
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(13);
        arrow.add_css_class("nd-quick-tile-arrow");
        title_row.append(&arrow);
    }

    col.append(&top);
    col.append(&title_row);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-quick-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(kind.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(kind.title(loc))]);
    set_pointer(&btn);
    QuickTileWidgets { btn, badge }
}

/// Update a tile's active accent + status badge atomically.
fn set_tile_state(tile: &QuickTileWidgets, active: bool, kind: BadgeKind, text: &str, raw: bool) {
    if active {
        tile.btn.add_css_class("active");
    } else {
        tile.btn.remove_css_class("active");
    }
    set_badge_state(&tile.badge, kind, text);
    if raw {
        tile.badge.add_css_class("nd-user-content");
    } else {
        tile.badge.remove_css_class("nd-user-content");
    }
}

fn disable_tile_read_only(tile: &QuickTileWidgets, loc: UiLocale) {
    tile.btn.set_sensitive(false);
    tile.btn
        .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
}

#[derive(Clone)]
struct CockpitTileWidgets {
    btn: gtk4::Button,
    badge: gtk4::Label,
    detail: gtk4::Label,
}

fn build_cockpit_tile(signal: CockpitSignal, loc: UiLocale) -> CockpitTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let (icon_pref, icon_fb) = signal.icon_name();
    let icon = safe_icon(Some(icon_pref), icon_fb);
    icon.set_pixel_size(16);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_valign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(signal.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);

    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(12);
    arrow.add_css_class("nd-quick-tile-arrow");
    arrow.set_valign(gtk4::Align::Center);

    top.append(&icon);
    top.append(&title);
    top.append(&arrow);

    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let badge = gtk4::Label::new(None);
    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "检测中", "Probing"));
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    let detail = gtk4::Label::new(Some(tr(loc, "正在读取状态…", "Reading state...")));
    detail.add_css_class("nd-caption");
    detail.set_halign(gtk4::Align::Fill);
    detail.set_xalign(0.0);
    detail.set_hexpand(true);
    detail.set_single_line_mode(true);
    detail.set_ellipsize(pango::EllipsizeMode::End);
    detail.set_width_chars(1);

    bottom.append(&badge);
    bottom.append(&detail);

    col.append(&top);
    col.append(&bottom);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(signal.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(signal.title(loc))]);
    set_pointer(&btn);

    CockpitTileWidgets { btn, badge, detail }
}

fn apply_cockpit_tile_view(tile: &CockpitTileWidgets, view: &CockpitSignalView) {
    set_badge_state(&tile.badge, view.badge_kind, &view.badge_text);
    tile.detail.set_text(&view.detail_text);
    if view.detail_is_raw {
        tile.detail.add_css_class("nd-user-content");
        tile.detail.set_tooltip_text(Some(&view.detail_text));
    } else {
        tile.detail.remove_css_class("nd-user-content");
        tile.detail.set_tooltip_text(None);
    }
}

/// Pure single-language tooltip for `QuickTile::HealthBackup` showing its live smart target.
pub(super) fn format_health_tile_tooltip(target: (StudioTab, &str), loc: UiLocale) -> String {
    let dest = deep_link_destination_label(target.0, target.1, loc);
    match loc {
        UiLocale::ZhCn => format!("{}（{}）", QuickTile::HealthBackup.hint(loc), dest),
        UiLocale::EnUs => format!("{} ({})", QuickTile::HealthBackup.hint(loc), dest),
    }
}

/// Output handles from Card 2 (`"home-quick"`) allowing decoupled integration with `auto_fixes.rs`.
pub(super) struct QuickControlsHandles {
    pub card: gtk4::Box,
    pub sync_health_tile: HealthTileSyncFn,
    pub sync_wireless_chip: WirelessChipSyncFn,
}

/// Build Card 2 (`"home-quick"`): 2×4 Quick Controls, Wireless Chip & 4-Tile Live Subsystem Strip.
pub(super) fn build_quick_controls_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> QuickControlsHandles {
    let (qc_card, qc_actions, qc_body) = build_section_card(
        tr(loc, "常用快捷控制", "Quick Controls"),
        Some(tr(
            loc,
            "最常用的开关一键直达，状态实时显示；带箭头的磁贴会打开对应的详细设置。",
            "Your most-used switches with live status; tiles with an arrow open the matching detail page.",
        )),
    );

    let wireless_chip_btn = gtk4::Button::new();
    wireless_chip_btn.add_css_class("nd-pill-btn");
    wireless_chip_btn.set_valign(gtk4::Align::Center);
    wireless_chip_btn.set_visible(false);
    wireless_chip_btn.set_tooltip_text(Some(tr(
        loc,
        "前往无线外设电量中心查看全部无线设备电量",
        "Open Wireless Device Batteries",
    )));
    set_pointer(&wireless_chip_btn);
    {
        let coord_jump = coord.clone();
        wireless_chip_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }
    qc_actions.append(&wireless_chip_btn);

    let qc_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    qc_grid.add_css_class("nd-quick-grid");

    let tiles: Vec<(QuickTile, QuickTileWidgets)> = QuickTile::ALL
        .iter()
        .map(|k| (*k, build_quick_tile(*k, loc)))
        .collect();
    for (idx, (_, w)) in tiles.iter().enumerate() {
        qc_grid.attach(&w.btn, (idx % 4) as i32, (idx / 4) as i32, 1, 1);
    }
    let tile_of = |kind: QuickTile| -> QuickTileWidgets {
        tiles
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, w)| w.clone())
            .unwrap_or_else(|| build_quick_tile(kind, loc))
    };
    let ro = runtime.read_only_mode;

    // Tile 1: Dark / Light (pure local theme state + broadcast; safe even in read-only previews).
    {
        let tile = tile_of(QuickTile::ColorMode);
        let render = |t: &QuickTileWidgets, mode: ColorMode, l: UiLocale| {
            let dark = mode.is_dark();
            set_tile_state(
                t,
                dark,
                if dark {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                if dark {
                    tr(l, "深色", "Dark")
                } else {
                    tr(l, "浅色", "Light")
                },
                false,
            );
        };
        render(&tile, runtime.theme_state.borrow().mode, loc);
        let rt = runtime.clone();
        let coord_c = coord.clone();
        tile.btn.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt.theme_state.borrow_mut();
                cfg.mode = match cfg.mode {
                    ColorMode::Dark => ColorMode::Light,
                    ColorMode::Light => ColorMode::Dark,
                };
                cfg.recompute();
                cfg.clone()
            };
            coord_c.notify_theme_changed(&snap);
            rt.persist_and_broadcast_theme(&snap);
        });
        let weak_btn = tile.btn.downgrade();
        let weak_badge = tile.badge.downgrade();
        coord.on_theme_changed(move |cfg| {
            if let (Some(btn), Some(badge)) = (weak_btn.upgrade(), weak_badge.upgrade()) {
                let t = QuickTileWidgets { btn, badge };
                render(&t, cfg.mode, cfg.locale);
            }
        });
    }

    // Tile 2: Night Light (same `night-light.json` source of truth as the Display page).
    {
        let tile = tile_of(QuickTile::NightLight);
        let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
        let render = move |t: &QuickTileWidgets, enabled: bool, kelvin: u16| {
            let txt = if enabled {
                format!("{}K", kelvin.clamp(2500, 6500))
            } else {
                tr(loc, "已关闭", "Off").to_string()
            };
            set_tile_state(
                t,
                enabled,
                if enabled {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                &txt,
                false,
            );
        };
        {
            let s = *nl_state.borrow();
            render(&tile, s.enabled, s.kelvin);
        }
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            let nl_c = Rc::clone(&nl_state);
            tile.btn.connect_clicked(move |_| {
                let prev = *nl_c.borrow();
                let snap = {
                    let mut s = nl_c.borrow_mut();
                    s.enabled = !s.enabled;
                    *s
                };
                render(&tile_c, snap.enabled, snap.kelvin);
                let sock = rt.socket_path.clone();
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
                let nl_done = Rc::clone(&nl_c);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let save_res = tokio::task::spawn_blocking(move || {
                            write_json_atomic(&state_root_dir().join("night-light.json"), &snap)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        save_res?;
                        if let Err(err) = tokio::time::timeout(
                            Duration::from_millis(500),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::SetNightLight {
                                    enabled: snap.enabled,
                                    kelvin: Some(u32::from(snap.kelvin)),
                                },
                            ),
                        )
                        .await
                        .map_err(|_| "timeout".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        {
                            tracing::debug!(%err, "SetNightLight IPC failed after save");
                        }
                        Ok::<_, String>(snap.enabled)
                    },
                    move |res| match res {
                        Ok(enabled) => coord_done.toast(if enabled {
                            tr(loc, "护眼夜灯已开启。", "Night Light turned on.")
                        } else {
                            tr(loc, "护眼夜灯已关闭。", "Night Light turned off.")
                        }),
                        Err(err) => {
                            *nl_done.borrow_mut() = prev;
                            render(&tile_done, prev.enabled, prev.kelvin);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存夜灯设置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving Night Light: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 3: Gaming <-> Balanced (mirrors the Performance page persistence + IPC fallback).
    {
        let tile = tile_of(QuickTile::Performance);
        let start_mode = if initial.daemon_online {
            initial.shell_snapshot.perf_mode
        } else {
            PerfMode::from_slug(&initial.user_state.performance.mode).unwrap_or(PerfMode::Balanced)
        };
        let mode_cell = Rc::new(Cell::new(start_mode));
        let render = move |t: &QuickTileWidgets, m: PerfMode| {
            let (title, _, _) = perf_mode_copy(m, loc);
            set_tile_state(
                t,
                m == PerfMode::Gaming,
                if m == PerfMode::Gaming {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                title,
                false,
            );
        };
        render(&tile, start_mode);
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            let mode_done_cell = Rc::clone(&mode_cell);
            tile.btn.connect_clicked(move |_| {
                let prev = mode_done_cell.get();
                let target = if prev == PerfMode::Gaming {
                    PerfMode::Balanced
                } else {
                    PerfMode::Gaming
                };
                mode_done_cell.set(target);
                render(&tile_c, target);
                let lock = Arc::clone(&rt.perf_write_lock);
                let sock = rt.socket_path.clone();
                let orch = Arc::clone(&rt.perf_orchestrator);
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
                let mode_rb = Rc::clone(&mode_done_cell);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let _guard = lock.lock().await;
                        // Read-modify-write from disk so Domain 2 wallpaper gaming toggles are never clobbered.
                        let save_res = tokio::task::spawn_blocking(move || {
                            let perf_path = state_root_dir().join("performance.json");
                            let mut disk_cfg = niridesk_sys::load_user_desktop_state().performance;
                            disk_cfg.mode = target.as_slug().to_string();
                            if target != PerfMode::Gaming {
                                disk_cfg.work_mode = target.as_slug().to_string();
                            }
                            write_json_atomic(&perf_path, &disk_cfg)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        save_res?;
                        let ipc_ok = tokio::time::timeout(
                            Duration::from_millis(500),
                            IpcClient::send_oneshot(
                                &sock,
                                DaemonRequest::PerfSet {
                                    mode: target,
                                    auto_enabled: None,
                                },
                            ),
                        )
                        .await
                        .is_ok_and(|r| r.is_ok());
                        if !ipc_ok {
                            let _outcome = orch.lock().await.apply_mode(target, false).await;
                        }
                        Ok::<_, String>(target)
                    },
                    move |res| match res {
                        Ok(applied) => {
                            let (title, _, _) = perf_mode_copy(applied, loc);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已切换为{title}模式。"),
                                UiLocale::EnUs => format!("Switched to {title} mode."),
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            mode_rb.set(prev);
                            render(&tile_done, prev);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换性能模式失败：{err}"),
                                UiLocale::EnUs => format!("Failed switching performance mode: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 4: Wi-Fi (live status, jumps to the Wi-Fi card).
    {
        let tile = tile_of(QuickTile::Wifi);
        match initial.network_status.as_ref() {
            Some(ns) if ns.wifi_enabled && ns.wifi_hardware_enabled => {
                match ns.active_ssid.as_deref() {
                    Some(ssid) if !ssid.trim().is_empty() => {
                        set_tile_state(&tile, true, BadgeKind::Ok, ssid.trim(), true);
                    }
                    _ => set_tile_state(
                        &tile,
                        true,
                        BadgeKind::Accent,
                        tr(loc, "已开启", "On"),
                        false,
                    ),
                }
            }
            Some(_) => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "已关闭", "Off"),
                false,
            ),
            None => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "不可用", "Unavailable"),
                false,
            ),
        }
        let coord_c = coord.clone();
        tile.btn
            .connect_clicked(move |_| coord_c.navigate_to(StudioTab::NetworkRemote, "net-wifi"));
    }

    // Tile 5: Bluetooth (live status, jumps to the Bluetooth card).
    {
        let tile = tile_of(QuickTile::Bluetooth);
        match initial.bluetooth.adapter.as_ref() {
            Some(a) if a.powered => {
                let connected = initial
                    .bluetooth
                    .devices
                    .iter()
                    .filter(|d| d.connected)
                    .count();
                if connected > 0 {
                    let txt = match loc {
                        UiLocale::ZhCn => format!("{connected} 台已连接"),
                        UiLocale::EnUs => format!("{connected} Connected"),
                    };
                    set_tile_state(&tile, true, BadgeKind::Ok, &txt, false);
                } else {
                    set_tile_state(
                        &tile,
                        true,
                        BadgeKind::Accent,
                        tr(loc, "已开启", "On"),
                        false,
                    );
                }
            }
            Some(_) => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "已关闭", "Off"),
                false,
            ),
            None => set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "无适配器", "No Adapter"),
                false,
            ),
        }
        let coord_c = coord.clone();
        tile.btn.connect_clicked(move |_| {
            coord_c.navigate_to(StudioTab::NetworkRemote, "net-bluetooth");
        });
    }

    // Tile 6: Anti-Crackle Guard (live probe + 1-click toggle).
    {
        let tile = tile_of(QuickTile::AudioGuard);
        let guard_on = Rc::new(Cell::new(false));
        let render = move |t: &QuickTileWidgets, st: &AudioGuardStatus| {
            let (kind, txt) = if st.is_enabled() {
                (BadgeKind::Ok, tr(loc, "已开启", "On"))
            } else if st.has_underbuffered_high_rate_usb() {
                (BadgeKind::Warn, tr(loc, "建议开启", "Suggested"))
            } else {
                (BadgeKind::Neutral, tr(loc, "已关闭", "Off"))
            };
            set_tile_state(t, st.is_enabled(), kind, txt, false);
        };
        set_tile_state(
            &tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "检测中", "Checking"),
            false,
        );
        if ro {
            disable_tile_read_only(&tile, loc);
        } else {
            {
                let tile_c = tile.clone();
                let on_c = Rc::clone(&guard_on);
                coord.spawn_scoped(runtime, probe_audio_xrun_guard_status(), move |st| {
                    on_c.set(st.is_enabled());
                    render(&tile_c, &st);
                });
            }
            let rt = runtime.clone();
            let coord_c = coord.clone();
            let tile_c = tile.clone();
            tile.btn.connect_clicked(move |b| {
                let want = !guard_on.get();
                b.set_sensitive(false);
                let b_done = b.clone();
                let tile_done = tile_c.clone();
                let on_done = Rc::clone(&guard_on);
                let coord_done = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let res = apply_audio_xrun_guard(want).await.map(|_| ());
                        (res.is_ok(), probe_audio_xrun_guard_status().await)
                    },
                    move |(ok, st)| {
                        b_done.set_sensitive(true);
                        on_done.set(st.is_enabled());
                        render(&tile_done, &st);
                        coord_done.toast(match (ok, st.is_enabled()) {
                            (true, true) => {
                                tr(loc, "防爆音护盾已开启。", "Anti-Crackle Guard enabled.")
                            }
                            (true, false) => {
                                tr(loc, "防爆音护盾已关闭。", "Anti-Crackle Guard disabled.")
                            }
                            (false, _) => tr(
                                loc,
                                "防爆音护盾切换失败，可在音频页查看详情。",
                                "Could not toggle the guard; see the Audio page for details.",
                            ),
                        });
                    },
                );
            });
        }
    }

    // Tile 7: Do Not Disturb (daemon IPC; greyed out when the shell daemon is offline).
    {
        let tile = tile_of(QuickTile::DoNotDisturb);
        let dnd = Rc::new(Cell::new(
            initial.daemon_online && initial.shell_snapshot.dnd_enabled,
        ));
        let render = move |t: &QuickTileWidgets, on: bool| {
            set_tile_state(
                t,
                on,
                if on {
                    BadgeKind::Accent
                } else {
                    BadgeKind::Neutral
                },
                if on {
                    tr(loc, "已开启", "On")
                } else {
                    tr(loc, "已关闭", "Off")
                },
                false,
            );
        };
        render(&tile, dnd.get());
        if ro {
            disable_tile_read_only(&tile, loc);
        } else if !initial.daemon_online {
            set_tile_state(
                &tile,
                false,
                BadgeKind::Neutral,
                tr(loc, "未连接", "Offline"),
                false,
            );
            tile.btn.set_sensitive(false);
            tile.btn.set_tooltip_text(Some(tr(
                loc,
                "桌面守护未运行，暂时无法切换勿扰模式",
                "The desktop shell is not running, so Do Not Disturb is unavailable",
            )));
        } else {
            let rt = runtime.clone();
            let tile_c = tile.clone();
            let coord_c = coord.clone();
            tile.btn.connect_clicked(move |_| {
                let prev = dnd.get();
                let next = !prev;
                dnd.set(next);
                render(&tile_c, next);
                let sock = rt.socket_path.clone();
                let coord_done = coord_c.clone();
                let tile_done = tile_c.clone();
                let dnd_done = Rc::clone(&dnd);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        tokio::time::timeout(
                            Duration::from_millis(600),
                            IpcClient::send_oneshot(&sock, DaemonRequest::DoNotDisturbToggle),
                        )
                        .await
                        .map_err(|_| tr(loc, "桌面守护响应超时", "Shell daemon timed out").to_string())?
                        .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(_) => coord_done.toast(if next {
                            tr(loc, "勿扰模式已开启。", "Do Not Disturb turned on.")
                        } else {
                            tr(loc, "勿扰模式已关闭。", "Do Not Disturb turned off.")
                        }),
                        Err(err) => {
                            dnd_done.set(prev);
                            render(&tile_done, prev);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换勿扰模式失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Do Not Disturb: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    },
                );
            });
        }
    }

    // Tile 8: Health & Backup (status + exact destination mirror the live health strip).
    let audit_tile = tile_of(QuickTile::HealthBackup);
    let health_tile_target: Rc<Cell<(StudioTab, &'static str)>> =
        Rc::new(Cell::new((StudioTab::ConfigsAudit, "system-audit")));
    {
        let coord_c = coord.clone();
        let target_c = Rc::clone(&health_tile_target);
        audit_tile.btn.connect_clicked(move |_| {
            let (tab, card_id) = target_c.get();
            coord_c.navigate_to(tab, card_id);
        });
    }
    let sync_health_tile: HealthTileSyncFn = {
        let audit_w = audit_tile;
        let target_w = Rc::clone(&health_tile_target);
        Rc::new(move |active, kind, text, target| {
            target_w.set(target);
            set_tile_state(&audit_w, active, kind, text, false);
            let tip = format_health_tile_tooltip(target, loc);
            audit_w.btn.set_tooltip_text(Some(&tip));
            audit_w
                .btn
                .update_property(&[gtk4::accessible::Property::Label(&tip)]);
        })
    };

    let sync_wireless_chip: WirelessChipSyncFn = {
        let chip_w = wireless_chip_btn;
        Rc::new(move |snap: &WirelessBatterySnapshot| {
            if let Some(view) = build_wireless_chip_view(&snap.devices, loc) {
                let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let icon = safe_icon(Some(view.icon_name), "battery-good-symbolic");
                icon.set_pixel_size(14);
                chip_box.append(&icon);

                if let Some(ref raw_name) = view.raw_device_name {
                    let name_lbl = gtk4::Label::new(Some(raw_name));
                    name_lbl.add_css_class("nd-caption");
                    name_lbl.add_css_class("nd-user-content");
                    configure_ellipsize(&name_lbl, 20);
                    chip_box.append(&name_lbl);
                } else if let Some(ref loc_lbl) = view.localized_label {
                    let sum_lbl = gtk4::Label::new(Some(loc_lbl));
                    sum_lbl.add_css_class("nd-caption");
                    chip_box.append(&sum_lbl);
                }

                let pct_badge = gtk4::Label::new(None);
                set_badge_state(&pct_badge, view.badge_kind, &format!("{}%", view.pct));
                pct_badge.add_css_class("nd-badge-inline");
                pct_badge.add_css_class("nd-tabular");
                chip_box.append(&pct_badge);

                chip_w.set_child(Some(&chip_box));
                chip_w.set_visible(true);
            } else {
                chip_w.set_visible(false);
            }
        })
    };

    qc_body.append(&qc_grid);

    // Wave 1 & Wave 2 Deep Subsystem Cockpit Strip (aligned 4-across beneath the 2×4 grid)
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(2);
    qc_body.append(&sep);

    let deep_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let deep_lbl = gtk4::Label::new(Some(tr(
        loc,
        "底层引擎实时状态 · 点击直达对应工作台",
        "LIVE SUBSYSTEM TELEMETRY · CLICK TO OPEN",
    )));
    deep_lbl.add_css_class("nd-overline");
    deep_lbl.set_halign(gtk4::Align::Start);
    deep_lbl.set_hexpand(true);
    deep_hdr.append(&deep_lbl);
    qc_body.append(&deep_hdr);

    let cockpit_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mut cockpit_tiles: Vec<(CockpitSignal, CockpitTileWidgets)> =
        Vec::with_capacity(CockpitSignal::ALL.len());
    for (idx, sig) in CockpitSignal::ALL.iter().enumerate() {
        let tile = build_cockpit_tile(*sig, loc);
        let (target_tab, target_card) = sig.target();
        let coord_j = coord.clone();
        tile.btn.connect_clicked(move |_| {
            coord_j.navigate_to(target_tab, target_card);
        });
        cockpit_grid.attach(&tile.btn, idx as i32, 0, 1, 1);
        cockpit_tiles.push((*sig, tile));
    }
    qc_body.append(&cockpit_grid);

    // Hydrate all 4 deep cockpit indicators asynchronously off the UI thread (`spawn_scoped`).
    let cockpit_of = |sig: CockpitSignal| -> CockpitTileWidgets {
        cockpit_tiles
            .iter()
            .find(|(s, _)| *s == sig)
            .map(|(_, w)| w.clone())
            .unwrap_or_else(|| build_cockpit_tile(sig, loc))
    };

    // Defer secondary subsystem probes until hydration finishes so cold start never fires
    // all 8 probes twice within ~500ms; `on_hydrated_once` still fires them if `preserve_active`
    // keeps Home mounted across hydration (e.g. Ctrl+K open during startup).
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let vpn_w = cockpit_of(CockpitSignal::VpnTunnels);
        let proxy_w = cockpit_of(CockpitSignal::SystemProxy);
        let ec_w = cockpit_of(CockpitSignal::EchoCancel);
        let timers_w = cockpit_of(CockpitSignal::ActiveTimers);
        coord.on_hydrated_once(move || {
            // 1. VPN / WireGuard (`niridesk_sys::net_advanced`)
            {
                let tile_w = vpn_w;
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::time::timeout(Duration::from_secs(4), async {
                            tokio::join!(probe_wireguard_interfaces(), probe_nm_saved_connections())
                        })
                        .await
                        .unwrap_or_default()
                    },
                    move |(wg_ifaces, nm_conns)| {
                        let view = classify_vpn_signal(&wg_ifaces, &nm_conns, loc);
                        apply_cockpit_tile_view(&tile_w, &view);
                    },
                );
            }

            // 2. Isolated System Proxy (`niridesk_sys::net_advanced`)
            {
                let tile_w = proxy_w;
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::time::timeout(
                            Duration::from_secs(2),
                            tokio::task::spawn_blocking(probe_system_proxy_config),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default()
                    },
                    move |cfg| {
                        let view = classify_proxy_signal(&cfg, loc);
                        apply_cockpit_tile_view(&tile_w, &view);
                    },
                );
            }

            // 3. PipeWire WebRTC Echo-Cancel (`niridesk_sys::audio_profiles`)
            {
                let tile_w = ec_w;
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::time::timeout(Duration::from_secs(4), probe_echo_cancel_status())
                            .await
                            .ok()
                    },
                    move |status_opt| {
                        let st = status_opt.unwrap_or(EchoCancelStatus {
                            conf_installed: false,
                            conf_path: Default::default(),
                            module_available: false,
                            webrtc_aec_available: false,
                            runtime_node_active: false,
                            options: Default::default(),
                            easyeffects: Default::default(),
                        });
                        let view = classify_echo_cancel_signal(&st, loc);
                        apply_cockpit_tile_view(&tile_w, &view);
                    },
                );
            }

            // 4. Active System & User Systemd Timers (`niridesk_sys::timers_smart`)
            {
                let tile_w = timers_w;
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::time::timeout(Duration::from_secs(5), async {
                            tokio::join!(
                                list_systemd_timers(TimerScope::System),
                                list_systemd_timers(TimerScope::User)
                            )
                        })
                        .await
                        .unwrap_or_default()
                    },
                    move |(sys_timers, user_timers)| {
                        let view = classify_timers_signal(&sys_timers, &user_timers, loc);
                        apply_cockpit_tile_view(&tile_w, &view);
                    },
                );
            }
        });
    }

    QuickControlsHandles {
        card: qc_card,
        sync_health_tile,
        sync_wireless_chip,
    }
}

/// Build Card 3 (`"home-launchpad"`): 2×2 Plain-Language Launchpad.
pub(super) fn build_launchpad_card(coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    let (lp_card, _lp_actions, lp_body) = build_section_card(
        tr(loc, "快速直达工作台", "Launchpad"),
        Some(tr(
            loc,
            "不知道设置藏在哪？从这里按用途直接进入对应的工作台。",
            "Not sure where a setting lives? Jump straight in by what you want to do.",
        )),
    );
    let lp_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    for (idx, spec) in LAUNCHPAD.iter().enumerate() {
        let (title, desc) = match loc {
            UiLocale::ZhCn => (spec.title_zh, spec.desc_zh),
            UiLocale::EnUs => (spec.title_en, spec.desc_en),
        };
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        let icon = safe_icon(Some(spec.icon_name), "applications-system-symbolic");
        icon.set_pixel_size(28);
        icon.add_css_class("nd-launch-icon");
        icon.set_valign(gtk4::Align::Center);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        col.set_hexpand(true);
        let t = gtk4::Label::new(Some(title));
        t.add_css_class("nd-section-title");
        t.set_halign(gtk4::Align::Start);
        configure_ellipsize(&t, 24);
        let d = gtk4::Label::new(Some(desc));
        d.add_css_class("nd-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_xalign(0.0);
        d.set_wrap(true);
        col.append(&t);
        col.append(&d);
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(16);
        arrow.set_valign(gtk4::Align::Center);
        row.append(&icon);
        row.append(&col);
        row.append(&arrow);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("nd-launch-card");
        btn.set_hexpand(true);
        btn.set_tooltip_text(Some(desc));
        btn.update_property(&[gtk4::accessible::Property::Label(title)]);
        set_pointer(&btn);
        let coord_c = coord.clone();
        let (tab, card_id) = (spec.tab, spec.card_id);
        btn.connect_clicked(move |_| coord_c.navigate_to(tab, card_id));
        lp_grid.attach(&btn, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
    lp_body.append(&lp_grid);
    lp_card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;
    use niridesk_sys::{
        EasyEffectsStatus, EchoCancelOptions, WirelessBatterySource, WirelessChargingState,
        WirelessDeviceKind,
    };

    #[test]
    fn wireless_chip_view_handles_single_multiple_and_empty_devices() {
        assert!(build_wireless_chip_view(&[], UiLocale::ZhCn).is_none());

        let mk = |name: &str, kind: WirelessDeviceKind, pct: Option<u8>| WirelessBatteryDevice {
            id: name.into(),
            name: name.into(),
            kind,
            source: WirelessBatterySource::UPower,
            percent: pct,
            charging_state: WirelessChargingState::Discharging,
            needs_udev_permission: pct.is_none(),
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        };

        let single = build_wireless_chip_view(
            &[mk("Razer Viper", WirelessDeviceKind::Mouse, Some(64))],
            UiLocale::ZhCn,
        )
        .unwrap();
        assert_eq!(single.raw_device_name.as_deref(), Some("Razer Viper"));
        assert_eq!(single.pct, 64);
        assert_eq!(single.badge_kind, BadgeKind::Ok);

        let multi = build_wireless_chip_view(
            &[
                mk("Mouse", WirelessDeviceKind::Mouse, Some(80)),
                mk("Headset", WirelessDeviceKind::Headset, Some(9)),
                mk("Locked", WirelessDeviceKind::Mouse, None),
            ],
            UiLocale::ZhCn,
        )
        .unwrap();
        assert_eq!(multi.pct, 9);
        assert_eq!(multi.badge_kind, BadgeKind::Err);
        let lbl = multi.localized_label.unwrap();
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &lbl), Ok(()));

        let multi_en = build_wireless_chip_view(
            &[
                mk("Mouse", WirelessDeviceKind::Mouse, Some(80)),
                mk("Keyboard", WirelessDeviceKind::Keyboard, Some(22)),
            ],
            UiLocale::EnUs,
        )
        .unwrap();
        assert_eq!(multi_en.pct, 22);
        assert_eq!(multi_en.badge_kind, BadgeKind::Warn);
        assert_eq!(
            validate_single_language_copy(
                UiLocale::EnUs,
                multi_en.localized_label.as_deref().unwrap()
            ),
            Ok(())
        );
    }

    #[test]
    fn cockpit_signal_classifiers_cover_states_and_pass_single_language_audit() {
        let mk_timer = |unit: &str, state: &str| SystemdTimerInfo {
            unit: unit.into(),
            activates: "svc.service".into(),
            scope: TimerScope::System,
            next_unix_usec: None,
            left_usec: None,
            last_unix_usec: None,
            passed_usec: None,
            next_text: None,
            left_text: None,
            last_text: None,
            passed_text: None,
            active_state: state.into(),
            sub_state: "waiting".into(),
            enabled_state: "enabled".into(),
            description: String::new(),
            is_protected: false,
        };
        let mk_echo = |mod_ok: bool, conf: bool, active: bool, ee_run: bool| EchoCancelStatus {
            conf_installed: conf,
            conf_path: "/tmp/52.conf".into(),
            module_available: mod_ok,
            webrtc_aec_available: mod_ok,
            runtime_node_active: active,
            options: EchoCancelOptions::default(),
            easyeffects: EasyEffectsStatus {
                installed: ee_run,
                binary_path: None,
                flatpak_installed: false,
                running: ee_run,
            },
        };

        for loc in UiLocale::ALL {
            for sig in CockpitSignal::ALL {
                validate_single_language_copy(loc, sig.title(loc)).unwrap();
                validate_single_language_copy(loc, sig.hint(loc)).unwrap();
                assert_ne!(sig.target().0, StudioTab::Home);
            }

            // VPN states
            for view in [
                classify_vpn_signal(&[], &[], loc),
                classify_vpn_signal(
                    &[WireGuardInterfaceInfo {
                        interface: "wg0".into(),
                        operstate: "down".into(),
                        ..Default::default()
                    }],
                    &[],
                    loc,
                ),
                classify_vpn_signal(
                    &[WireGuardInterfaceInfo {
                        interface: "wg0".into(),
                        operstate: "up".into(),
                        ..Default::default()
                    }],
                    &[],
                    loc,
                ),
                classify_vpn_signal(
                    &[
                        WireGuardInterfaceInfo {
                            interface: "wg0".into(),
                            operstate: "up".into(),
                            ..Default::default()
                        },
                        WireGuardInterfaceInfo {
                            interface: "wg1".into(),
                            operstate: "up".into(),
                            ..Default::default()
                        },
                    ],
                    &[],
                    loc,
                ),
            ] {
                validate_single_language_copy(loc, &view.badge_text).unwrap();
                if !view.detail_is_raw {
                    validate_single_language_copy(loc, &view.detail_text).unwrap();
                }
            }

            // Proxy states
            for cfg in [
                SystemProxyConfig::default(),
                SystemProxyConfig {
                    enabled: true,
                    http_proxy: "http://127.0.0.1:7890".into(),
                    https_proxy: String::new(),
                    all_proxy: "socks5h://127.0.0.1:1080".into(),
                    no_proxy: String::new(),
                },
                SystemProxyConfig {
                    enabled: true,
                    http_proxy: String::new(),
                    https_proxy: String::new(),
                    all_proxy: "socks5://127.0.0.1:1080".into(),
                    no_proxy: String::new(),
                },
            ] {
                let view = classify_proxy_signal(&cfg, loc);
                validate_single_language_copy(loc, &view.badge_text).unwrap();
                validate_single_language_copy(loc, &view.detail_text).unwrap();
            }

            // Echo-cancel states
            for st in [
                mk_echo(false, false, false, false),
                mk_echo(true, false, false, false),
                mk_echo(true, true, false, false),
                mk_echo(true, true, true, false),
                mk_echo(true, false, false, true),
            ] {
                let view = classify_echo_cancel_signal(&st, loc);
                validate_single_language_copy(loc, &view.badge_text).unwrap();
                validate_single_language_copy(loc, &view.detail_text).unwrap();
            }

            // Timers states
            for (sys, user) in [
                (vec![], vec![]),
                (vec![mk_timer("fstrim.timer", "inactive")], vec![]),
                (
                    vec![mk_timer("fstrim.timer", "active")],
                    vec![mk_timer("backup.timer", "active")],
                ),
                (vec![mk_timer("broken.timer", "failed")], vec![]),
            ] {
                let view = classify_timers_signal(&sys, &user, loc);
                validate_single_language_copy(loc, &view.badge_text).unwrap();
                validate_single_language_copy(loc, &view.detail_text).unwrap();
            }
        }
    }

    #[test]
    fn quick_tiles_and_launchpad_copy_are_strict_single_language() {
        for loc in UiLocale::ALL {
            for tile in QuickTile::ALL {
                validate_single_language_copy(loc, tile.title(loc)).unwrap();
                validate_single_language_copy(loc, tile.hint(loc)).unwrap();
            }
            for spec in LAUNCHPAD {
                assert_ne!(spec.tab, StudioTab::Home);
                let (t, d) = match loc {
                    UiLocale::ZhCn => (spec.title_zh, spec.desc_zh),
                    UiLocale::EnUs => (spec.title_en, spec.desc_en),
                };
                validate_single_language_copy(loc, t).unwrap();
                validate_single_language_copy(loc, d).unwrap();
            }
            for txt in [
                tr(
                    loc,
                    "底层引擎实时状态 · 点击直达对应工作台",
                    "LIVE SUBSYSTEM TELEMETRY · CLICK TO OPEN",
                ),
                tr(loc, "正在读取状态…", "Reading state..."),
                tr(loc, "检测中", "Probing"),
            ] {
                validate_single_language_copy(loc, txt).unwrap();
            }
            for target in [
                (StudioTab::ConfigsAudit, "system-audit"),
                (StudioTab::ConfigsAudit, "pacnew-resolver"),
                (StudioTab::ConfigsAudit, "kernel-tunables"),
                (StudioTab::StorageServices, "storage-zram-maint"),
                (StudioTab::PackagesSecurity, "pkg-security"),
            ] {
                let tip = format_health_tile_tooltip(target, loc);
                validate_single_language_copy(loc, &tip)
                    .unwrap_or_else(|e| panic!("health tile tooltip {tip:?} ({loc}) -> {e}"));
            }
        }
    }
}
