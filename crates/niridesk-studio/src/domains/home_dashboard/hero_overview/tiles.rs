//! Clickable 2×4 hardware overview stat tile definitions and GTK helpers for `"home-overview"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::GpuDeviceInfo;

use super::probes::pick_primary_gpu;
use super::sanitize::{RAW_TEXT_MAX_CHARS, format_gpu_display, sanitize_display_text};
use crate::domains::{DomainCoordinator, safe_icon, set_pointer};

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

    /// Export describes the destination of each tile. Never fabricate a
    /// machine identity, usage number, temperature or running session.
    pub(super) fn gallery_label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::System => tr(loc, "主机名与时区", "Hostname & time zone"),
            Self::Kernel => tr(loc, "内核与引导", "Kernels & boot"),
            Self::Processor => tr(loc, "调度与加速", "Scheduling & boost"),
            Self::Graphics => tr(loc, "显卡监控", "GPU monitoring"),
            Self::Memory => tr(loc, "压缩与回收", "Compression & reclaim"),
            Self::SystemDisk => tr(loc, "分区与挂载", "Partitions & mounts"),
            Self::DesktopSession => tr(loc, "显示器布局", "Display layout"),
            Self::Uptime => tr(loc, "开机耗时", "Boot timeline"),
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
pub(super) struct StatTile {
    pub(super) root: gtk4::Button,
    pub(super) value: gtk4::Label,
    pub(super) caption: gtk4::Label,
    pub(super) meter: Option<gtk4::ProgressBar>,
}

pub(super) fn build_stat_tile(
    kind: OverviewStatKind,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> StatTile {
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
    if matches!(
        kind,
        OverviewStatKind::Memory | OverviewStatKind::SystemDisk
    ) {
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
    root.set_tooltip_text(Some(kind.tooltip(loc)));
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
///
/// Sanitizes Bidi overrides, zero-width format characters, and control characters (collapsing
/// whitespace first) as defense in depth before populating the label and optional tooltip.
pub(in crate::domains::home_dashboard) fn set_raw_text(lbl: &gtk4::Label, text: &str) {
    let clean = sanitize_display_text(text, RAW_TEXT_MAX_CHARS);
    lbl.set_text(&clean);
    if clean.chars().count() > 28 {
        lbl.set_tooltip_text(Some(&clean));
    } else {
        lbl.set_tooltip_text(None);
    }
    lbl.add_css_class("nd-user-content");
}

pub(super) fn set_meter(meter: Option<&gtk4::ProgressBar>, fraction: f64) {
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

pub(super) fn apply_gpu_to_labels(
    value: &gtk4::Label,
    caption: &gtk4::Label,
    gpus: &[GpuDeviceInfo],
    loc: UiLocale,
) {
    match pick_primary_gpu(gpus) {
        Some(primary) => {
            let (model, caption_txt) = format_gpu_display(
                &primary.model_name,
                &primary.card_name,
                &primary.driver,
                gpus.len(),
                loc,
            );
            set_raw_text(value, &model);
            set_raw_text(caption, &caption_txt);
        }
        None => {
            value.set_text(tr(loc, "未检测到独立渲染设备", "No render device detected"));
            caption.set_text(tr(loc, "已使用软件渲染回退", "Software rendering fallback"));
        }
    }
}
