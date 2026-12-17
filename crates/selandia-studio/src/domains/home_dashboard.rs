//! Home — Flagship System Overview Dashboard (`StudioTab::Home`, Studio's default landing page).
//!
//! The one page a complete Linux beginner sees first. It answers three questions at a glance —
//! "what machine is this?", "is anything wrong, and can you fix it for me?", and "where do I go
//! for X?" — without requiring the user to know which of the 10 domains owns a setting.
//!
//! - **Card 1 · Machine Overview & Health** (`home-overview` / `home-autofix`): live OS name,
//!   kernel, CPU model + topology, primary GPU (+ multi-GPU count), RAM and root-disk usage
//!   meters, session status and uptime, plus an actionable health strip built from the 7-layer
//!   audit (`StudioInitialData::health_audit`) and live off-thread wireless peripheral battery probe
//!   (`probe_wireless_battery_snapshot(None)`). Known fixable warnings get an inline
//!   **One-Click Fix** button:
//!   - `THP=always` -> `apply_thp_mode_via_polkit("madvise")` (Polkit, confirmed first)
//!   - under-buffered high-rate USB audio -> `apply_audio_xrun_guard(true)` (confirmed first)
//!   - host firewall inactive -> `toggle_host_firewall_via_polkit(true)` (Polkit, confirmed first)
//!   - wireless peripheral udev permission needed -> `install_peripheral_udev_rules_via_polkit()` (Polkit, confirmed first)
//!   - BlueZ battery reporting disabled on Bluetooth-equipped machine -> `set_bluez_experimental_via_polkit(true)` (Polkit, confirmed first)
//! - **Card 2 · Quick Controls** (`home-quick`): 8 tactile tiles (dark/light, night light,
//!   gaming/balanced, Wi-Fi, Bluetooth, anti-crackle guard, Do Not Disturb, health & backup) plus
//!   a live wireless battery status chip when readable wireless batteries are detected (clicks to
//!   `"perf-wireless-battery"`).
//! - **Card 3 · Launchpad** (`home-launchpad`): 4 plain-language shortcuts into the domains.
//!
//! **Reads**: `/etc/os-release`, `/proc/sys/kernel/osrelease`, `/proc/meminfo`, `/proc/uptime`,
//! `/proc/cpuinfo` (tiny procfs/etc reads, no subprocesses on the UI thread) and the already
//! hydrated `StudioInitialData`. GPU discovery falls back to `discover_gpus()` on a blocking pool.
//! **Writes**: only through existing `selandia-sys` / IPC paths (`night-light.json`,
//! `performance.json`, `PerfSet`, `DoNotDisturbToggle`, Polkit helpers). It never edits `/etc`
//! itself and never hardcodes hardware (Rule 1): every probe degrades to a calm "Unavailable".
//!
//! **Fault isolation (Rule 3.2)**: every tile and fix is independent; a missing NetworkManager,
//! BlueZ, firewall backend, telemetry sampler, or daemon only greys out its own tile. All async
//! callbacks run through `DomainCoordinator::spawn_scoped`, so results that arrive after a locale
//! or hydration rebuild are dropped instead of touching destroyed widgets.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{ColorMode, tr, validate_single_language_copy};
use selandia_ipc::{DaemonRequest, IpcClient, PerfMode, StudioTab, UiLocale};
use selandia_sys::{
    AudioGuardStatus, AuditSeverity, GpuDeviceInfo, HealthAuditItem, SystemHealthAuditReport,
    SystemOpsError, WirelessBatteryDevice, WirelessBatterySnapshot, apply_audio_xrun_guard,
    apply_thp_mode_via_polkit, detect_installed_host_firewall, discover_gpus,
    install_peripheral_udev_rules_via_polkit, probe_audio_xrun_guard_status,
    probe_wireless_battery_snapshot, run_seven_layer_health_audit, set_bluez_experimental_via_polkit,
    state_root_dir, toggle_host_firewall_via_polkit,
};

use super::performance_gaming::wireless_battery::{
    battery_percent_badge_kind, device_kind_fallback_name,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, confirm_destructive, create_domain_scroller, make_pill_button, safe_icon,
    set_badge_state, set_pointer,
};
use crate::i18n_helpers::{format_bytes_compact, perf_mode_copy};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

// ============================================================================
// Pure, unit-tested probes & classifiers (no GTK)
// ============================================================================

/// Extract `PRETTY_NAME` (falling back to `NAME`) from `/etc/os-release` content.
pub fn parse_os_release_pretty_name(raw: &str) -> Option<String> {
    let mut name: Option<String> = None;
    for line in raw.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let clean = value.trim().trim_matches('"').trim_matches('\'').trim();
        if clean.is_empty() {
            continue;
        }
        match key.trim() {
            "PRETTY_NAME" => return Some(clean.to_string()),
            "NAME" => name = Some(clean.to_string()),
            _ => {}
        }
    }
    name
}

/// Parse `(MemTotal, MemAvailable)` in bytes from `/proc/meminfo` content.
pub fn parse_meminfo_total_available(raw: &str) -> Option<(u64, u64)> {
    let mut total: Option<u64> = None;
    let mut avail: Option<u64> = None;
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let key = parts.next();
        let kib = parts.next().and_then(|v| v.parse::<u64>().ok());
        match (key, kib) {
            (Some("MemTotal:"), Some(v)) => total = Some(v.saturating_mul(1024)),
            (Some("MemAvailable:"), Some(v)) => avail = Some(v.saturating_mul(1024)),
            _ => {}
        }
    }
    match (total, avail) {
        (Some(t), Some(a)) if t > 0 => Some((t, a.min(t))),
        _ => None,
    }
}

/// Parse the first `model name` from `/proc/cpuinfo` content (x86_64 layout).
pub fn parse_cpuinfo_model(raw: &str) -> Option<String> {
    raw.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name")
            .then(|| value.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
    })
}

/// Parse whole seconds of uptime from `/proc/uptime` content.
pub fn parse_uptime_secs(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    let secs = first.parse::<f64>().ok()?;
    (secs.is_finite() && secs >= 0.0).then_some(secs as u64)
}

/// Human uptime in pure single-language copy (`3 天 4 小时` / `3d 4h`).
pub fn format_uptime(secs: u64, loc: UiLocale) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    match (loc, days > 0, hours > 0) {
        (UiLocale::ZhCn, true, _) => format!("已运行 {days} 天 {hours} 小时"),
        (UiLocale::ZhCn, false, true) => format!("已运行 {hours} 小时 {mins} 分钟"),
        (UiLocale::ZhCn, false, false) => format!("已运行 {mins} 分钟"),
        (UiLocale::EnUs, true, _) => format!("Up {days}d {hours}h"),
        (UiLocale::EnUs, false, true) => format!("Up {hours}h {mins}m"),
        (UiLocale::EnUs, false, false) => format!("Up {mins}m"),
    }
}

/// Pick the GPU to headline: the one driving a connected display first (what the user is
/// looking at), otherwise the first enumerated DRM card. Never assumes a vendor/PCI slot.
pub fn pick_primary_gpu(gpus: &[GpuDeviceInfo]) -> Option<&GpuDeviceInfo> {
    gpus.iter()
        .find(|g| g.has_connected_display)
        .or_else(|| gpus.first())
}

/// One-click remediations the Home health strip can perform directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HomeFix {
    /// `THP=always` -> `madvise` via Polkit (`/etc/tmpfiles.d/99-selandia-thp-madvise.conf`).
    ThpMadvise,
    /// High-rate USB audio sink with too little ALSA headroom -> universal XRUN guard.
    AudioXrunGuard,
    /// No active host firewall -> enable the installed `ufw` / `firewalld` via Polkit.
    HostFirewall,
}

/// Classify a 7-layer audit item into a directly fixable remediation.
///
/// Matching relies on the stable machine-formatted English detail tokens emitted by
/// `run_seven_layer_health_audit` (`THP: always`, `high-rate USB headroom: low`,
/// `Firewall: disabled`) plus the layer index, NOT on localized prose, so a copy edit in the
/// Chinese strings can never silently disable a fix button.
pub fn classify_audit_fix(item: &HealthAuditItem) -> Option<HomeFix> {
    if item.severity == AuditSeverity::Ok {
        return None;
    }
    let detail = item.detail_en.as_str();
    match item.layer_index {
        6 if detail.contains("THP: always") => Some(HomeFix::ThpMadvise),
        3 if detail.contains("high-rate USB headroom: low") => Some(HomeFix::AudioXrunGuard),
        7 if detail.contains("Firewall: disabled") => Some(HomeFix::HostFirewall),
        _ => None,
    }
}

/// Deep link (tab, card) that explains / owns a given audit layer, for non-fixable findings.
pub const fn deep_link_for_layer(layer_index: u8) -> (StudioTab, &'static str) {
    match layer_index {
        1 => (StudioTab::ConfigsAudit, "configs-editor"),
        2 => (StudioTab::PerformanceGaming, "perf-gpu-routing"),
        3 => (StudioTab::AudioCapture, "audio-master"),
        6 => (StudioTab::ConfigsAudit, "kernel-tunables"),
        7 => (StudioTab::PackagesSecurity, "pkg-security"),
        _ => (StudioTab::ConfigsAudit, "system-audit"),
    }
}

/// Copy for each one-click fix: `(confirm heading, confirm body, accept label, success toast)`.
pub const fn fix_copy(
    fix: HomeFix,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match (fix, loc) {
        (HomeFix::ThpMadvise, UiLocale::ZhCn) => (
            "将透明大页切换为按需模式",
            "将通过系统授权写入 /etc/tmpfiles.d/99-selandia-thp-madvise.conf 并立即生效，原有配置会先自动备份，可在配置管理与体检页随时改回。",
            "授权并修复",
            "透明大页已切换为按需模式。",
        ),
        (HomeFix::ThpMadvise, UiLocale::EnUs) => (
            "Switch Transparent Huge Pages to madvise",
            "Writes /etc/tmpfiles.d/99-selandia-thp-madvise.conf via Polkit and applies it live. The previous config is backed up first and can be reverted on the Configs & Audit page.",
            "Authorize & Fix",
            "Transparent Huge Pages switched to madvise.",
        ),
        (HomeFix::AudioXrunGuard, UiLocale::ZhCn) => (
            "开启防爆音护盾",
            "将为高采样率 USB 声卡写入缓冲保护配置并重启 PipeWire 音频服务，正在播放的声音会短暂中断约一秒。",
            "开启护盾",
            "防爆音护盾已开启。",
        ),
        (HomeFix::AudioXrunGuard, UiLocale::EnUs) => (
            "Enable the Anti-Crackle Guard",
            "Writes buffer headroom rules for high-sample-rate USB audio devices and restarts PipeWire. Playing audio pauses for about one second.",
            "Enable Guard",
            "Anti-Crackle Guard enabled.",
        ),
        (HomeFix::HostFirewall, UiLocale::ZhCn) => (
            "启用主机防火墙",
            "将通过系统授权启用已安装的防火墙并设为开机自启，默认拦截外部主动连接，正常上网不受影响。",
            "授权并启用",
            "主机防火墙已启用。",
        ),
        (HomeFix::HostFirewall, UiLocale::EnUs) => (
            "Enable Host Firewall",
            "Enables the installed firewall via Polkit and starts it at boot. Unsolicited inbound connections are blocked; normal browsing is unaffected.",
            "Authorize & Enable",
            "Host firewall enabled.",
        ),
    }
}

/// One-click wireless battery readiness fixes surfaced in the Home health area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WirelessHomeFix {
    /// Install universal `/etc/udev/rules.d/65-selandia-rgb.rules` `uaccess` rule via Polkit.
    PeripheralUdevAccess,
    /// Enable `[General] Experimental = true` in `/etc/bluetooth/main.conf` via Polkit.
    BluezBatteryReporting,
}

/// Pure single-language copy for wireless battery readiness fixes:
/// `(confirm heading, confirm body, accept label, success toast)`.
pub const fn wireless_fix_copy(
    fix: WirelessHomeFix,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match (fix, loc) {
        (WirelessHomeFix::PeripheralUdevAccess, UiLocale::ZhCn) => (
            "一键修复外设电量读取权限",
            "将通过 Polkit 安装通用规则 /etc/udev/rules.d/65-selandia-rgb.rules 并刷新外设权限（修改前会自动备份原有规则），使当前桌面会话可只读读取无线外设电量。",
            "授权并修复",
            "已修复外设电量权限，正在刷新电池读数。",
        ),
        (WirelessHomeFix::PeripheralUdevAccess, UiLocale::EnUs) => (
            "Fix Peripheral Battery Read Access",
            "Installs universal /etc/udev/rules.d/65-selandia-rgb.rules via Polkit (backing up any existing file first) and reloads udev rules so your session can read wireless device batteries.",
            "Authorize & Fix",
            "Peripheral battery permissions fixed; refreshing readings.",
        ),
        (WirelessHomeFix::BluezBatteryReporting, UiLocale::ZhCn) => (
            "一键开启蓝牙电量报告",
            "将通过 Polkit 备份并更新 /etc/bluetooth/main.conf 以开启 BlueZ 实验协议并重启 bluetooth.service，期间已连接的蓝牙外设可能短时重连。",
            "授权并开启",
            "已开启蓝牙电量报告，正在刷新外设状态。",
        ),
        (WirelessHomeFix::BluezBatteryReporting, UiLocale::EnUs) => (
            "Enable Bluetooth Battery Reporting",
            "Backs up and updates /etc/bluetooth/main.conf via Polkit to enable BlueZ Experimental battery reporting and restarts bluetooth.service. Active Bluetooth devices may briefly reconnect.",
            "Authorize & Enable",
            "Bluetooth battery reporting enabled; refreshing status.",
        ),
    }
}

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

/// Return `text` when it is pure single-language copy for `loc`, otherwise a safe fallback.
fn sanitize_copy(
    text: &str,
    fallback_zh: &'static str,
    fallback_en: &'static str,
    loc: UiLocale,
) -> String {
    let trimmed = text.trim();
    if !trimmed.is_empty() && validate_single_language_copy(loc, trimmed).is_ok() {
        trimmed.to_string()
    } else {
        tr(loc, fallback_zh, fallback_en).to_string()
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
// Tiny GTK helpers
// ============================================================================

fn read_trimmed(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// A key/value statistic tile inside the machine overview grid.
struct StatTile {
    root: gtk4::Box,
    value: gtk4::Label,
    caption: gtk4::Label,
    meter: Option<gtk4::ProgressBar>,
}

fn build_stat_tile(icon_name: &str, key: &str, with_meter: bool) -> StatTile {
    let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    root.add_css_class("nyx-subcard");
    root.add_css_class("nyx-home-stat");
    root.set_hexpand(true);

    let icon = safe_icon(Some(icon_name), "computer-symbolic");
    icon.set_pixel_size(20);
    icon.set_valign(gtk4::Align::Start);
    icon.add_css_class("nyx-home-stat-icon");

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    let key_lbl = gtk4::Label::new(Some(key));
    key_lbl.add_css_class("nyx-overline");
    key_lbl.set_halign(gtk4::Align::Start);
    let value = gtk4::Label::new(None);
    value.add_css_class("nyx-nav-title");
    value.set_halign(gtk4::Align::Start);
    configure_ellipsize(&value, 34);
    let caption = gtk4::Label::new(None);
    caption.add_css_class("nyx-caption");
    caption.set_halign(gtk4::Align::Start);
    configure_ellipsize(&caption, 40);

    col.append(&key_lbl);
    col.append(&value);
    let meter = with_meter.then(|| {
        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nyx-meter");
        pb.set_hexpand(true);
        col.append(&pb);
        pb
    });
    col.append(&caption);

    root.append(&icon);
    root.append(&col);
    StatTile {
        root,
        value,
        caption,
        meter,
    }
}

/// Set a raw, machine-provided string (OS name, CPU/GPU model, kernel, SSID...) and mark it as
/// user content so the strict single-language audit never rewrites real hardware names.
fn set_raw_text(lbl: &gtk4::Label, text: &str) {
    lbl.set_text(text);
    lbl.set_tooltip_text(Some(text));
    lbl.add_css_class("nyx-user-content");
}

fn set_meter(meter: Option<&gtk4::ProgressBar>, fraction: f64) {
    let Some(pb) = meter else {
        return;
    };
    let f = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    pb.set_fraction(f);
    pb.remove_css_class("warn");
    pb.remove_css_class("err");
    if f >= 0.92 {
        pb.add_css_class("err");
    } else if f >= 0.80 {
        pb.add_css_class("warn");
    }
}

fn usage_caption(used: u64, total: u64, loc: UiLocale) -> String {
    let pct = if total > 0 {
        ((used as f64 / total as f64) * 100.0).round() as u64
    } else {
        0
    };
    match loc {
        UiLocale::ZhCn => format!(
            "已用 {pct}%，剩余 {}",
            format_bytes_compact(total.saturating_sub(used))
        ),
        UiLocale::EnUs => format!(
            "{pct}% used, {} free",
            format_bytes_compact(total.saturating_sub(used))
        ),
    }
}

fn apply_gpu_to_labels(
    value: &gtk4::Label,
    caption: &gtk4::Label,
    gpus: &[GpuDeviceInfo],
    loc: UiLocale,
) {
    match pick_primary_gpu(gpus) {
        Some(primary) => {
            let model = if primary.model_name.trim().is_empty() {
                primary.card_name.clone()
            } else {
                primary.model_name.clone()
            };
            set_raw_text(value, &model);
            let driver = if primary.driver.trim().is_empty() {
                "?"
            } else {
                primary.driver.trim()
            };
            let caption_txt = match (loc, gpus.len()) {
                (UiLocale::ZhCn, n) if n > 1 => format!("驱动 {driver}，共 {n} 块显卡"),
                (UiLocale::ZhCn, _) => format!("驱动 {driver}"),
                (UiLocale::EnUs, n) if n > 1 => format!("Driver {driver}, {n} GPUs total"),
                (UiLocale::EnUs, _) => format!("Driver {driver}"),
            };
            set_raw_text(caption, &caption_txt);
        }
        None => {
            value.set_text(tr(loc, "未检测到独立渲染设备", "No render device detected"));
            caption.set_text(tr(loc, "已使用软件渲染回退", "Software rendering fallback"));
        }
    }
}

/// Swap a `gtk4::Image` icon only to names the active icon theme can actually resolve, so a
/// sparse icon theme never shows a missing-glyph box (mirrors `safe_icon`).
fn set_icon_safe(img: &gtk4::Image, preferred: &str, fallback: &str) {
    let Some(display) = gdk4::Display::default() else {
        return;
    };
    let theme = gtk4::IconTheme::for_display(&display);
    if theme.has_icon(preferred) {
        img.set_icon_name(Some(preferred));
    } else if theme.has_icon(fallback) {
        img.set_icon_name(Some(fallback));
    }
}

// ============================================================================
// Quick Control tile widget
// ============================================================================

#[derive(Clone)]
struct QuickTileWidgets {
    btn: gtk4::Button,
    badge: gtk4::Label,
}

fn build_quick_tile(kind: QuickTile, loc: UiLocale) -> QuickTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = safe_icon(Some(kind.icon_name()), "emblem-system-symbolic");
    icon.set_pixel_size(22);
    icon.add_css_class("nyx-quick-tile-icon");
    icon.set_halign(gtk4::Align::Start);
    icon.set_hexpand(true);
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nyx-badge");
    badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&badge, 12);
    top.append(&icon);
    top.append(&badge);

    let title = gtk4::Label::new(Some(kind.title(loc)));
    title.add_css_class("nyx-nav-title");
    title.set_halign(gtk4::Align::Start);
    title.set_hexpand(true);
    configure_ellipsize(&title, 16);
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    title_row.append(&title);
    if kind.navigates() {
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(14);
        arrow.add_css_class("nyx-quick-tile-arrow");
        title_row.append(&arrow);
    }

    col.append(&top);
    col.append(&title_row);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nyx-quick-tile");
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
        tile.badge.add_css_class("nyx-user-content");
    } else {
        tile.badge.remove_css_class("nyx-user-content");
    }
}

fn disable_tile_read_only(tile: &QuickTileWidgets, loc: UiLocale) {
    tile.btn.set_sensitive(false);
    tile.btn
        .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
}

// ============================================================================
// Health strip (Card 1, lower half) — render, re-run, and one-click fixes
// ============================================================================

/// Everything the health strip needs to re-render itself after an async audit or fix.
/// Cloned into button handlers; contains no self-reference, so no `Rc` cycles are created.
#[derive(Clone)]
struct HealthCtx {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    banner: gtk4::Box,
    summary_icon: gtk4::Image,
    summary_lbl: gtk4::Label,
    issues_box: gtk4::Box,
    rerun_btn: gtk4::Button,
    hero_badge: gtk4::Label,
    audit_tile: QuickTileWidgets,
    busy: Rc<Cell<bool>>,
}

fn health_counts(report: &SystemHealthAuditReport) -> (usize, usize) {
    let total = report.items.len();
    let ok = report
        .items
        .iter()
        .filter(|i| i.severity == AuditSeverity::Ok)
        .count();
    (ok, total)
}

fn render_health(ctx: &HealthCtx, report: Option<&SystemHealthAuditReport>) {
    let loc = ctx.loc;
    clear_box_children(&ctx.issues_box);
    for cls in ["ok", "warn", "pending"] {
        ctx.banner.remove_css_class(cls);
    }

    let Some(report) = report else {
        ctx.banner.add_css_class("pending");
        set_icon_safe(
            &ctx.summary_icon,
            "content-loading-symbolic",
            "emblem-synchronizing-symbolic",
        );
        ctx.summary_lbl.set_text(tr(
            loc,
            "整机体检尚未完成，点击右侧按钮立即开始",
            "Health check not finished yet. Run it now with the button on the right.",
        ));
        set_badge_state(
            &ctx.hero_badge,
            BadgeKind::Neutral,
            tr(loc, "等待体检", "Check Pending"),
        );
        set_tile_state(
            &ctx.audit_tile,
            false,
            BadgeKind::Neutral,
            tr(loc, "待体检", "Pending"),
            false,
        );
        ctx.issues_box.set_visible(false);
        return;
    };

    let (ok, total) = health_counts(report);
    let issues: Vec<&HealthAuditItem> = report
        .items
        .iter()
        .filter(|i| i.severity != AuditSeverity::Ok)
        .collect();
    let hero_txt = match loc {
        UiLocale::ZhCn => format!("{ok}/{total} 项体检通过"),
        UiLocale::EnUs => format!("{ok}/{total} Checks Passed"),
    };

    if issues.is_empty() {
        ctx.banner.add_css_class("ok");
        set_icon_safe(
            &ctx.summary_icon,
            "emblem-ok-symbolic",
            "emblem-default-symbolic",
        );
        let msg = match loc {
            UiLocale::ZhCn => format!("整机运行状态良好 · 全部 {total} 项核心体检通过"),
            UiLocale::EnUs => format!("Everything looks healthy · all {total} core checks passed"),
        };
        ctx.summary_lbl.set_text(&msg);
        set_badge_state(&ctx.hero_badge, BadgeKind::Ok, &hero_txt);
        set_tile_state(
            &ctx.audit_tile,
            false,
            BadgeKind::Ok,
            tr(loc, "状态良好", "Healthy"),
            false,
        );
        ctx.issues_box.set_visible(false);
        return;
    }

    let firewall_backend_present = detect_installed_host_firewall().is_some();
    let fixable = issues
        .iter()
        .filter(|i| match classify_audit_fix(i) {
            Some(HomeFix::HostFirewall) => firewall_backend_present,
            Some(_) => true,
            None => false,
        })
        .count();
    ctx.banner.add_css_class("warn");
    set_icon_safe(
        &ctx.summary_icon,
        "dialog-warning-symbolic",
        "emblem-important-symbolic",
    );
    let msg = match (loc, fixable) {
        (UiLocale::ZhCn, 0) => format!("发现 {} 项可优化，点击查看详情即可前往处理", issues.len()),
        (UiLocale::ZhCn, f) => format!("发现 {} 项可优化，其中 {f} 项支持一键修复", issues.len()),
        (UiLocale::EnUs, 0) => format!(
            "{} items could be improved. Open details to review them.",
            issues.len()
        ),
        (UiLocale::EnUs, f) => format!(
            "{} items could be improved; {f} can be fixed in one click.",
            issues.len()
        ),
    };
    ctx.summary_lbl.set_text(&msg);
    set_badge_state(&ctx.hero_badge, BadgeKind::Warn, &hero_txt);
    let tile_txt = match loc {
        UiLocale::ZhCn => format!("{} 项待优化", issues.len()),
        UiLocale::EnUs => format!("{} To Review", issues.len()),
    };
    set_tile_state(&ctx.audit_tile, true, BadgeKind::Warn, &tile_txt, false);
    ctx.issues_box.set_visible(true);

    for item in issues {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-autofix-row");

        let (sev_txt, sev_kind) = match item.severity {
            AuditSeverity::Error => (tr(loc, "异常", "Error"), BadgeKind::Err),
            _ => (tr(loc, "建议", "Advice"), BadgeKind::Warn),
        };
        let sev = gtk4::Label::new(None);
        set_badge_state(&sev, sev_kind, sev_txt);
        sev.set_valign(gtk4::Align::Center);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let title = gtk4::Label::new(Some(&sanitize_copy(
            item.title(loc.is_zh()),
            "系统组件健康检查",
            "Component Health Check",
            loc,
        )));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title, 48);
        let raw_hint = item.hint(loc.is_zh());
        let body_src = if raw_hint.trim().is_empty() {
            item.detail(loc.is_zh())
        } else {
            raw_hint
        };
        let body = gtk4::Label::new(Some(&sanitize_copy(
            body_src,
            "可前往详情页查看完整诊断信息",
            "Open details for the full diagnostic report",
            loc,
        )));
        body.add_css_class("nyx-caption");
        body.set_halign(gtk4::Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        col.append(&title);
        col.append(&body);

        row.append(&sev);
        row.append(&col);

        let fix = classify_audit_fix(item)
            .filter(|f| *f != HomeFix::HostFirewall || firewall_backend_present);
        if let Some(fix) = fix {
            let btn = gtk4::Button::with_label(tr(loc, "一键修复", "Fix It"));
            btn.add_css_class("nyx-action-primary");
            btn.set_valign(gtk4::Align::Center);
            set_pointer(&btn);
            if ctx.runtime.read_only_mode {
                btn.set_sensitive(false);
                btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                let ctx_c = ctx.clone();
                btn.connect_clicked(move |b| run_fix(&ctx_c, fix, b));
            }
            row.append(&btn);
        } else {
            let (tab, card) = deep_link_for_layer(item.layer_index);
            let btn = make_pill_button(tr(loc, "查看详情", "Details"), false);
            btn.set_valign(gtk4::Align::Center);
            let coord_c = ctx.coord.clone();
            btn.connect_clicked(move |_| coord_c.navigate_to(tab, card));
            row.append(&btn);
        }
        ctx.issues_box.append(&row);
    }
}

fn niri_dir_of(runtime: &StudioRuntime) -> std::path::PathBuf {
    runtime
        .niri_root_config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Re-run the 7-layer audit off the UI thread and re-render the strip (generation-scoped).
fn rerun_health_audit(ctx: &HealthCtx, toast_on_done: bool) {
    if ctx.busy.replace(true) {
        return;
    }
    let loc = ctx.loc;
    ctx.rerun_btn.set_sensitive(false);
    ctx.summary_lbl
        .set_text(tr(loc, "正在进行整机体检…", "Running health check..."));
    let dir = niri_dir_of(&ctx.runtime);
    let ctx_done = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            tokio::time::timeout(Duration::from_secs(8), run_seven_layer_health_audit(&dir))
                .await
                .ok()
        },
        move |report| {
            ctx_done.busy.set(false);
            ctx_done.rerun_btn.set_sensitive(true);
            render_health(&ctx_done, report.as_ref());
            if toast_on_done {
                ctx_done
                    .coord
                    .toast(tr(loc, "整机体检已完成。", "Health check completed."));
            }
        },
    );
}

/// Confirm and execute one remediation, then refresh the audit so the strip reflects reality.
fn run_fix(ctx: &HealthCtx, fix: HomeFix, btn: &gtk4::Button) {
    let loc = ctx.loc;
    let (heading, body, accept, success) = fix_copy(fix, loc);
    let ctx_c = ctx.clone();
    let btn_c = btn.clone();
    confirm_destructive(Some(btn), heading, body, accept, move || {
        btn_c.set_sensitive(false);
        let ctx_done = ctx_c.clone();
        let btn_done = btn_c.clone();
        ctx_c.coord.spawn_scoped(
            &ctx_c.runtime,
            async move {
                let res: Result<(), SystemOpsError> = match fix {
                    HomeFix::ThpMadvise => apply_thp_mode_via_polkit("madvise").await,
                    HomeFix::AudioXrunGuard => apply_audio_xrun_guard(true).await.map(|_| ()),
                    HomeFix::HostFirewall => {
                        tokio::task::spawn_blocking(|| toggle_host_firewall_via_polkit(true))
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))
                            .and_then(|r| r.map(|_| ()))
                    }
                };
                res.map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)))
            },
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx_done.coord.toast(success);
                        rerun_health_audit(&ctx_done, false);
                    }
                    Err(true) => ctx_done.coord.toast(tr(
                        loc,
                        "已取消系统授权，设置保持不变。",
                        "Authorization cancelled; nothing was changed.",
                    )),
                    Err(false) => ctx_done.coord.toast(tr(
                        loc,
                        "修复未能完成，可前往详情页查看原因。",
                        "The fix did not complete. Open details to see why.",
                    )),
                }
            },
        );
    });
}

// ============================================================================
// Domain builder
// ============================================================================

/// Build the `Home` overview dashboard page.
pub fn build_home_dashboard_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (scroller, page) = create_domain_scroller();
    page.add_css_class("nyx-home-page");

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "系统总览", "SYSTEM OVERVIEW"),
        tr(loc, "欢迎回来", "Welcome back"),
        tr(
            loc,
            "整机状态、一键修复与常用开关都在这里，不用记路径，也不用敲命令。",
            "Your machine at a glance, one-click fixes, and everyday switches. No paths to remember, no commands to type.",
        ),
        tr(loc, "体检中", "Checking"),
    );
    page.append(&hero);

    // ------------------------------------------------------------------------
    // Card 1: Machine Overview & Live Health / One-Click Auto-Fix
    // ------------------------------------------------------------------------
    let (ov_card, ov_actions, ov_body) = build_section_card(
        tr(loc, "整机概览与健康护航", "Machine Overview & Health"),
        Some(tr(
            loc,
            "实时读取本机硬件与系统信息，并把体检发现的问题变成一键可修的按钮。",
            "Live hardware and system details, with health findings turned into one-click fixes.",
        )),
    );
    coord.register_card("home-overview", &scroller, &ov_card);

    let session_badge = gtk4::Label::new(None);
    set_badge_state(
        &session_badge,
        if initial.daemon_online {
            BadgeKind::Ok
        } else {
            BadgeKind::Neutral
        },
        if initial.daemon_online {
            tr(loc, "桌面守护在线", "Shell Online")
        } else {
            tr(loc, "直连系统模式", "Direct Mode")
        },
    );
    ov_actions.append(&session_badge);

    let stats_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    stats_grid.add_css_class("nyx-home-stats");

    let t_os = build_stat_tile("computer-symbolic", tr(loc, "操作系统", "System"), false);
    let t_kernel = build_stat_tile("system-run-symbolic", tr(loc, "内核版本", "Kernel"), false);
    let t_cpu = build_stat_tile(
        "speedometer-symbolic",
        tr(loc, "处理器", "Processor"),
        false,
    );
    let t_gpu = build_stat_tile(
        "video-display-symbolic",
        tr(loc, "图形显卡", "Graphics"),
        false,
    );
    let t_mem = build_stat_tile("drive-multidisk-symbolic", tr(loc, "内存", "Memory"), true);
    let t_disk = build_stat_tile(
        "drive-harddisk-symbolic",
        tr(loc, "系统盘", "System Disk"),
        true,
    );
    let t_session = build_stat_tile(
        "preferences-desktop-display-symbolic",
        tr(loc, "桌面会话", "Desktop Session"),
        false,
    );
    let t_uptime = build_stat_tile("alarm-symbolic", tr(loc, "运行时长", "Uptime"), false);

    // OS identity: tiny `/etc` + procfs reads, never a subprocess on the UI thread.
    let os_name = read_trimmed("/etc/os-release")
        .and_then(|raw| parse_os_release_pretty_name(&raw))
        .unwrap_or_else(|| "Linux".to_string());
    set_raw_text(&t_os.value, &os_name);
    match read_trimmed("/proc/sys/kernel/hostname") {
        Some(host) => {
            let cap = match loc {
                UiLocale::ZhCn => format!("主机名 {host}"),
                UiLocale::EnUs => format!("Hostname {host}"),
            };
            set_raw_text(&t_os.caption, &cap);
        }
        None => t_os
            .caption
            .set_text(tr(loc, "主机名暂不可用", "Hostname unavailable")),
    }

    let kernel = read_trimmed("/proc/sys/kernel/osrelease").unwrap_or_else(|| "?".to_string());
    set_raw_text(&t_kernel.value, &kernel);
    set_raw_text(&t_kernel.caption, std::env::consts::ARCH);

    // CPU: dynamic topology (hybrid P/E, SMT or homogeneous) — never assumes a vendor/layout.
    let topo = &initial.cpu_topology;
    let cpu_model = Some(topo.model_name.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| read_trimmed("/proc/cpuinfo").and_then(|raw| parse_cpuinfo_model(&raw)))
        .unwrap_or_else(|| tr(loc, "未知处理器", "Unknown processor").to_string());
    set_raw_text(&t_cpu.value, &cpu_model);
    let threads = if topo.all_online_ids.is_empty() {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        topo.all_online_ids.len()
    };
    let cpu_caption = match (loc, topo.is_hybrid) {
        (UiLocale::ZhCn, true) => format!(
            "{threads} 线程，{} 个性能核与 {} 个能效核",
            topo.p_core_ids.len(),
            topo.e_core_ids.len()
        ),
        (UiLocale::ZhCn, false) => format!("{threads} 线程"),
        (UiLocale::EnUs, true) => format!(
            "{threads} threads, {} performance + {} efficiency cores",
            topo.p_core_ids.len(),
            topo.e_core_ids.len()
        ),
        (UiLocale::EnUs, false) => format!("{threads} threads"),
    };
    t_cpu.caption.set_text(&cpu_caption);

    // GPU: prefer hydrated telemetry; otherwise enumerate DRM cards on the blocking pool.
    let telem_gpus: Vec<GpuDeviceInfo> = initial
        .telemetry
        .as_ref()
        .map(|t| t.gpus.iter().map(|g| g.info.clone()).collect())
        .unwrap_or_default();
    if telem_gpus.is_empty() {
        t_gpu.value.set_text(tr(loc, "正在探测…", "Detecting..."));
        let gpu_value = t_gpu.value.clone();
        let gpu_caption = t_gpu.caption.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(discover_gpus)
                    .await
                    .unwrap_or_default()
            },
            move |gpus| apply_gpu_to_labels(&gpu_value, &gpu_caption, &gpus, loc),
        );
    } else {
        apply_gpu_to_labels(&t_gpu.value, &t_gpu.caption, &telem_gpus, loc);
    }

    // Memory: telemetry snapshot first, `/proc/meminfo` fallback.
    let mem = initial
        .telemetry
        .as_ref()
        .filter(|t| t.memory.total_bytes > 0)
        .map(|t| {
            (
                t.memory.total_bytes,
                t.memory.available_bytes.min(t.memory.total_bytes),
            )
        })
        .or_else(|| {
            read_trimmed("/proc/meminfo").and_then(|raw| parse_meminfo_total_available(&raw))
        });
    match mem {
        Some((total, avail)) => {
            let used = total.saturating_sub(avail);
            t_mem.value.set_text(&format!(
                "{} / {}",
                format_bytes_compact(used),
                format_bytes_compact(total)
            ));
            t_mem.caption.set_text(&usage_caption(used, total, loc));
            set_meter(t_mem.meter.as_ref(), used as f64 / total as f64);
        }
        None => {
            t_mem.value.set_text(tr(loc, "暂不可用", "Unavailable"));
            t_mem
                .caption
                .set_text(tr(loc, "无法读取内存信息", "Memory info unavailable"));
        }
    }

    // Root disk: storage overview first, telemetry fallback.
    let root_disk = initial
        .storage_overview
        .mounts
        .iter()
        .chain(initial.telemetry.iter().flat_map(|t| t.disks.iter()))
        .find(|d| d.mount_point == Path::new("/") && d.total_bytes > 0);
    match root_disk {
        Some(d) => {
            let used = d.total_bytes.saturating_sub(d.available_bytes);
            t_disk.value.set_text(&format!(
                "{} / {}",
                format_bytes_compact(used),
                format_bytes_compact(d.total_bytes)
            ));
            t_disk
                .caption
                .set_text(&usage_caption(used, d.total_bytes, loc));
            set_meter(t_disk.meter.as_ref(), used as f64 / d.total_bytes as f64);
        }
        None => {
            t_disk.value.set_text(tr(loc, "正在统计…", "Measuring..."));
            t_disk.caption.set_text(tr(
                loc,
                "存储信息加载后自动显示",
                "Shown once storage info loads",
            ));
        }
    }

    // Session: compositor + daemon status.
    let niri_txt = initial
        .niri_version
        .as_deref()
        .and_then(|v| v.split_whitespace().next())
        .filter(|tok| !tok.is_empty())
        .map_or_else(|| "Niri Wayland".to_string(), |tok| format!("Niri {tok}"));
    set_raw_text(&t_session.value, &niri_txt);
    t_session.caption.set_text(if initial.daemon_online {
        tr(loc, "桌面守护运行中", "Desktop shell running")
    } else {
        tr(
            loc,
            "桌面守护未连接，已直连系统",
            "Shell offline, using direct mode",
        )
    });

    match read_trimmed("/proc/uptime").and_then(|raw| parse_uptime_secs(&raw)) {
        Some(secs) => t_uptime.value.set_text(&format_uptime(secs, loc)),
        None => t_uptime.value.set_text(tr(loc, "暂不可用", "Unavailable")),
    }
    t_uptime
        .caption
        .set_text(tr(loc, "自上次开机起计算", "Since the last boot"));

    for (idx, tile) in [
        &t_os, &t_kernel, &t_cpu, &t_gpu, &t_mem, &t_disk, &t_session, &t_uptime,
    ]
    .into_iter()
    .enumerate()
    {
        let col = (idx % 2) as i32;
        let row = (idx / 2) as i32;
        stats_grid.attach(&tile.root, col, row, 1, 1);
    }
    ov_body.append(&stats_grid);

    // Health strip
    let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    banner.add_css_class("nyx-autofix-banner");
    let banner_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_icon = safe_icon(Some("emblem-ok-symbolic"), "emblem-default-symbolic");
    summary_icon.set_pixel_size(20);
    summary_icon.add_css_class("nyx-autofix-icon");
    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nyx-nav-title");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    let rerun_btn = make_pill_button(tr(loc, "重新体检", "Re-check"), false);
    rerun_btn.set_valign(gtk4::Align::Center);
    rerun_btn.set_tooltip_text(Some(tr(
        loc,
        "重新运行七层整机体检",
        "Run the 7-layer health check again",
    )));
    banner_head.append(&summary_icon);
    banner_head.append(&summary_lbl);
    banner_head.append(&rerun_btn);
    let issues_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    banner.append(&banner_head);
    banner.append(&issues_box);
    ov_body.append(&banner);
    coord.register_card("home-autofix", &scroller, &banner);

    // Compact wireless battery readiness strip directly below the health banner (hidden unless needed)
    let wireless_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.add_css_class("nyx-autofix-banner");
    wireless_strip.add_css_class("warn");
    wireless_strip.set_visible(false);

    let wireless_strip_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let wireless_strip_icon =
        safe_icon(Some("battery-good-symbolic"), "dialog-warning-symbolic");
    wireless_strip_icon.set_pixel_size(18);
    wireless_strip_icon.add_css_class("nyx-autofix-icon");
    let wireless_strip_title = gtk4::Label::new(Some(tr(
        loc,
        "无线外设电量就绪提示",
        "Wireless Peripheral Battery Readiness",
    )));
    wireless_strip_title.add_css_class("nyx-nav-title");
    wireless_strip_title.set_halign(gtk4::Align::Start);
    wireless_strip_title.set_hexpand(true);
    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }
    wireless_strip_hdr.append(&wireless_strip_icon);
    wireless_strip_hdr.append(&wireless_strip_title);
    wireless_strip_hdr.append(&wireless_hub_btn);

    let wireless_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.append(&wireless_strip_hdr);
    wireless_strip.append(&wireless_rows_box);
    ov_body.append(&wireless_strip);

    page.append(&ov_card);

    // ------------------------------------------------------------------------
    // Card 2: 2×4 Tactile Quick Control Grid
    // ------------------------------------------------------------------------
    let (qc_card, qc_actions, qc_body) = build_section_card(
        tr(loc, "常用快捷控制", "Quick Controls"),
        Some(tr(
            loc,
            "最常用的开关一键直达，状态实时显示；带箭头的磁贴会打开对应的详细设置。",
            "Your most-used switches with live status; tiles with an arrow open the matching detail page.",
        )),
    );
    coord.register_card("home-quick", &scroller, &qc_card);

    let wireless_chip_btn = gtk4::Button::new();
    wireless_chip_btn.add_css_class("nyx-pill-btn");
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
    qc_grid.add_css_class("nyx-quick-grid");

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
        let badge = tile.badge.clone();
        coord.on_theme_changed(move |cfg| {
            if let Some(btn) = weak_btn.upgrade() {
                let t = QuickTileWidgets {
                    btn,
                    badge: badge.clone(),
                };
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
            tile.btn.connect_clicked(move |_| {
                let snap = {
                    let mut s = nl_state.borrow_mut();
                    s.enabled = !s.enabled;
                    *s
                };
                render(&tile_c, snap.enabled, snap.kelvin);
                rt.tokio_rt.spawn(async move {
                    let _ = write_json_atomic(&state_root_dir().join("night-light.json"), &snap);
                });
                coord_c.toast(if snap.enabled {
                    tr(loc, "护眼夜灯已开启。", "Night Light turned on.")
                } else {
                    tr(loc, "护眼夜灯已关闭。", "Night Light turned off.")
                });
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
            let perf_state = Rc::new(RefCell::new(initial.user_state.performance.clone()));
            tile.btn.connect_clicked(move |_| {
                let target = if mode_cell.get() == PerfMode::Gaming {
                    PerfMode::Balanced
                } else {
                    PerfMode::Gaming
                };
                mode_cell.set(target);
                render(&tile_c, target);
                let snap = {
                    let mut g = perf_state.borrow_mut();
                    g.mode = target.as_slug().to_string();
                    if target != PerfMode::Gaming {
                        g.work_mode = target.as_slug().to_string();
                    }
                    g.clone()
                };
                let lock = Arc::clone(&rt.perf_write_lock);
                let sock = rt.socket_path.clone();
                let orch = Arc::clone(&rt.perf_orchestrator);
                rt.tokio_rt.spawn(async move {
                    let _guard = lock.lock().await;
                    let _ = write_json_atomic(&state_root_dir().join("performance.json"), &snap);
                    let ipc_ok = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::PerfSet { mode: target }),
                    )
                    .await
                    .is_ok_and(|r| r.is_ok());
                    if !ipc_ok {
                        let _ = orch.lock().await.apply_mode(target, false).await;
                    }
                });
                let (title, _, _) = perf_mode_copy(target, loc);
                let msg = match loc {
                    UiLocale::ZhCn => format!("已切换为{title}模式。"),
                    UiLocale::EnUs => format!("Switched to {title} mode."),
                };
                coord_c.toast(&msg);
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
                let next = !dnd.get();
                dnd.set(next);
                render(&tile_c, next);
                rt.send_daemon_ipc(DaemonRequest::DoNotDisturbToggle);
                coord_c.toast(if next {
                    tr(loc, "勿扰模式已开启。", "Do Not Disturb turned on.")
                } else {
                    tr(loc, "勿扰模式已关闭。", "Do Not Disturb turned off.")
                });
            });
        }
    }

    // Tile 8: Health & Backup (status mirrors the health strip; jumps to the audit card).
    let audit_tile = tile_of(QuickTile::HealthBackup);
    {
        let coord_c = coord.clone();
        audit_tile.btn.connect_clicked(move |_| {
            coord_c.navigate_to(StudioTab::ConfigsAudit, "system-audit");
        });
    }

    qc_body.append(&qc_grid);
    page.append(&qc_card);

    // Wire the health strip now that the audit tile exists.
    let health_ctx = HealthCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        banner,
        summary_icon,
        summary_lbl,
        issues_box,
        rerun_btn: rerun_btn.clone(),
        hero_badge,
        audit_tile,
        busy: Rc::new(Cell::new(false)),
    };
    render_health(&health_ctx, initial.health_audit.as_ref());
    if ro {
        rerun_btn.set_sensitive(false);
        rerun_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let ctx_c = health_ctx.clone();
        rerun_btn.connect_clicked(move |_| rerun_health_audit(&ctx_c, true));
    }

    // Off-thread Wireless Battery Awareness Probe + One-Click Fixes + Quick Status Chip
    type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let bt_adapter_present = initial.bluetooth.adapter.is_some();
    let wireless_busy = Rc::new(Cell::new(false));
    let wireless_refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));

    let run_wireless_fix: Rc<dyn Fn(WirelessHomeFix, gtk4::Button)> = {
        let rt_f = runtime.clone();
        let coord_f = coord.clone();
        let busy_f = Rc::clone(&wireless_busy);
        let slot_f = Rc::clone(&wireless_refresh_slot);
        Rc::new(move |fix: WirelessHomeFix, btn: gtk4::Button| {
            if rt_f.read_only_mode || busy_f.get() {
                return;
            }
            let (heading, body, accept, success) = wireless_fix_copy(fix, loc);
            let rt_bg = rt_f.clone();
            let coord_bg = coord_f.clone();
            let busy_bg = Rc::clone(&busy_f);
            let slot_bg = Rc::clone(&slot_f);
            let btn_bg = btn.clone();

            confirm_destructive(Some(&btn), heading, body, accept, move || {
                busy_bg.set(true);
                btn_bg.set_sensitive(false);

                let coord_done = coord_bg.clone();
                let busy_done = Rc::clone(&busy_bg);
                let slot_done = Rc::clone(&slot_bg);
                let btn_done = btn_bg.clone();

                coord_bg.spawn_scoped(
                    &rt_bg,
                    async move {
                        tokio::task::spawn_blocking(move || match fix {
                            WirelessHomeFix::PeripheralUdevAccess => {
                                install_peripheral_udev_rules_via_polkit()
                            }
                            WirelessHomeFix::BluezBatteryReporting => {
                                set_bluez_experimental_via_polkit(true)
                            }
                        })
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                coord_done.toast(success);
                                if let Some(ref rf) = *slot_done.borrow() {
                                    rf();
                                }
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => coord_done.toast(tr(
                                loc,
                                "已取消系统授权，设置保持不变。",
                                "Authorization cancelled; nothing was changed.",
                            )),
                            Err(_) => coord_done.toast(tr(
                                loc,
                                "修复未能完成，可前往无线外设电量中心查看详情。",
                                "The fix did not complete. Open Wireless Device Batteries to inspect details.",
                            )),
                        }
                    },
                );
            });
        })
    };

    let apply_wireless_home: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_w = runtime.clone();
        let strip_w = wireless_strip.clone();
        let rows_w = wireless_rows_box.clone();
        let chip_w = wireless_chip_btn.clone();
        let fix_fn = Rc::clone(&run_wireless_fix);

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            // 1. Update Quick Controls header wireless battery summary chip
            if let Some(view) = build_wireless_chip_view(&snap.devices, loc) {
                let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let icon = safe_icon(Some(view.icon_name), "battery-good-symbolic");
                icon.set_pixel_size(14);
                chip_box.append(&icon);

                if let Some(ref raw_name) = view.raw_device_name {
                    let name_lbl = gtk4::Label::new(Some(raw_name));
                    name_lbl.add_css_class("nyx-caption");
                    name_lbl.add_css_class("nyx-user-content");
                    configure_ellipsize(&name_lbl, 20);
                    chip_box.append(&name_lbl);
                } else if let Some(ref loc_lbl) = view.localized_label {
                    let sum_lbl = gtk4::Label::new(Some(loc_lbl));
                    sum_lbl.add_css_class("nyx-caption");
                    chip_box.append(&sum_lbl);
                }

                let pct_badge = gtk4::Label::new(None);
                set_badge_state(&pct_badge, view.badge_kind, &format!("{}%", view.pct));
                pct_badge.add_css_class("nyx-tabular");
                chip_box.append(&pct_badge);

                chip_w.set_child(Some(&chip_box));
                chip_w.set_visible(true);
            } else {
                chip_w.set_visible(false);
            }

            // 2. Update actionable wireless readiness rows
            clear_box_children(&rows_w);
            let perm_devices: Vec<&str> = snap
                .devices
                .iter()
                .filter(|d| d.needs_udev_permission)
                .map(|d| d.name.trim())
                .filter(|n| !n.is_empty())
                .collect();
            let needs_udev = snap.devices.iter().any(|d| d.needs_udev_permission);
            let needs_bluez =
                snap.bluez_experimental_enabled == Some(false) && bt_adapter_present;

            if !needs_udev && !needs_bluez {
                strip_w.set_visible(false);
                return;
            }
            strip_w.set_visible(true);

            if needs_udev {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-autofix-row");

                let badge = gtk4::Label::new(None);
                set_badge_state(
                    &badge,
                    BadgeKind::Warn,
                    tr(loc, "外设权限", "Permissions"),
                );
                badge.set_valign(gtk4::Align::Center);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);
                let title = gtk4::Label::new(Some(tr(
                    loc,
                    "检测到无线外设电量节点缺少当前会话读取权限",
                    "Wireless peripheral battery node lacks desktop session read access",
                )));
                title.add_css_class("nyx-nav-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "安装通用 udev uaccess 规则后即可实时查看 Razer 等无线外设电量。",
                    "Install universal udev uaccess rules to read live battery levels for Razer and compatible peripherals.",
                )));
                desc.add_css_class("nyx-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                if !perm_devices.is_empty() {
                    let devs_lbl = gtk4::Label::new(Some(&perm_devices.join(", ")));
                    devs_lbl.add_css_class("nyx-caption");
                    devs_lbl.add_css_class("nyx-user-content");
                    devs_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&devs_lbl, 48);
                    col.append(&devs_lbl);
                }

                let btn =
                    gtk4::Button::with_label(tr(loc, "一键修复外设电量权限", "Fix Peripheral Battery Access"));
                btn.add_css_class("nyx-action-primary");
                btn.set_valign(gtk4::Align::Center);
                set_pointer(&btn);
                if rt_w.read_only_mode {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let fx = Rc::clone(&fix_fn);
                    btn.connect_clicked(move |b| {
                        fx(WirelessHomeFix::PeripheralUdevAccess, b.clone());
                    });
                }

                row.append(&badge);
                row.append(&col);
                row.append(&btn);
                rows_w.append(&row);
            }

            if needs_bluez {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-autofix-row");

                let badge = gtk4::Label::new(None);
                set_badge_state(&badge, BadgeKind::Warn, tr(loc, "蓝牙电量", "BlueZ"));
                badge.set_valign(gtk4::Align::Center);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);
                let title = gtk4::Label::new(Some(tr(
                    loc,
                    "未开启 BlueZ 蓝牙外设电量报告",
                    "Bluetooth Battery Reporting (BlueZ) is Disabled",
                )));
                title.add_css_class("nyx-nav-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "启用 /etc/bluetooth/main.conf 实验电量接口后，可上报更多蓝牙耳机、鼠标与手柄电量。",
                    "Enable Experimental mode in /etc/bluetooth/main.conf to report battery levels for more Bluetooth peripherals.",
                )));
                desc.add_css_class("nyx-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                let btn =
                    gtk4::Button::with_label(tr(loc, "一键开启蓝牙电量报告", "Enable Bluetooth Battery Reporting"));
                btn.add_css_class("nyx-action-primary");
                btn.set_valign(gtk4::Align::Center);
                set_pointer(&btn);
                if rt_w.read_only_mode {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let fx = Rc::clone(&fix_fn);
                    btn.connect_clicked(move |b| {
                        fx(WirelessHomeFix::BluezBatteryReporting, b.clone());
                    });
                }

                row.append(&badge);
                row.append(&col);
                row.append(&btn);
                rows_w.append(&row);
            }
        })
    };

    let refresh_wireless: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let apply_fn = Rc::clone(&apply_wireless_home);
        Rc::new(move || {
            let apply_done = Rc::clone(&apply_fn);
            coord_p.spawn_scoped(
                &rt_p,
                async move { probe_wireless_battery_snapshot(None).await },
                move |snap| apply_done(&snap),
            );
        })
    };
    *wireless_refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_wireless));
    refresh_wireless();

    // ------------------------------------------------------------------------
    // Card 3: 2×2 Plain-Language Launchpad
    // ------------------------------------------------------------------------
    let (lp_card, _lp_actions, lp_body) = build_section_card(
        tr(loc, "快速直达工作台", "Launchpad"),
        Some(tr(
            loc,
            "不知道设置藏在哪？从这里按用途直接进入对应的工作台。",
            "Not sure where a setting lives? Jump straight in by what you want to do.",
        )),
    );
    coord.register_card("home-launchpad", &scroller, &lp_card);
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
        icon.add_css_class("nyx-launch-icon");
        icon.set_valign(gtk4::Align::Center);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        col.set_hexpand(true);
        let t = gtk4::Label::new(Some(title));
        t.add_css_class("nyx-section-title");
        t.set_halign(gtk4::Align::Start);
        configure_ellipsize(&t, 24);
        let d = gtk4::Label::new(Some(desc));
        d.add_css_class("nyx-caption");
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
        btn.add_css_class("nyx-launch-card");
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
    page.append(&lp_card);

    scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audit_item(layer: u8, severity: AuditSeverity, detail_en: &str) -> HealthAuditItem {
        HealthAuditItem {
            layer_index: layer,
            layer_zh: "测试层".into(),
            layer_en: "Test Layer".into(),
            title_zh: "测试项".into(),
            title_en: "Test Item".into(),
            severity,
            detail_zh: "详情".into(),
            detail_en: detail_en.into(),
            hint_zh: String::new(),
            hint_en: String::new(),
        }
    }

    #[test]
    fn classifies_known_fixable_audit_warnings_only() {
        let thp = audit_item(
            6,
            AuditSeverity::Warn,
            "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: always",
        );
        assert_eq!(classify_audit_fix(&thp), Some(HomeFix::ThpMadvise));
        let audio = audit_item(
            3,
            AuditSeverity::Warn,
            "PipeWire: active, WirePlumber: active, libpulse 17.0, high-rate USB headroom: low",
        );
        assert_eq!(classify_audit_fix(&audio), Some(HomeFix::AudioXrunGuard));
        let fw = audit_item(
            7,
            AuditSeverity::Warn,
            "Polkit: active, Firewall: disabled, Secret Keyring: ready",
        );
        assert_eq!(classify_audit_fix(&fw), Some(HomeFix::HostFirewall));

        // Same tokens on a passing item, or on the wrong layer, are never "fixable".
        let ok_thp = audit_item(6, AuditSeverity::Ok, "THP: always");
        assert_eq!(classify_audit_fix(&ok_thp), None);
        let wrong_layer = audit_item(2, AuditSeverity::Warn, "Firewall: disabled");
        assert_eq!(classify_audit_fix(&wrong_layer), None);
        let zram_only = audit_item(6, AuditSeverity::Warn, "ZRAM: inactive, THP: madvise");
        assert_eq!(classify_audit_fix(&zram_only), None);
    }

    #[test]
    fn parses_procfs_and_os_release_robustly() {
        let os = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(
            parse_os_release_pretty_name(os).as_deref(),
            Some("Arch Linux")
        );
        assert_eq!(
            parse_os_release_pretty_name("NAME='CachyOS'\nID=cachyos\n").as_deref(),
            Some("CachyOS")
        );
        assert_eq!(parse_os_release_pretty_name("ID=arch\n"), None);

        let mem = "MemTotal:       16303104 kB\nMemFree:  1000 kB\nMemAvailable:    8151552 kB\n";
        assert_eq!(
            parse_meminfo_total_available(mem),
            Some((16_303_104 * 1024, 8_151_552 * 1024))
        );
        assert_eq!(parse_meminfo_total_available("MemFree: 1 kB\n"), None);

        let cpu = "processor\t: 0\nmodel name\t: AMD Ryzen 7  7840HS w/ Radeon 780M Graphics\n";
        assert_eq!(
            parse_cpuinfo_model(cpu).as_deref(),
            Some("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics")
        );
        assert_eq!(parse_uptime_secs("12345.67 98765.43\n"), Some(12_345));
        assert_eq!(parse_uptime_secs("garbage"), None);
    }

    #[test]
    fn primary_gpu_prefers_display_driving_card_without_vendor_assumptions() {
        let mk = |card: &str, display: bool| GpuDeviceInfo {
            card_name: card.into(),
            sysfs_card_path: format!("/sys/class/drm/{card}").into(),
            sysfs_device_path: format!("/sys/class/drm/{card}/device").into(),
            render_node: None,
            pci_bdf: String::new(),
            vendor_id: String::new(),
            device_id: String::new(),
            driver: String::new(),
            model_name: String::new(),
            has_connected_display: display,
        };
        assert!(pick_primary_gpu(&[]).is_none());
        let gpus = [mk("card0", false), mk("card1", true)];
        assert_eq!(pick_primary_gpu(&gpus).unwrap().card_name, "card1");
        let headless = [mk("card0", false), mk("card1", false)];
        assert_eq!(pick_primary_gpu(&headless).unwrap().card_name, "card0");
    }

    #[test]
    fn all_static_home_copy_is_strict_single_language() {
        for loc in UiLocale::ALL {
            let mut samples: Vec<String> = Vec::new();
            for tile in QuickTile::ALL {
                samples.push(tile.title(loc).into());
                samples.push(tile.hint(loc).into());
            }
            for fix in [
                HomeFix::ThpMadvise,
                HomeFix::AudioXrunGuard,
                HomeFix::HostFirewall,
            ] {
                let (a, b, c, d) = fix_copy(fix, loc);
                samples.extend([a, b, c, d].map(String::from));
            }
            for fix in [
                WirelessHomeFix::PeripheralUdevAccess,
                WirelessHomeFix::BluezBatteryReporting,
            ] {
                let (a, b, c, d) = wireless_fix_copy(fix, loc);
                samples.extend([a, b, c, d].map(String::from));
            }
            samples.extend([
                tr(loc, "无线外设电量就绪提示", "Wireless Peripheral Battery Readiness").into(),
                tr(loc, "一键修复外设电量权限", "Fix Peripheral Battery Access").into(),
                tr(loc, "一键开启蓝牙电量报告", "Enable Bluetooth Battery Reporting").into(),
                tr(loc, "无线电量中心", "Battery Hub").into(),
                tr(
                    loc,
                    "前往无线外设电量中心查看全部无线设备电量",
                    "Open Wireless Device Batteries",
                )
                .into(),
                tr(
                    loc,
                    "检测到无线外设电量节点缺少当前会话读取权限",
                    "Wireless peripheral battery node lacks desktop session read access",
                )
                .into(),
                tr(
                    loc,
                    "未开启 BlueZ 蓝牙外设电量报告",
                    "Bluetooth Battery Reporting (BlueZ) is Disabled",
                )
                .into(),
                tr(
                    loc,
                    "安装通用 udev uaccess 规则后即可实时查看 Razer 等无线外设电量。",
                    "Install universal udev uaccess rules to read live battery levels for Razer and compatible peripherals.",
                )
                .into(),
                tr(
                    loc,
                    "启用 /etc/bluetooth/main.conf 实验电量接口后，可上报更多蓝牙耳机、鼠标与手柄电量。",
                    "Enable Experimental mode in /etc/bluetooth/main.conf to report battery levels for more Bluetooth peripherals.",
                )
                .into(),
            ]);
            for spec in LAUNCHPAD {
                match loc {
                    UiLocale::ZhCn => samples.extend([spec.title_zh.into(), spec.desc_zh.into()]),
                    UiLocale::EnUs => samples.extend([spec.title_en.into(), spec.desc_en.into()]),
                }
            }
            for secs in [42, 7_200, 400_000] {
                samples.push(format_uptime(secs, loc));
            }
            samples.push(usage_caption(3 << 30, 16 << 30, loc));
            for text in samples {
                validate_single_language_copy(loc, &text)
                    .unwrap_or_else(|e| panic!("{loc}: {text:?} -> {e}"));
            }
        }
        // The calm all-clear banner copy must stay pure Chinese with the `·` separator.
        validate_single_language_copy(UiLocale::ZhCn, "整机运行状态良好 · 全部 7 项核心体检通过")
            .unwrap();
    }

    #[test]
    fn launchpad_and_deep_links_target_real_domain_tabs() {
        for spec in LAUNCHPAD {
            assert_ne!(spec.tab, StudioTab::Home);
        }
        for layer in 1..=7 {
            assert_ne!(deep_link_for_layer(layer).0, StudioTab::Home);
        }
    }

    #[test]
    fn wireless_chip_view_handles_single_multiple_and_empty_devices() {
        use selandia_sys::{WirelessBatterySource, WirelessChargingState, WirelessDeviceKind};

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
            validate_single_language_copy(UiLocale::EnUs, multi_en.localized_label.as_deref().unwrap()),
            Ok(())
        );
    }
}
