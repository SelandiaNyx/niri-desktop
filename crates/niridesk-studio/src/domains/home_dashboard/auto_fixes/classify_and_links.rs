//! Pure, unit-tested classifiers, finding-aware deep-link routers, `.pacnew`/`.pacsave`
//! summaries, and single-language remediation copy tables (zero GTK dependency).
//!
//! - **Owns**: `HomeFix`, `classify_audit_fix`, `deep_link_for_audit_item`, `deep_link_for_layer`,
//!   `deep_link_destination_label`, `resolve_health_jump_targets`, `fix_copy`, `WirelessHomeFix`,
//!   `wireless_fix_copy`, `PacnewAttentionSummary`, `summarize_pacnew_report`,
//!   `format_pacnew_attention_copy`, and `sanitize_copy`.
//! - **Does NOT own**: GTK widget layout (`health_render.rs`, `autofix_strips.rs`) or Polkit calls.
//! - **Fault-isolation & safety boundaries**: Matching uses stable machine-formatted English tokens
//!   from `niridesk_sys::run_seven_layer_health_audit` so localized copy edits never disable fixes.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileKind, PacScanReport};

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

/// Returns `true` when `haystack` contains `needle` with no alphanumeric character immediately
/// before the match (so `"10 .pacnew"` / `"10 pending"` do not match `"0 .pacnew"` / `"0 pending"`).
fn contains_token_boundary(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let prev_is_alnum = haystack[..idx]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        if !prev_is_alnum {
            return true;
        }
        start = idx + needle.len();
    }
    false
}

/// Detect whether `detail_en` reports one or more pending `.pacnew`/`.pacsave` residuals.
///
/// Explicitly distinguishes `pending .pacnew/.pacsave: 0` (clean) from counts `> 0`, while also
/// supporting concise synthetic `.pacnew`/`.pacsave` findings in tests.
fn detail_mentions_pending_pacnew(detail_en: &str) -> bool {
    if detail_en.contains("pending .pacnew/.pacsave: unknown") {
        // An incomplete scan must not obscure an actionable storage issue.
        return !detail_mentions_zram_issue(detail_en) && !detail_en.contains("THP: always");
    }
    if let Some(count) = parse_pending_pacnew_count(detail_en) {
        return count > 0;
    }
    let lower = detail_en.to_ascii_lowercase();
    (lower.contains(".pacnew") || lower.contains(".pacsave"))
        && !contains_token_boundary(&lower, "0 .pacnew")
        && !contains_token_boundary(&lower, "0 pending")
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
        UiLocale::ZhCn => format!("{} 个候选文件", summary.total_count),
        UiLocale::EnUs if summary.total_count==1 => "1 candidate".into(),
        UiLocale::EnUs => format!("{} candidates", summary.total_count),
    };
    let desc = match (loc, summary.pacnew_count, summary.pacsave_count) {
        (UiLocale::ZhCn, n, 0) => format!(
            "检测到 {n} 个 .pacnew 软件包更新残留配置（尚未自动更改），可在配置中心按需对比公开文本，候选文件会保留。"
        ),
        (UiLocale::ZhCn, 0, s) => format!(
            "检测到 {s} 个 .pacsave 软件包卸载残留配置（尚未自动更改），可在配置中心按需查看公开文本，候选文件会保留。"
        ),
        (UiLocale::ZhCn, n, s) => format!(
            "检测到 {n} 个 .pacnew 与 {s} 个 .pacsave 更新残留配置（尚未自动更改），可在配置中心按需查看公开文本，候选文件会保留。"
        ),
        (UiLocale::EnUs, n, 0) => format!(
            "Detected {n} .pacnew file(s) under /etc (no automatic changes made). Compare public text in Configs & Audit. Candidate files are kept."
        ),
        (UiLocale::EnUs, 0, s) => format!(
            "Detected {s} .pacsave file(s) under /etc (no automatic changes made). Review public text in Configs & Audit. Candidate files are kept."
        ),
        (UiLocale::EnUs, n, s) => format!(
            "Detected {n} .pacnew and {s} .pacsave residual file(s) under /etc (no automatic changes made). Review public text in Configs & Audit. Candidate files are kept."
        ),
    };
    (badge, desc)
}

/// Strip the canonical 17 Bidi/invisible format chars and controls (collapsing whitespace first),
/// and return pure single-language copy for `loc`, otherwise a safe fallback.
pub(super) fn sanitize_copy(
    text: &str,
    fallback_zh: &'static str,
    fallback_en: &'static str,
    loc: UiLocale,
) -> String {
    let cleaned = crate::domains::sanitize::sanitize_single_line(text, usize::MAX);
    if !cleaned.is_empty() && validate_single_language_copy(loc, &cleaned).is_ok() {
        cleaned
    } else {
        tr(loc, fallback_zh, fallback_en).to_string()
    }
}
