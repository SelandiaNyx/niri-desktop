//! Home Submodule — 7-Layer Health Strip (`"home-autofix"`), Arch `.pacnew`/`.pacsave`
//! Attention Banner, and Wireless Battery Readiness Fixes.
//!
//! - **Owns**:
//!   1. `HomeFix` classifier (`classify_audit_fix`), finding-aware deep-link router
//!      (`deep_link_for_audit_item`, `deep_link_destination_label`, `resolve_health_jump_targets`,
//!      plus `deep_link_for_layer` compatibility fallback), localized confirmation copy
//!      (`fix_copy`), clickable Hero Health Badge pill wrapper (`wrap_hero_health_badge`), and the
//!      interactive `"home-autofix"` strip executing confirmed Polkit/PipeWire remediations
//!      (`THP=madvise`, `AudioXrunGuard`, `HostFirewall`).
//!   2. Bounded read-only `.pacnew`/`.pacsave` attention banner probing
//!      `niridesk_sys::arch_maintenance::scan_pac_files` off-thread via `spawn_blocking` +
//!      `DomainCoordinator::spawn_scoped`. Remains hidden when `0` files are pending and renders
//!      a one-click jump directly to Domain 10 `"pacnew-resolver"` when `>= 1` files exist (zero
//!      auto-mutation).
//!   3. Wireless battery readiness probe (`probe_wireless_battery_snapshot(None)`) surfacing
//!      actionable Polkit fixes (`WirelessHomeFix::PeripheralUdevAccess`,
//!      `WirelessHomeFix::BluezBatteryReporting`) and forwarding each snapshot to Card 2's
//!      wireless chip callback without duplicate probing.
//! - **Does NOT own**: Card 1 hardware stat tiles (`hero_overview.rs`), Card 2/3 quick controls or
//!   deep subsystem status tiles (`quick_tiles.rs`), or direct `/etc` file writes.
//! - **Fault-isolation & safety boundaries**: Every probe runs off the UI thread with explicit
//!   timeouts inside `coord.spawn_scoped`; every mutation enforces `runtime.read_only_mode` and
//!   `confirm_destructive` before invoking Polkit; missing tools or empty scans hide cleanly.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AuditSeverity, HealthAuditItem, PacFileKind, PacScanReport, SystemHealthAuditReport,
    SystemOpsError, WirelessBatterySnapshot, apply_audio_xrun_guard, apply_thp_mode_via_polkit,
    detect_installed_host_firewall, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, run_seven_layer_health_audit, scan_pac_files,
    set_bluez_experimental_via_polkit, toggle_host_firewall_via_polkit,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_action,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

// ============================================================================
// Pure, unit-tested classifiers & copy tables (no GTK)
// ============================================================================

/// One-click remediations the Home health strip can perform directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HomeFix {
    /// `THP=always` -> `madvise` via Polkit (`/etc/tmpfiles.d/99-niridesk-thp-madvise.conf`).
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

/// Parse the numeric count from `"pending .pacnew/.pacsave: <N>"` emitted by `health_audit.rs`.
fn parse_pending_pacnew_count(detail_en: &str) -> Option<usize> {
    let marker = "pending .pacnew/.pacsave:";
    let (_, tail) = detail_en.split_once(marker)?;
    let token = tail
        .trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .filter(|s| !s.is_empty())?;
    token.parse::<usize>().ok()
}

/// Detect whether `detail_en` reports one or more pending `.pacnew`/`.pacsave` residuals.
///
/// Explicitly distinguishes `pending .pacnew/.pacsave: 0` (clean) from counts `> 0`, while also
/// supporting concise synthetic `.pacnew`/`.pacsave` findings in tests.
fn detail_mentions_pending_pacnew(detail_en: &str) -> bool {
    if let Some(count) = parse_pending_pacnew_count(detail_en) {
        return count > 0;
    }
    let lower = detail_en.to_ascii_lowercase();
    (lower.contains(".pacnew") || lower.contains(".pacsave"))
        && !lower.contains("0 .pacnew")
        && !lower.contains("0 pending")
}

/// Detect whether Layer 6 `detail_en` reports a missing/inactive ZRAM issue.
///
/// Note that healthy `health_audit.rs` output always includes `"ZRAM: active"` even when
/// `THP: always` fails, so `"ZRAM: active"` must not hijack `THP` issues onto ZRAM maintenance.
fn detail_mentions_zram_issue(detail_en: &str) -> bool {
    let lower = detail_en.to_ascii_lowercase();
    if lower.contains("zram: inactive") || lower.contains("no active zram") {
        return true;
    }
    if lower.contains("zram: active") {
        return false;
    }
    lower.contains("zram")
}

/// Finding-aware deep link `(tab, card_id)` for any 7-layer [`HealthAuditItem`].
///
/// Routes by BOTH `item.layer_index` AND stable machine-formatted English tokens emitted by
/// `niridesk_sys::run_seven_layer_health_audit`, so specific findings inside multi-topic layers
/// (e.g. `.pacnew` vs `ZRAM` vs `THP` in Layer 6, or `custom-window-rules` / `60-niridesk-proxy`
/// / `Firewall` in Layer 7) land directly on the exact resolution card.
pub fn deep_link_for_audit_item(item: &HealthAuditItem) -> (StudioTab, &'static str) {
    let detail = item.detail_en.as_str();
    let title = item.title_en.as_str();
    match item.layer_index {
        1 => (StudioTab::ConfigsAudit, "configs-editor"),
        2 => (StudioTab::PerformanceGaming, "perf-cockpit"),
        3 => {
            let lower = detail.to_ascii_lowercase();
            let title_lower = title.to_ascii_lowercase();
            if lower.contains("headroom: low") {
                (StudioTab::AudioCapture, "audio-input-quantum")
            } else if lower.contains("pipewire: inactive")
                || lower.contains("wireplumber: inactive")
            {
                (StudioTab::AudioCapture, "audio-master")
            } else if lower.contains("headroom")
                || lower.contains("usb")
                || lower.contains("wine")
                || title_lower.contains("usb")
                || title_lower.contains("quantum")
            {
                (StudioTab::AudioCapture, "audio-input-quantum")
            } else {
                (StudioTab::AudioCapture, "audio-master")
            }
        }
        4 => (StudioTab::NetworkRemote, "net-remote"),
        5 => {
            let lower = detail.to_ascii_lowercase();
            if lower.contains("fcitx5: not installed") {
                (StudioTab::DisplayInput, "input-fcitx5")
            } else if lower.contains("font directories: missing") {
                (StudioTab::Appearance, "appearance-fonts-themes")
            } else if lower.contains("fcitx5") && !lower.contains("fcitx5: installed") {
                (StudioTab::DisplayInput, "input-fcitx5")
            } else {
                (StudioTab::Appearance, "appearance-fonts-themes")
            }
        }
        6 => {
            if detail_mentions_pending_pacnew(detail) {
                (StudioTab::ConfigsAudit, "pacnew-resolver")
            } else if detail_mentions_zram_issue(detail) {
                (StudioTab::StorageServices, "storage-zram-maint")
            } else {
                (StudioTab::ConfigsAudit, "kernel-tunables")
            }
        }
        7 => {
            let lower = detail.to_ascii_lowercase();
            // `health_audit.rs` lists valid drop-ins inside `Session env: ok (...)`; only treat
            // `60-niridesk-proxy` / `61-niridesk-user-env` as Layer 7 errors when `Session env:`
            // is not `ok`/`not configured` (or in synthetic snippets without that prefix).
            let session_env_has_issue = match lower.split("session env:").nth(1).map(str::trim) {
                Some(rest) => !rest.starts_with("ok") && !rest.starts_with("not configured"),
                None => true,
            };
            if lower.contains("custom-window-rules") {
                (StudioTab::NotificationsKeybinds, "niri-window-rules")
            } else if lower.contains("custom-binds") {
                (StudioTab::NotificationsKeybinds, "keybinds-table")
            } else if session_env_has_issue && lower.contains("60-niridesk-proxy") {
                (StudioTab::NetworkRemote, "net-proxy")
            } else if session_env_has_issue && lower.contains("61-niridesk-user-env") {
                (StudioTab::ConfigsAudit, "configs-user-env")
            } else {
                (StudioTab::PackagesSecurity, "pkg-security")
            }
        }
        _ => (StudioTab::ConfigsAudit, "system-audit"),
    }
}

/// Deep link (tab, card) that explains / owns a given audit layer, retained as a fallback.
pub const fn deep_link_for_layer(layer_index: u8) -> (StudioTab, &'static str) {
    match layer_index {
        1 => (StudioTab::ConfigsAudit, "configs-editor"),
        2 => (StudioTab::PerformanceGaming, "perf-cockpit"),
        3 => (StudioTab::AudioCapture, "audio-master"),
        4 => (StudioTab::NetworkRemote, "net-remote"),
        5 => (StudioTab::Appearance, "appearance-fonts-themes"),
        6 => (StudioTab::ConfigsAudit, "kernel-tunables"),
        7 => (StudioTab::PackagesSecurity, "pkg-security"),
        _ => (StudioTab::ConfigsAudit, "system-audit"),
    }
}

/// Human-friendly destination tooltip for any `(StudioTab, card_id)` deep-link target.
pub fn deep_link_destination_label(
    tab: StudioTab,
    card_id: &str,
    loc: UiLocale,
) -> &'static str {
    match (tab, card_id, loc) {
        (StudioTab::ConfigsAudit, "configs-editor", UiLocale::ZhCn) => "前往全系统配置编辑器",
        (StudioTab::ConfigsAudit, "configs-editor", UiLocale::EnUs) => "Open Config Editor",
        (StudioTab::ConfigsAudit, "pacnew-resolver", UiLocale::ZhCn) => "前往 Pacnew 治理",
        (StudioTab::ConfigsAudit, "pacnew-resolver", UiLocale::EnUs) => "Open .pacnew Resolver",
        (StudioTab::ConfigsAudit, "kernel-tunables", UiLocale::ZhCn) => "前往内核调优",
        (StudioTab::ConfigsAudit, "kernel-tunables", UiLocale::EnUs) => "Open Kernel Tunables",
        (StudioTab::ConfigsAudit, "configs-user-env", UiLocale::ZhCn) => "前往会话环境变量",
        (StudioTab::ConfigsAudit, "configs-user-env", UiLocale::EnUs) => "Open Session Env",
        (StudioTab::ConfigsAudit, "system-audit", UiLocale::ZhCn) => "前往七层健康诊断",
        (StudioTab::ConfigsAudit, "system-audit", UiLocale::EnUs) => "Open 7-Layer Health Audit",
        (StudioTab::PerformanceGaming, "perf-cockpit", UiLocale::ZhCn) => "前往处理器与显卡监控",
        (StudioTab::PerformanceGaming, "perf-cockpit", UiLocale::EnUs) => "Open CPU & GPU Monitor",
        (StudioTab::PerformanceGaming, "perf-scx-silicon", UiLocale::ZhCn) => "前往 CPU 调度与睿频",
        (StudioTab::PerformanceGaming, "perf-scx-silicon", UiLocale::EnUs) => {
            "Open CPU Scheduler & Boost"
        }
        (StudioTab::PerformanceGaming, "perf-gpu-routing", UiLocale::ZhCn) => "前往应用显卡路由",
        (StudioTab::PerformanceGaming, "perf-gpu-routing", UiLocale::EnUs) => "Open App GPU Routing",
        (StudioTab::AudioCapture, "audio-input-quantum", UiLocale::ZhCn) => {
            "前往采样缓冲与防爆音护盾"
        }
        (StudioTab::AudioCapture, "audio-input-quantum", UiLocale::EnUs) => {
            "Open Quantum & Anti-Crackle"
        }
        (StudioTab::AudioCapture, "audio-master", UiLocale::ZhCn) => "前往 PipeWire 音频设备",
        (StudioTab::AudioCapture, "audio-master", UiLocale::EnUs) => "Open PipeWire Audio",
        (StudioTab::NetworkRemote, "net-remote", UiLocale::ZhCn) => "前往远程服务与桌面门户",
        (StudioTab::NetworkRemote, "net-remote", UiLocale::EnUs) => "Open Remote & Desktop Portal",
        (StudioTab::NetworkRemote, "net-proxy", UiLocale::ZhCn) => "前往系统代理设置",
        (StudioTab::NetworkRemote, "net-proxy", UiLocale::EnUs) => "Open System Proxy",
        (StudioTab::DisplayInput, "input-fcitx5", UiLocale::ZhCn) => "前往 Fcitx5 输入法诊断",
        (StudioTab::DisplayInput, "input-fcitx5", UiLocale::EnUs) => "Open Fcitx5 Diagnostics",
        (StudioTab::DisplayInput, "display-canvas", UiLocale::ZhCn) => "前往多显示器画布",
        (StudioTab::DisplayInput, "display-canvas", UiLocale::EnUs) => "Open Display Canvas",
        (StudioTab::Appearance, "appearance-fonts-themes", UiLocale::ZhCn) => "前往系统字体与主题",
        (StudioTab::Appearance, "appearance-fonts-themes", UiLocale::EnUs) => "Open Fonts & Themes",
        (StudioTab::Appearance, "appearance-timezone", UiLocale::ZhCn) => "前往系统身份与时区",
        (StudioTab::Appearance, "appearance-timezone", UiLocale::EnUs) => {
            "Open System Identity & Timezone"
        }
        (StudioTab::StorageServices, "storage-zram-maint", UiLocale::ZhCn) => "前往 ZRAM 与系统维护",
        (StudioTab::StorageServices, "storage-zram-maint", UiLocale::EnUs) => {
            "Open ZRAM & Maintenance"
        }
        (StudioTab::StorageServices, "storage-mounts", UiLocale::ZhCn) => "前往磁盘与挂载监控",
        (StudioTab::StorageServices, "storage-mounts", UiLocale::EnUs) => "Open Disks & Mounts",
        (StudioTab::StorageServices, "boot-kernels", UiLocale::ZhCn) => "前往内核引导与启动项",
        (StudioTab::StorageServices, "boot-kernels", UiLocale::EnUs) => "Open Bootloader & Kernels",
        (StudioTab::StorageServices, "services-boot-profile", UiLocale::ZhCn) => "前往开机耗时分析",
        (StudioTab::StorageServices, "services-boot-profile", UiLocale::EnUs) => {
            "Open Boot Timing Profiler"
        }
        (StudioTab::NotificationsKeybinds, "niri-window-rules", UiLocale::ZhCn) => {
            "前往 Niri 窗口规则"
        }
        (StudioTab::NotificationsKeybinds, "niri-window-rules", UiLocale::EnUs) => {
            "Open Niri Window Rules"
        }
        (StudioTab::NotificationsKeybinds, "keybinds-table", UiLocale::ZhCn) => {
            "前往全局快捷键管理"
        }
        (StudioTab::NotificationsKeybinds, "keybinds-table", UiLocale::EnUs) => {
            "Open Keybinds Manager"
        }
        (StudioTab::PackagesSecurity, "pkg-security", UiLocale::ZhCn) => "前往防火墙与安全",
        (StudioTab::PackagesSecurity, "pkg-security", UiLocale::EnUs) => "Open Firewall & Security",
        (_, _, UiLocale::ZhCn) => "前往对应设置页",
        (_, _, UiLocale::EnUs) => "Open Target Setting",
    }
}

/// Resolve `(hero_and_banner_top_target, quick_tile_target)` from non-OK audit issues:
/// - `0` issues -> both point to `(StudioTab::ConfigsAudit, "system-audit")`.
/// - `1` issue -> both point directly to that exact finding's card.
/// - `>1` issues -> hero/banner top target jumps to the first issue's exact card, while
///   `QuickTile::HealthBackup` routes to `"system-audit"` so all issues can be reviewed together.
pub fn resolve_health_jump_targets(
    issues: &[&HealthAuditItem],
) -> ((StudioTab, &'static str), (StudioTab, &'static str)) {
    let audit_root = (StudioTab::ConfigsAudit, "system-audit");
    let Some(first) = issues.first() else {
        return (audit_root, audit_root);
    };
    let first_target = deep_link_for_audit_item(first);
    let tile_target = if issues.len() == 1 {
        first_target
    } else {
        audit_root
    };
    (first_target, tile_target)
}

/// Copy for each one-click fix: `(confirm heading, confirm body, accept label, success toast)`.
pub const fn fix_copy(
    fix: HomeFix,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match (fix, loc) {
        (HomeFix::ThpMadvise, UiLocale::ZhCn) => (
            "将透明大页切换为按需模式",
            "将通过系统授权写入 /etc/tmpfiles.d/99-niridesk-thp-madvise.conf 并立即生效，原有配置会先自动备份，可在配置管理与体检页随时改回。",
            "授权并修复",
            "透明大页已切换为按需模式。",
        ),
        (HomeFix::ThpMadvise, UiLocale::EnUs) => (
            "Switch Transparent Huge Pages to madvise",
            "Writes /etc/tmpfiles.d/99-niridesk-thp-madvise.conf via Polkit and applies it live. The previous config is backed up first and can be reverted on the Configs & Audit page.",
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
    /// Install universal `/etc/udev/rules.d/65-niridesk-rgb.rules` `uaccess` rule via Polkit.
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
            "将通过 Polkit 安装通用规则 /etc/udev/rules.d/65-niridesk-rgb.rules 并刷新外设权限（修改前会自动备份原有规则），使当前桌面会话可只读读取无线外设电量。",
            "授权并修复",
            "已修复外设电量权限，正在刷新电池读数。",
        ),
        (WirelessHomeFix::PeripheralUdevAccess, UiLocale::EnUs) => (
            "Fix Peripheral Battery Read Access",
            "Installs universal /etc/udev/rules.d/65-niridesk-rgb.rules via Polkit (backing up any existing file first) and reloads udev rules so your session can read wireless device batteries.",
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

/// Actionable summary for pending `.pacnew` / `.pacsave` residuals under `/etc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacnewAttentionSummary {
    pub total_count: usize,
    pub pacnew_count: usize,
    pub pacsave_count: usize,
    pub sample_paths: Vec<String>,
    pub extra_count: usize,
}

/// Summarize a [`PacScanReport`] for Home attention display; returns `None` when 0 pending.
pub fn summarize_pacnew_report(report: &PacScanReport) -> Option<PacnewAttentionSummary> {
    if report.entries.is_empty() {
        return None;
    }
    let mut pacnew_count = 0_usize;
    let mut pacsave_count = 0_usize;
    let mut sample_paths = Vec::with_capacity(3);
    for entry in &report.entries {
        match entry.kind {
            PacFileKind::Pacnew => pacnew_count += 1,
            PacFileKind::Pacsave => pacsave_count += 1,
        }
        if sample_paths.len() < 3 {
            let rel = entry.relative_pac_path.trim();
            if !rel.is_empty() {
                sample_paths.push(format!("/etc/{rel}"));
            } else {
                sample_paths.push(entry.pac_path.display().to_string());
            }
        }
    }
    let total_count = report.entries.len();
    let extra_count = total_count.saturating_sub(sample_paths.len());
    Some(PacnewAttentionSummary {
        total_count,
        pacnew_count,
        pacsave_count,
        sample_paths,
        extra_count,
    })
}

/// Pure single-language `(badge_text, summary_description)` for a non-empty [`PacnewAttentionSummary`].
pub fn format_pacnew_attention_copy(
    summary: &PacnewAttentionSummary,
    loc: UiLocale,
) -> (String, String) {
    let badge = match loc {
        UiLocale::ZhCn => format!("{} 项待处理", summary.total_count),
        UiLocale::EnUs => format!("{} Pending", summary.total_count),
    };
    let desc = match (loc, summary.pacnew_count, summary.pacsave_count) {
        (UiLocale::ZhCn, n, 0) => format!(
            "检测到 {n} 个 .pacnew 软件包更新残留配置（尚未自动更改），建议前往配置中心比对差异后安全合并或清理。"
        ),
        (UiLocale::ZhCn, 0, s) => format!(
            "检测到 {s} 个 .pacsave 软件包卸载残留配置（尚未自动更改），建议前往配置中心检查后清理或恢复。"
        ),
        (UiLocale::ZhCn, n, s) => format!(
            "检测到 {n} 个 .pacnew 与 {s} 个 .pacsave 更新残留配置（尚未自动更改），建议前往配置中心比对差异后安全处理。"
        ),
        (UiLocale::EnUs, n, 0) => format!(
            "Detected {n} pending .pacnew file(s) under /etc (no automatic changes made). Review diffs and merge or clean safely in Configs & Audit."
        ),
        (UiLocale::EnUs, 0, s) => format!(
            "Detected {s} pending .pacsave file(s) under /etc (no automatic changes made). Review diffs and resolve safely in Configs & Audit."
        ),
        (UiLocale::EnUs, n, s) => format!(
            "Detected {n} .pacnew and {s} .pacsave residual file(s) under /etc (no automatic changes made). Review diffs and resolve safely in Configs & Audit."
        ),
    };
    (badge, desc)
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
// Health strip ("home-autofix") — render, re-run, and one-click fixes
// ============================================================================

/// Callback updating Card 2's `QuickTile::HealthBackup` status and smart destination target
/// without coupling widget structs.
pub(super) type HealthTileSyncFn = Rc<dyn Fn(bool, BadgeKind, &str, (StudioTab, &'static str))>;

/// Callback forwarding live wireless snapshots to Card 2's quick header chip.
pub(super) type WirelessChipSyncFn = Rc<dyn Fn(&WirelessBatterySnapshot)>;

/// Upgrade the plain Hero Health Badge label created by `build_domain_hero` into an interactive
/// pill button with pointer cursor and localized tooltip without touching `domains/mod.rs`.
pub(super) fn wrap_hero_health_badge(
    hero: &gtk4::Box,
    hero_badge: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Button {
    hero.remove(hero_badge);
    hero_badge.add_css_class("nd-badge-inline");
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inner.append(hero_badge);
    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(12);
    arrow.add_css_class("nd-quick-tile-arrow");
    arrow.set_valign(gtk4::Align::Center);
    inner.append(&arrow);

    let btn = gtk4::Button::builder()
        .child(&inner)
        .valign(gtk4::Align::Center)
        .build();
    btn.add_css_class("nd-pill-btn");
    let tip = deep_link_destination_label(StudioTab::ConfigsAudit, "system-audit", loc);
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    set_pointer(&btn);
    hero.append(&btn);
    btn
}

/// Everything the health strip needs to re-render itself after an async audit or fix.
#[derive(Clone)]
struct HealthCtx {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    banner: gtk4::Box,
    summary_trigger: gtk4::Button,
    summary_icon: gtk4::Image,
    summary_lbl: gtk4::Label,
    review_btn: gtk4::Button,
    issues_box: gtk4::Box,
    rerun_btn: gtk4::Button,
    hero_badge: gtk4::Label,
    hero_badge_btn: gtk4::Button,
    top_target: Rc<Cell<(StudioTab, &'static str)>>,
    sync_health_tile: HealthTileSyncFn,
    refresh_pacnew: Rc<dyn Fn()>,
    firewall_backend_present: Rc<Cell<Option<bool>>>,
    last_report: Rc<RefCell<Option<SystemHealthAuditReport>>>,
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

fn update_health_jump_affordances(
    ctx: &HealthCtx,
    top_target: (StudioTab, &'static str),
    show_review_btn: bool,
) {
    let loc = ctx.loc;
    ctx.top_target.set(top_target);
    let tip = deep_link_destination_label(top_target.0, top_target.1, loc);
    ctx.summary_trigger.set_tooltip_text(Some(tip));
    ctx.hero_badge_btn.set_tooltip_text(Some(tip));
    ctx.hero_badge_btn
        .update_property(&[gtk4::accessible::Property::Label(tip)]);
    ctx.review_btn.set_visible(show_review_btn);
    if show_review_btn {
        ctx.review_btn.set_tooltip_text(Some(tip));
        ctx.review_btn
            .update_property(&[gtk4::accessible::Property::Label(tip)]);
    }
}

fn render_health(ctx: &HealthCtx, report: Option<&SystemHealthAuditReport>) {
    let loc = ctx.loc;
    clear_box_children(&ctx.issues_box);
    for cls in ["ok", "warn", "pending"] {
        ctx.banner.remove_css_class(cls);
    }

    let Some(report) = report else {
        let audit_root = (StudioTab::ConfigsAudit, "system-audit");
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
        update_health_jump_affordances(ctx, audit_root, false);
        (ctx.sync_health_tile)(
            false,
            BadgeKind::Neutral,
            tr(loc, "待体检", "Pending"),
            audit_root,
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
        let audit_root = (StudioTab::ConfigsAudit, "system-audit");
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
        update_health_jump_affordances(ctx, audit_root, false);
        (ctx.sync_health_tile)(false, BadgeKind::Ok, tr(loc, "状态良好", "Healthy"), audit_root);
        ctx.issues_box.set_visible(false);
        return;
    }

    let (top_target, tile_target) = resolve_health_jump_targets(&issues);
    let has_fw_issue = issues
        .iter()
        .any(|i| classify_audit_fix(i) == Some(HomeFix::HostFirewall));
    // Never invoke synchronous `detect_installed_host_firewall()` (`systemctl is-active`) on the
    // GTK main thread; reuse cached async probe state or schedule a single off-thread lookup.
    let firewall_backend_present = match ctx.firewall_backend_present.get() {
        Some(present) => present,
        None => {
            if has_fw_issue {
                let ctx_fw = ctx.clone();
                ctx.coord.spawn_scoped(
                    &ctx.runtime,
                    async move {
                        tokio::task::spawn_blocking(|| detect_installed_host_firewall().is_some())
                            .await
                            .unwrap_or(false)
                    },
                    move |present| {
                        ctx_fw.firewall_backend_present.set(Some(present));
                        let rep = ctx_fw.last_report.borrow().clone();
                        render_health(&ctx_fw, rep.as_ref());
                    },
                );
            }
            false
        }
    };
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
        (UiLocale::ZhCn, 0) => format!("发现 {} 项可优化，点击立即查看或前往处理", issues.len()),
        (UiLocale::ZhCn, f) => format!("发现 {} 项可优化，其中 {f} 项支持一键修复", issues.len()),
        (UiLocale::EnUs, 0) => format!(
            "{} items could be improved. Click Review Now to inspect or fix.",
            issues.len()
        ),
        (UiLocale::EnUs, f) => format!(
            "{} items could be improved; {f} can be fixed in one click.",
            issues.len()
        ),
    };
    ctx.summary_lbl.set_text(&msg);
    set_badge_state(&ctx.hero_badge, BadgeKind::Warn, &hero_txt);
    update_health_jump_affordances(ctx, top_target, true);
    let tile_txt = match loc {
        UiLocale::ZhCn => format!("{} 项待优化", issues.len()),
        UiLocale::EnUs => format!("{} To Review", issues.len()),
    };
    (ctx.sync_health_tile)(true, BadgeKind::Warn, &tile_txt, tile_target);
    ctx.issues_box.set_visible(true);

    for item in issues {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-autofix-row");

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
        title.add_css_class("nd-nav-title");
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
        body.add_css_class("nd-caption");
        body.set_halign(gtk4::Align::Start);
        body.set_xalign(0.0);
        body.set_wrap(true);
        col.append(&title);
        col.append(&body);

        row.append(&sev);
        row.append(&col);

        let (tab, card) = deep_link_for_audit_item(item);
        let dest_tip = deep_link_destination_label(tab, card, loc);

        let fix = classify_audit_fix(item)
            .filter(|f| *f != HomeFix::HostFirewall || firewall_backend_present);
        if let Some(fix) = fix {
            let actions_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            actions_box.set_valign(gtk4::Align::Center);

            let inspect_btn = make_pill_button(tr(loc, "查看位置", "Inspect"), false);
            inspect_btn.set_tooltip_text(Some(dest_tip));
            inspect_btn.update_property(&[gtk4::accessible::Property::Label(dest_tip)]);
            let coord_c = ctx.coord.clone();
            inspect_btn.connect_clicked(move |_| coord_c.navigate_to(tab, card));

            let btn = gtk4::Button::with_label(tr(loc, "一键修复", "Fix It"));
            btn.add_css_class("nd-action-primary");
            set_pointer(&btn);
            if ctx.runtime.read_only_mode {
                btn.set_sensitive(false);
                btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                let ctx_c = ctx.clone();
                btn.connect_clicked(move |b| run_fix(&ctx_c, fix, b));
            }

            actions_box.append(&inspect_btn);
            actions_box.append(&btn);
            row.append(&actions_box);
        } else {
            let btn = make_pill_button(tr(loc, "前往处理", "Open"), false);
            btn.set_valign(gtk4::Align::Center);
            btn.set_tooltip_text(Some(dest_tip));
            btn.update_property(&[gtk4::accessible::Property::Label(dest_tip)]);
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

/// Re-run the 7-layer audit and `.pacnew` scan off the UI thread (generation-scoped).
fn rerun_health_audit(ctx: &HealthCtx, toast_on_done: bool) {
    if ctx.busy.replace(true) {
        return;
    }
    let loc = ctx.loc;
    ctx.rerun_btn.set_sensitive(false);
    ctx.review_btn.set_visible(false);
    ctx.summary_lbl
        .set_text(tr(loc, "正在进行整机体检…", "Running health check..."));
    (ctx.refresh_pacnew)();
    let dir = niri_dir_of(&ctx.runtime);
    let ctx_done = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            let audit_f =
                tokio::time::timeout(Duration::from_secs(8), run_seven_layer_health_audit(&dir));
            let fw_f = tokio::task::spawn_blocking(|| detect_installed_host_firewall().is_some());
            let (audit_res, fw_res) = tokio::join!(audit_f, fw_f);
            (audit_res.ok(), fw_res.unwrap_or(false))
        },
        move |(report, fw_present)| {
            ctx_done.busy.set(false);
            ctx_done.rerun_btn.set_sensitive(true);
            ctx_done.firewall_backend_present.set(Some(fw_present));
            *ctx_done.last_report.borrow_mut() = report.clone();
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
    confirm_action(Some(btn), heading, body, accept, move || {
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
                res
            },
            move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(()) => {
                        ctx_done.coord.toast(success);
                        rerun_health_audit(&ctx_done, false);
                    }
                    Err(SystemOpsError::PermissionDenied(_)) => ctx_done.coord.toast(tr(
                        loc,
                        "已取消系统授权，设置保持不变。",
                        "Authorization cancelled; nothing was changed.",
                    )),
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("修复未能完成：{err}"),
                            UiLocale::EnUs => format!("The fix did not complete: {err}"),
                        };
                        ctx_done.coord.toast(&msg);
                    }
                }
            },
        );
    });
}

// ============================================================================
// Public builder attaching health, pacnew & wireless strips to Card 1
// ============================================================================

/// Build and attach the 3 attention/remediation strips inside Card 1 (`ov_body`):
/// 1. 7-Layer Health & One-Click Auto-Fix banner (`"home-autofix"`).
/// 2. Bounded `.pacnew`/`.pacsave` attention banner (gracefully hidden when 0 pending).
/// 3. Wireless battery readiness strip (gracefully hidden when no permissions/BlueZ needed).
#[allow(clippy::too_many_arguments)]
pub(super) fn attach_autofix_strips(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    scroller: &gtk4::ScrolledWindow,
    ov_body: &gtk4::Box,
    hero_badge: &gtk4::Label,
    hero_badge_btn: &gtk4::Button,
    sync_health_tile: HealthTileSyncFn,
    on_wireless_snapshot: WirelessChipSyncFn,
    loc: UiLocale,
) {
    // 1. 7-Layer Health & Auto-Fix Banner (`"home-autofix"`)
    let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    banner.add_css_class("nd-autofix-banner");
    let banner_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let summary_icon = safe_icon(Some("emblem-ok-symbolic"), "emblem-default-symbolic");
    summary_icon.set_pixel_size(20);
    summary_icon.add_css_class("nd-autofix-icon");
    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nd-row-title");
    summary_lbl.set_halign(gtk4::Align::Fill);
    summary_lbl.set_hexpand(true);
    summary_lbl.set_wrap(true);
    summary_lbl.set_xalign(0.0);
    summary_inner.append(&summary_icon);
    summary_inner.append(&summary_lbl);
    let summary_trigger = gtk4::Button::builder().child(&summary_inner).build();
    summary_trigger.add_css_class("nd-autofix-trigger");
    summary_trigger.set_hexpand(true);
    set_pointer(&summary_trigger);

    let review_btn = make_pill_button(tr(loc, "立即查看", "Review Now"), true);
    review_btn.set_valign(gtk4::Align::Center);
    review_btn.set_visible(false);

    let rerun_btn = make_pill_button(tr(loc, "重新体检", "Re-check"), false);
    rerun_btn.set_valign(gtk4::Align::Center);
    rerun_btn.set_tooltip_text(Some(tr(
        loc,
        "重新运行七层整机体检",
        "Run the 7-layer health check again",
    )));
    banner_head.append(&summary_trigger);
    banner_head.append(&review_btn);
    banner_head.append(&rerun_btn);
    let issues_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    banner.append(&banner_head);
    banner.append(&issues_box);
    ov_body.append(&banner);
    coord.register_card("home-autofix", scroller, &banner);

    // 2. Arch `.pacnew`/`.pacsave` Attention Strip (hidden gracefully unless >= 1 pending)
    let pacnew_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    pacnew_strip.add_css_class("nd-autofix-banner");
    pacnew_strip.add_css_class("warn");
    pacnew_strip.set_visible(false);

    let pacnew_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let pacnew_icon = safe_icon(Some("dialog-warning-symbolic"), "emblem-important-symbolic");
    pacnew_icon.set_pixel_size(18);
    pacnew_icon.add_css_class("nd-autofix-icon");
    pacnew_icon.set_valign(gtk4::Align::Center);

    let pacnew_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    pacnew_col.set_hexpand(true);

    let pacnew_title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pacnew_title = gtk4::Label::new(Some(tr(
        loc,
        "发现待处理的 .pacnew / .pacsave 配置残留",
        "Pending .pacnew / .pacsave Config Residuals",
    )));
    pacnew_title.add_css_class("nd-row-title");
    pacnew_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_title, 48);

    let pacnew_badge = gtk4::Label::new(None);
    set_badge_state(&pacnew_badge, BadgeKind::Warn, tr(loc, "检查中", "Checking"));
    pacnew_badge.add_css_class("nd-tabular");
    pacnew_badge.set_valign(gtk4::Align::Center);
    pacnew_title_row.append(&pacnew_title);
    pacnew_title_row.append(&pacnew_badge);

    let pacnew_desc = gtk4::Label::new(Some(tr(
        loc,
        "正在后台只读扫描 /etc 中的软件包更新残留配置文件…",
        "Scanning /etc in the background for pending package config residuals...",
    )));
    pacnew_desc.add_css_class("nd-caption");
    pacnew_desc.set_halign(gtk4::Align::Start);
    pacnew_desc.set_xalign(0.0);
    pacnew_desc.set_wrap(true);

    let pacnew_samples = gtk4::Label::new(None);
    pacnew_samples.add_css_class("nd-caption");
    pacnew_samples.add_css_class("nd-user-content");
    pacnew_samples.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_samples, 64);
    pacnew_samples.set_visible(false);

    pacnew_col.append(&pacnew_title_row);
    pacnew_col.append(&pacnew_desc);
    pacnew_col.append(&pacnew_samples);

    let pacnew_jump_btn = gtk4::Button::with_label(tr(loc, "前往合并处理", "Resolve Diffs"));
    pacnew_jump_btn.add_css_class("nd-action-primary");
    pacnew_jump_btn.set_valign(gtk4::Align::Center);
    pacnew_jump_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到配置中心查看差异并安全合并或清理",
        "Jump to Configs & Audit to inspect diffs and resolve safely",
    )));
    set_pointer(&pacnew_jump_btn);
    {
        let coord_pac = coord.clone();
        pacnew_jump_btn.connect_clicked(move |_| {
            coord_pac.navigate_to(StudioTab::ConfigsAudit, "pacnew-resolver");
        });
    }

    pacnew_row.append(&pacnew_icon);
    pacnew_row.append(&pacnew_col);
    pacnew_row.append(&pacnew_jump_btn);
    pacnew_strip.append(&pacnew_row);
    ov_body.append(&pacnew_strip);

    let pacnew_scan_seq = Rc::new(Cell::new(0_u64));
    let refresh_pacnew: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let seq_ref = Rc::clone(&pacnew_scan_seq);
        let strip_w = pacnew_strip.clone();
        let badge_w = pacnew_badge.clone();
        let desc_w = pacnew_desc.clone();
        let samples_w = pacnew_samples.clone();

        Rc::new(move || {
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_chk = Rc::clone(&seq_ref);
            let strip_d = strip_w.clone();
            let badge_d = badge_w.clone();
            let desc_d = desc_w.clone();
            let samples_d = samples_w.clone();

            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::task::spawn_blocking(scan_pac_files),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |report_opt| {
                    if seq_chk.get() != seq {
                        return;
                    }
                    let Some(summary) = report_opt.as_ref().and_then(summarize_pacnew_report) else {
                        strip_d.set_visible(false);
                        return;
                    };
                    let (badge_txt, desc_txt) = format_pacnew_attention_copy(&summary, loc);
                    set_badge_state(&badge_d, BadgeKind::Warn, &badge_txt);
                    desc_d.set_text(&desc_txt);
                    if summary.sample_paths.is_empty() {
                        samples_d.set_visible(false);
                    } else {
                        let joined = summary.sample_paths.join(", ");
                        let text = if summary.extra_count > 0 {
                            format!("{joined} (+{})", summary.extra_count)
                        } else {
                            joined
                        };
                        samples_d.set_text(&text);
                        samples_d.set_tooltip_text(Some(&text));
                        samples_d.set_visible(true);
                    }
                    strip_d.set_visible(true);
                },
            );
        })
    };
    {
        let rp = Rc::clone(&refresh_pacnew);
        coord.on_hydrated_once(move || rp());
    }

    // Wire the 7-layer health strip now that `refresh_pacnew` exists.
    let top_target: Rc<Cell<(StudioTab, &'static str)>> =
        Rc::new(Cell::new((StudioTab::ConfigsAudit, "system-audit")));
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        hero_badge_btn.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        review_btn.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }
    {
        let target_c = Rc::clone(&top_target);
        let coord_c = coord.clone();
        summary_trigger.connect_clicked(move |_| {
            let (tab, card) = target_c.get();
            coord_c.navigate_to(tab, card);
        });
    }

    let health_ctx = HealthCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        banner,
        summary_trigger,
        summary_icon,
        summary_lbl,
        review_btn,
        issues_box,
        rerun_btn: rerun_btn.clone(),
        hero_badge: hero_badge.clone(),
        hero_badge_btn: hero_badge_btn.clone(),
        top_target,
        sync_health_tile,
        refresh_pacnew,
        firewall_backend_present: Rc::new(Cell::new(None)),
        last_report: Rc::new(RefCell::new(initial.health_audit.clone())),
        busy: Rc::new(Cell::new(false)),
    };
    render_health(&health_ctx, initial.health_audit.as_ref());
    if runtime.read_only_mode {
        rerun_btn.set_sensitive(false);
        rerun_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let ctx_c = health_ctx.clone();
        rerun_btn.connect_clicked(move |_| rerun_health_audit(&ctx_c, true));
    }

    // 3. Compact wireless battery readiness strip (hidden unless permissions/BlueZ fix needed)
    let wireless_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    wireless_strip.add_css_class("nd-autofix-banner");
    wireless_strip.add_css_class("warn");
    wireless_strip.set_visible(false);

    let wireless_strip_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let wireless_strip_icon =
        safe_icon(Some("battery-good-symbolic"), "dialog-warning-symbolic");
    wireless_strip_icon.set_pixel_size(18);
    wireless_strip_icon.add_css_class("nd-autofix-icon");
    let wireless_strip_title = gtk4::Label::new(Some(tr(
        loc,
        "无线外设电量就绪提示",
        "Wireless Peripheral Battery Readiness",
    )));
    wireless_strip_title.add_css_class("nd-nav-title");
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

            confirm_action(Some(&btn), heading, body, accept, move || {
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
                            Err(err) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("修复未能完成：{err}"),
                                    UiLocale::EnUs => format!("The fix did not complete: {err}"),
                                };
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        })
    };

    let apply_wireless_home: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_w = runtime.clone();
        let strip_w = wireless_strip.clone();
        let rows_w = wireless_rows_box;
        let chip_cb = on_wireless_snapshot;
        let fix_fn = Rc::clone(&run_wireless_fix);

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            // 1. Update Quick Controls header wireless battery summary chip
            chip_cb(snap);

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
                row.add_css_class("nd-autofix-row");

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
                title.add_css_class("nd-row-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "安装通用 udev uaccess 规则后即可实时查看 Razer 等无线外设电量。",
                    "Install universal udev uaccess rules to read live battery levels for Razer and compatible peripherals.",
                )));
                desc.add_css_class("nd-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                if !perm_devices.is_empty() {
                    let devs_lbl = gtk4::Label::new(Some(&perm_devices.join(", ")));
                    devs_lbl.add_css_class("nd-caption");
                    devs_lbl.add_css_class("nd-user-content");
                    devs_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&devs_lbl, 48);
                    col.append(&devs_lbl);
                }

                let btn = gtk4::Button::with_label(tr(
                    loc,
                    "一键修复外设电量权限",
                    "Fix Peripheral Battery Access",
                ));
                btn.add_css_class("nd-action-primary");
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
                row.add_css_class("nd-autofix-row");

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
                title.add_css_class("nd-row-title");
                title.set_halign(gtk4::Align::Start);
                configure_ellipsize(&title, 48);

                let desc = gtk4::Label::new(Some(tr(
                    loc,
                    "启用 /etc/bluetooth/main.conf 实验电量接口后，可上报更多蓝牙耳机、鼠标与手柄电量。",
                    "Enable Experimental mode in /etc/bluetooth/main.conf to report battery levels for more Bluetooth peripherals.",
                )));
                desc.add_css_class("nd-caption");
                desc.set_halign(gtk4::Align::Start);
                desc.set_xalign(0.0);
                desc.set_wrap(true);

                col.append(&title);
                col.append(&desc);

                let btn = gtk4::Button::with_label(tr(
                    loc,
                    "一键开启蓝牙电量报告",
                    "Enable Bluetooth Battery Reporting",
                ));
                btn.add_css_class("nd-action-primary");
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
    {
        let slot_clear = Rc::clone(&wireless_refresh_slot);
        wireless_strip.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rw = Rc::clone(&refresh_wireless);
        coord.on_hydrated_once(move || rw());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::PacFileEntry;
    use std::path::PathBuf;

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
    fn pacnew_summary_hides_when_empty_and_counts_accurately() {
        let empty = PacScanReport::default();
        assert!(summarize_pacnew_report(&empty).is_none());

        let mk = |kind: PacFileKind, rel: &str| PacFileEntry {
            kind,
            pac_path: PathBuf::from(format!("/etc/{rel}")),
            live_path: PathBuf::from(format!("/etc/{}", rel.trim_end_matches(".pacnew").trim_end_matches(".pacsave"))),
            relative_pac_path: rel.into(),
            relative_live_path: rel.into(),
            live_exists: true,
            requires_root_read: false,
            is_binary: false,
            is_sensitive_auth: false,
            identical: false,
            diff_text: None,
        };
        let report = PacScanReport {
            entries: vec![
                mk(PacFileKind::Pacnew, "pacman.conf.pacnew"),
                mk(PacFileKind::Pacnew, "mkinitcpio.conf.pacnew"),
                mk(PacFileKind::Pacsave, "locale.gen.pacsave"),
                mk(PacFileKind::Pacnew, "systemd/journald.conf.pacnew"),
            ],
            skipped_unreadable_dirs: 2,
            scanned_entries: 400,
            truncated_by_limit: false,
        };
        let summary = summarize_pacnew_report(&report).expect("non-empty pac report");
        assert_eq!(summary.total_count, 4);
        assert_eq!(summary.pacnew_count, 3);
        assert_eq!(summary.pacsave_count, 1);
        assert_eq!(summary.sample_paths.len(), 3);
        assert_eq!(summary.extra_count, 1);
    }

    #[test]
    fn autofix_and_pacnew_copy_is_strict_single_language() {
        let mk_summary = |n: usize, s: usize| PacnewAttentionSummary {
            total_count: n + s,
            pacnew_count: n,
            pacsave_count: s,
            sample_paths: vec!["/etc/pacman.conf.pacnew".into()],
            extra_count: 0,
        };
        for loc in UiLocale::ALL {
            let mut samples: Vec<String> = Vec::new();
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
            for summary in [mk_summary(2, 0), mk_summary(0, 1), mk_summary(2, 1)] {
                let (badge, desc) = format_pacnew_attention_copy(&summary, loc);
                samples.push(badge);
                samples.push(desc);
            }
            samples.extend([
                tr(
                    loc,
                    "发现待处理的 .pacnew / .pacsave 配置残留",
                    "Pending .pacnew / .pacsave Config Residuals",
                )
                .into(),
                tr(
                    loc,
                    "正在后台只读扫描 /etc 中的软件包更新残留配置文件…",
                    "Scanning /etc in the background for pending package config residuals...",
                )
                .into(),
                tr(loc, "前往合并处理", "Resolve Diffs").into(),
                tr(
                    loc,
                    "跳转到配置中心查看差异并安全合并或清理",
                    "Jump to Configs & Audit to inspect diffs and resolve safely",
                )
                .into(),
                tr(loc, "无线外设电量就绪提示", "Wireless Peripheral Battery Readiness").into(),
                tr(loc, "一键修复外设电量权限", "Fix Peripheral Battery Access").into(),
                tr(loc, "一键开启蓝牙电量报告", "Enable Bluetooth Battery Reporting").into(),
                tr(loc, "无线电量中心", "Battery Hub").into(),
                tr(loc, "立即查看", "Review Now").into(),
                tr(loc, "前往处理", "Open").into(),
                tr(loc, "查看位置", "Inspect").into(),
            ]);
            for text in samples {
                validate_single_language_copy(loc, &text)
                    .unwrap_or_else(|e| panic!("{loc}: {text:?} -> {e}"));
            }
        }
        validate_single_language_copy(UiLocale::ZhCn, "整机运行状态良好 · 全部 7 项核心体检通过")
            .unwrap();
    }

    #[test]
    fn deep_links_target_real_domain_tabs() {
        for layer in 1..=7 {
            assert_ne!(deep_link_for_layer(layer).0, StudioTab::Home);
        }
    }

    #[test]
    fn finding_aware_deep_links_cover_all_fifteen_branches_and_edge_cases() {
        let cases: &[(u8, AuditSeverity, &str, StudioTab, &str)] = &[
            // 1. Layer 1 -> configs-editor
            (
                1,
                AuditSeverity::Error,
                "KDL validation failed: syntax error",
                StudioTab::ConfigsAudit,
                "configs-editor",
            ),
            // 2. Layer 2 -> perf-cockpit
            (
                2,
                AuditSeverity::Warn,
                "Intel Arc B580 (driver xe), VA-API iHD: missing, PSR guard: default",
                StudioTab::PerformanceGaming,
                "perf-cockpit",
            ),
            // 3. Layer 3 USB / headroom / Wine -> audio-input-quantum
            (
                3,
                AuditSeverity::Warn,
                "PipeWire: active, WirePlumber: active, libpulse 17.0, high-rate USB headroom: low",
                StudioTab::AudioCapture,
                "audio-input-quantum",
            ),
            (
                3,
                AuditSeverity::Warn,
                "Wine audio crackling on USB DAC",
                StudioTab::AudioCapture,
                "audio-input-quantum",
            ),
            // 4. Layer 3 PipeWire/WirePlumber inactive (even if USB headroom is protected) -> audio-master
            (
                3,
                AuditSeverity::Warn,
                "PipeWire: inactive, WirePlumber: active, libpulse 17.0, high-rate USB headroom: protected",
                StudioTab::AudioCapture,
                "audio-master",
            ),
            (
                3,
                AuditSeverity::Warn,
                "PipeWire: inactive, WirePlumber: inactive, libpulse unknown",
                StudioTab::AudioCapture,
                "audio-master",
            ),
            // 5. Layer 4 -> net-remote
            (
                4,
                AuditSeverity::Warn,
                "Session D-Bus: connected, XDG Portal: on-demand",
                StudioTab::NetworkRemote,
                "net-remote",
            ),
            // 6. Layer 5 Fcitx5 missing -> input-fcitx5
            (
                5,
                AuditSeverity::Warn,
                "Font directories: present, Fcitx5: not installed",
                StudioTab::DisplayInput,
                "input-fcitx5",
            ),
            (
                5,
                AuditSeverity::Warn,
                "fcitx5 daemon inactive",
                StudioTab::DisplayInput,
                "input-fcitx5",
            ),
            // 7. Layer 5 Fonts missing (even when Fcitx5 is installed) -> appearance-fonts-themes
            (
                5,
                AuditSeverity::Warn,
                "Font directories: missing, Fcitx5: installed",
                StudioTab::Appearance,
                "appearance-fonts-themes",
            ),
            (
                5,
                AuditSeverity::Warn,
                "Font directories missing",
                StudioTab::Appearance,
                "appearance-fonts-themes",
            ),
            // 8. Layer 6 non-zero pending .pacnew/.pacsave -> pacnew-resolver
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: madvise, pending .pacnew/.pacsave: 1",
                StudioTab::ConfigsAudit,
                "pacnew-resolver",
            ),
            // 9. Layer 6 ZRAM inactive with pending .pacnew/.pacsave: 0 -> storage-zram-maint
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: inactive, vm.swappiness=60, Btrfs async discard: enabled, THP: madvise, pending .pacnew/.pacsave: 0",
                StudioTab::StorageServices,
                "storage-zram-maint",
            ),
            // 10. Layer 6 THP: always with ZRAM: active and pending .pacnew/.pacsave: 0 -> kernel-tunables
            (
                6,
                AuditSeverity::Warn,
                "ZRAM: active, vm.swappiness=60, Btrfs async discard: enabled, THP: always, pending .pacnew/.pacsave: 0",
                StudioTab::ConfigsAudit,
                "kernel-tunables",
            ),
            // 11. Layer 7 custom-window-rules -> niri-window-rules
            (
                7,
                AuditSeverity::Error,
                "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: invalid (custom-window-rules.kdl), Session env: not configured",
                StudioTab::NotificationsKeybinds,
                "niri-window-rules",
            ),
            // 12. Layer 7 custom-binds -> keybinds-table
            (
                7,
                AuditSeverity::Warn,
                "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: missing (custom-binds.kdl), Session env: not configured",
                StudioTab::NotificationsKeybinds,
                "keybinds-table",
            ),
            // 13. Layer 7 60-niridesk-proxy -> net-proxy
            (
                7,
                AuditSeverity::Error,
                "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: ok, Session env: invalid (60-niridesk-proxy.conf)",
                StudioTab::NetworkRemote,
                "net-proxy",
            ),
            // 14. Layer 7 61-niridesk-user-env -> configs-user-env
            (
                7,
                AuditSeverity::Error,
                "Polkit: active, Firewall: enabled, Secret Keyring: ready, Niri guards: ok, Session env: invalid (61-niridesk-user-env.conf)",
                StudioTab::ConfigsAudit,
                "configs-user-env",
            ),
            // 15. Layer 7 Firewall/Polkit/Keyring (must NOT falsely trigger on valid Session env: ok (...)) -> pkg-security
            (
                7,
                AuditSeverity::Warn,
                "Polkit: active, Firewall: disabled, Secret Keyring: ready, Niri guards: ok, Session env: ok (60-niridesk-proxy.conf, 61-niridesk-user-env.conf)",
                StudioTab::PackagesSecurity,
                "pkg-security",
            ),
            // Fallback unknown layer -> system-audit
            (
                99,
                AuditSeverity::Warn,
                "Unknown layer diagnostic",
                StudioTab::ConfigsAudit,
                "system-audit",
            ),
        ];

        for &(layer, sev, detail, expected_tab, expected_card) in cases {
            let item = audit_item(layer, sev, detail);
            let actual = deep_link_for_audit_item(&item);
            assert_eq!(
                actual,
                (expected_tab, expected_card),
                "unexpected deep link for layer={layer} detail={detail:?}"
            );
            assert_ne!(actual.0, StudioTab::Home);
            for loc in UiLocale::ALL {
                let tip = deep_link_destination_label(actual.0, actual.1, loc);
                validate_single_language_copy(loc, tip)
                    .unwrap_or_else(|e| panic!("invalid tooltip {tip:?} ({loc}) -> {e}"));
            }
        }
    }

    #[test]
    fn health_jump_targets_route_single_issue_directly_and_multi_to_audit() {
        let pac = audit_item(
            6,
            AuditSeverity::Warn,
            "ZRAM: active, THP: madvise, pending .pacnew/.pacsave: 1",
        );
        let fw = audit_item(7, AuditSeverity::Warn, "Firewall: disabled");

        assert_eq!(
            resolve_health_jump_targets(&[]),
            (
                (StudioTab::ConfigsAudit, "system-audit"),
                (StudioTab::ConfigsAudit, "system-audit"),
            )
        );
        assert_eq!(
            resolve_health_jump_targets(&[&pac]),
            (
                (StudioTab::ConfigsAudit, "pacnew-resolver"),
                (StudioTab::ConfigsAudit, "pacnew-resolver"),
            )
        );
        assert_eq!(
            resolve_health_jump_targets(&[&pac, &fw]),
            (
                (StudioTab::ConfigsAudit, "pacnew-resolver"),
                (StudioTab::ConfigsAudit, "system-audit"),
            )
        );
    }
}
