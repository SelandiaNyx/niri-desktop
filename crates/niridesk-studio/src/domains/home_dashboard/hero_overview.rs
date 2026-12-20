//! Home Submodule — Editorial Overview Card, Hardware/Procfs Probes & Live Meters (`"home-overview"`).
//!
//! - **Owns**:
//!   1. Pure, unit-tested system identity & procfs parsers (`parse_os_release_pretty_name`,
//!      `parse_meminfo_total_available`, `parse_cpuinfo_model`, `parse_uptime_secs`,
//!      `format_uptime`, `pick_primary_gpu`, `usage_caption`).
//!   2. Card 1 (`"home-overview"`) interactive 2×4 hardware & session overview grid: OS +
//!      hostname, kernel + architecture, CPU model + dynamic P/E/thread topology, primary GPU +
//!      multi-GPU count (with off-thread `discover_gpus()` fallback via
//!      `DomainCoordinator::spawn_scoped`), memory usage meter, root `/` disk meter, Niri/daemon
//!      session status, and boot uptime — each clickable with pointer cursor, trailing arrow, and
//!      localized destination tooltip jumping straight to its owning Studio settings card.
//! - **Does NOT own**: Health audit / `.pacnew` / wireless auto-fix strips (`auto_fixes.rs`),
//!   quick-toggle tiles / deep cockpit strip / launchpad (`quick_tiles.rs`), or any config writes.
//! - **Hardware universality & fault isolation (Rules 1 & 3.2)**: Never assumes a CPU layout,
//!   PCI slot, or GPU vendor; reads from `StudioInitialData`, `/etc/os-release`, and `/proc`,
//!   degrading gracefully to `"Unavailable"` / software fallback when probes return empty.

use std::fs;
use std::path::Path;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{GpuDeviceInfo, discover_gpus};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, safe_icon, set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

// ============================================================================
// Pure, unit-tested probes & formatters (no GTK)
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

/// Human uptime in pure single-language copy (`已运行 3 天 4 小时` / `Up 3d 4h`).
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

/// Format compact memory/disk utilization summary in pure single-language copy.
pub(super) fn usage_caption(used: u64, total: u64, loc: UiLocale) -> String {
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

// ============================================================================
// GTK helpers & Card 1 ("home-overview") builder
// ============================================================================

fn read_trimmed(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Semantic identifier for each of the 8 Hardware Overview Stat Tiles (`"home-overview"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverviewStatKind {
    System,
    Kernel,
    Processor,
    Graphics,
    Memory,
    SystemDisk,
    DesktopSession,
    Uptime,
}

impl OverviewStatKind {
    pub const ALL: [Self; 8] = [
        Self::System,
        Self::Kernel,
        Self::Processor,
        Self::Graphics,
        Self::Memory,
        Self::SystemDisk,
        Self::DesktopSession,
        Self::Uptime,
    ];

    pub const fn key_label(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::System, UiLocale::ZhCn) => "操作系统",
            (Self::Kernel, UiLocale::ZhCn) => "内核版本",
            (Self::Processor, UiLocale::ZhCn) => "处理器",
            (Self::Graphics, UiLocale::ZhCn) => "图形显卡",
            (Self::Memory, UiLocale::ZhCn) => "内存",
            (Self::SystemDisk, UiLocale::ZhCn) => "系统盘",
            (Self::DesktopSession, UiLocale::ZhCn) => "桌面会话",
            (Self::Uptime, UiLocale::ZhCn) => "运行时长",
            (Self::System, UiLocale::EnUs) => "System",
            (Self::Kernel, UiLocale::EnUs) => "Kernel",
            (Self::Processor, UiLocale::EnUs) => "Processor",
            (Self::Graphics, UiLocale::EnUs) => "Graphics",
            (Self::Memory, UiLocale::EnUs) => "Memory",
            (Self::SystemDisk, UiLocale::EnUs) => "System Disk",
            (Self::DesktopSession, UiLocale::EnUs) => "Desktop Session",
            (Self::Uptime, UiLocale::EnUs) => "Uptime",
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::System => "computer-symbolic",
            Self::Kernel => "system-run-symbolic",
            Self::Processor => "speedometer-symbolic",
            Self::Graphics => "video-display-symbolic",
            Self::Memory => "drive-multidisk-symbolic",
            Self::SystemDisk => "drive-harddisk-symbolic",
            Self::DesktopSession => "preferences-desktop-display-symbolic",
            Self::Uptime => "alarm-symbolic",
        }
    }

    pub const fn has_meter(self) -> bool {
        matches!(self, Self::Memory | Self::SystemDisk)
    }

    /// Exact Studio destination `(tab, card_id)` opened when the user clicks this stat tile.
    pub const fn target(self) -> (StudioTab, &'static str) {
        match self {
            Self::System => (StudioTab::Appearance, "appearance-timezone"),
            Self::Kernel => (StudioTab::StorageServices, "boot-kernels"),
            Self::Processor => (StudioTab::PerformanceGaming, "perf-scx-silicon"),
            Self::Graphics => (StudioTab::PerformanceGaming, "perf-cockpit"),
            Self::Memory => (StudioTab::StorageServices, "storage-zram-maint"),
            Self::SystemDisk => (StudioTab::StorageServices, "storage-mounts"),
            Self::DesktopSession => (StudioTab::DisplayInput, "display-canvas"),
            Self::Uptime => (StudioTab::StorageServices, "services-boot-profile"),
        }
    }

    /// Pure single-language tooltip explaining where clicking this stat tile navigates.
    pub const fn tooltip(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::System, UiLocale::ZhCn) => "点击前往系统身份、主机名与时区设置",
            (Self::Kernel, UiLocale::ZhCn) => "点击前往引导器与已安装内核管理",
            (Self::Processor, UiLocale::ZhCn) => "点击前往 CPU 调度器与睿频控制",
            (Self::Graphics, UiLocale::ZhCn) => "点击前往显卡与处理器实时监控",
            (Self::Memory, UiLocale::ZhCn) => "点击前往 ZRAM 内存压缩与防卡死维护",
            (Self::SystemDisk, UiLocale::ZhCn) => "点击前往磁盘分区、挂载与存储监控",
            (Self::DesktopSession, UiLocale::ZhCn) => "点击前往多显示器画布与桌面显示设置",
            (Self::Uptime, UiLocale::ZhCn) => "点击前往开机启动耗时与服务影响分析",
            (Self::System, UiLocale::EnUs) => "Open System Identity, Hostname & Timezone",
            (Self::Kernel, UiLocale::EnUs) => "Open Bootloader & Installed Kernels",
            (Self::Processor, UiLocale::EnUs) => "Open CPU Scheduler & Boost Control",
            (Self::Graphics, UiLocale::EnUs) => "Open GPU & Processor Live Telemetry",
            (Self::Memory, UiLocale::EnUs) => "Open ZRAM Compression & Maintenance",
            (Self::SystemDisk, UiLocale::EnUs) => "Open Disk Partitions & Mounts",
            (Self::DesktopSession, UiLocale::EnUs) => "Open Multi-Monitor Display Canvas",
            (Self::Uptime, UiLocale::EnUs) => "Open Boot Timing & Startup Profiler",
        }
    }
}

/// A clickable key/value statistic tile inside the machine overview grid.
struct StatTile {
    root: gtk4::Button,
    value: gtk4::Label,
    caption: gtk4::Label,
    meter: Option<gtk4::ProgressBar>,
}

fn build_stat_tile(kind: OverviewStatKind, coord: &DomainCoordinator, loc: UiLocale) -> StatTile {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    top_row.set_hexpand(true);
    let icon = safe_icon(Some(kind.icon_name()), "computer-symbolic");
    icon.set_pixel_size(14);
    icon.set_valign(gtk4::Align::Center);
    icon.add_css_class("nd-home-stat-icon");

    let key_lbl = gtk4::Label::new(Some(kind.key_label(loc)));
    key_lbl.add_css_class("nd-overline");
    key_lbl.set_halign(gtk4::Align::Fill);
    key_lbl.set_xalign(0.0);
    key_lbl.set_hexpand(true);
    key_lbl.set_single_line_mode(true);
    key_lbl.set_ellipsize(pango::EllipsizeMode::End);
    key_lbl.set_width_chars(1);

    top_row.append(&icon);
    top_row.append(&key_lbl);

    let value = gtk4::Label::new(None);
    value.add_css_class("nd-row-title");
    if matches!(
        kind,
        OverviewStatKind::Memory
            | OverviewStatKind::SystemDisk
            | OverviewStatKind::Uptime
            | OverviewStatKind::Kernel
    ) {
        value.add_css_class("nd-tabular");
    }
    value.set_halign(gtk4::Align::Fill);
    value.set_xalign(0.0);
    value.set_hexpand(true);
    value.set_single_line_mode(true);
    value.set_ellipsize(pango::EllipsizeMode::End);
    value.set_width_chars(1);

    let caption = gtk4::Label::new(None);
    caption.add_css_class("nd-caption");
    if matches!(kind, OverviewStatKind::Memory | OverviewStatKind::SystemDisk) {
        caption.add_css_class("nd-tabular");
    }
    caption.set_halign(gtk4::Align::Fill);
    caption.set_xalign(0.0);
    caption.set_hexpand(true);
    caption.set_single_line_mode(true);
    caption.set_ellipsize(pango::EllipsizeMode::End);
    caption.set_width_chars(1);

    col.append(&top_row);
    col.append(&value);
    let meter = kind.has_meter().then(|| {
        let pb = gtk4::ProgressBar::new();
        pb.add_css_class("nd-meter");
        pb.set_hexpand(true);
        col.append(&pb);
        pb
    });
    col.append(&caption);

    let root = gtk4::Button::builder().child(&col).build();
    root.add_css_class("nd-tile");
    root.add_css_class("nd-home-stat-btn");
    root.set_hexpand(true);
    let tip = kind.tooltip(loc);
    root.set_tooltip_text(Some(tip));
    root.update_property(&[gtk4::accessible::Property::Label(kind.key_label(loc))]);
    set_pointer(&root);

    let (tab, card_id) = kind.target();
    let coord_c = coord.clone();
    root.connect_clicked(move |_| coord_c.navigate_to(tab, card_id));

    StatTile {
        root,
        value,
        caption,
        meter,
    }
}

/// Set a raw, machine-provided string (OS name, CPU/GPU model, kernel, SSID...) and mark it as
/// user content so the strict single-language audit never rewrites real hardware names.
pub(super) fn set_raw_text(lbl: &gtk4::Label, text: &str) {
    lbl.set_text(text);
    // Only shadow the parent tile button's destination tooltip when hardware text is long enough
    // to ellipsize; short values let the tile's navigation tooltip show cleanly.
    if text.chars().count() > 28 {
        lbl.set_tooltip_text(Some(text));
    } else {
        lbl.set_tooltip_text(None);
    }
    lbl.add_css_class("nd-user-content");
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

/// Build Card 1 (`"home-overview"`): Machine Overview & Live Hardware/Session Metrics.
///
/// Returns `(card, body)` so `mod.rs` can attach the auto-fix / `.pacnew` / wireless strips
/// directly inside Card 1's body while preserving the `"home-overview"` anchor on the outer card.
pub(super) fn build_overview_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Box) {
    let (ov_card, ov_actions, ov_body) = build_section_card(
        tr(loc, "整机概览与健康护航", "Machine Overview & Health"),
        Some(tr(
            loc,
            "实时读取本机硬件与系统信息，并把体检发现的问题变成一键可修的按钮。",
            "Live hardware and system details, with health findings turned into one-click fixes.",
        )),
    );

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
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    stats_grid.add_css_class("nd-home-stats");

    let t_os = build_stat_tile(OverviewStatKind::System, coord, loc);
    let t_kernel = build_stat_tile(OverviewStatKind::Kernel, coord, loc);
    let t_cpu = build_stat_tile(OverviewStatKind::Processor, coord, loc);
    let t_gpu = build_stat_tile(OverviewStatKind::Graphics, coord, loc);
    let t_mem = build_stat_tile(OverviewStatKind::Memory, coord, loc);
    let t_disk = build_stat_tile(OverviewStatKind::SystemDisk, coord, loc);
    let t_session = build_stat_tile(OverviewStatKind::DesktopSession, coord, loc);
    let t_uptime = build_stat_tile(OverviewStatKind::Uptime, coord, loc);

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
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        stats_grid.attach(&tile.root, col, row, 1, 1);
    }
    ov_body.append(&stats_grid);

    (ov_card, ov_body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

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
    fn overview_copy_is_strict_single_language() {
        for loc in UiLocale::ALL {
            for secs in [42, 7_200, 400_000] {
                validate_single_language_copy(loc, &format_uptime(secs, loc)).unwrap();
            }
            validate_single_language_copy(loc, &usage_caption(3 << 30, 16 << 30, loc)).unwrap();
            for kind in OverviewStatKind::ALL {
                validate_single_language_copy(loc, kind.key_label(loc))
                    .unwrap_or_else(|e| panic!("key_label {kind:?} ({loc}) -> {e}"));
                validate_single_language_copy(loc, kind.tooltip(loc))
                    .unwrap_or_else(|e| panic!("tooltip {kind:?} ({loc}) -> {e}"));
            }
        }
    }

    #[test]
    fn overview_stat_tiles_deep_link_to_exact_domain_cards() {
        let expected = [
            (
                OverviewStatKind::System,
                (StudioTab::Appearance, "appearance-timezone"),
            ),
            (
                OverviewStatKind::Kernel,
                (StudioTab::StorageServices, "boot-kernels"),
            ),
            (
                OverviewStatKind::Processor,
                (StudioTab::PerformanceGaming, "perf-scx-silicon"),
            ),
            (
                OverviewStatKind::Graphics,
                (StudioTab::PerformanceGaming, "perf-cockpit"),
            ),
            (
                OverviewStatKind::Memory,
                (StudioTab::StorageServices, "storage-zram-maint"),
            ),
            (
                OverviewStatKind::SystemDisk,
                (StudioTab::StorageServices, "storage-mounts"),
            ),
            (
                OverviewStatKind::DesktopSession,
                (StudioTab::DisplayInput, "display-canvas"),
            ),
            (
                OverviewStatKind::Uptime,
                (StudioTab::StorageServices, "services-boot-profile"),
            ),
        ];
        for (kind, target) in expected {
            assert_eq!(kind.target(), target);
            assert_ne!(target.0, StudioTab::Home);
        }
    }
}
