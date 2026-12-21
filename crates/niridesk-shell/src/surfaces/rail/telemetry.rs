//! `Spatial Rail` End Zone: Live 4-cell Hardware & Network Telemetry Pod.
//!
//! ## What This Module Owns
//! - The grouped `.nd-telemetry-pod` containing `CPU`, `GPU`, `MEM`, and `NET` cells.
//! - Left-click alternating display modes (`Usage% <-> Temp°C` for CPU/GPU/MEM;
//!   `Down/Up Throughput <-> IPv4` for NET) and right-click deep-jump into `niridesk-studio`.
//! - Compact unit formatting (`format_compact_rate`, `format_tooltip_rate`, `format_vertical_ipv4`)
//!   and threshold CSS styling (`warn` / `hot`).
//!
//! ## What This Module Does NOT Own
//! - Hardware/procfs/sysfs sampling (`niridesk-sys`) or 4-edge rail orientation reflow (`layout_reflow`).
//! - Scroll controllers are intentionally NOT attached here so rail scrolling never disturbs cells.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{Rgb, tr};
use niridesk_ipc::{DockEdge, StudioTab, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MeterSeverity {
    Normal,
    Warn,
    Hot,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MicroMeterPalette {
    pub accent: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub trough: Rgb,
}

impl Default for MicroMeterPalette {
    fn default() -> Self {
        Self {
            accent: Rgb::hex("#39c5bb"),
            warning: Rgb::hex("#ffd166"),
            error: Rgb::hex("#ff6b8b"),
            trough: Rgb::hex("#1e2a33"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MonitorKind {
    Cpu,
    Gpu,
    Mem,
    Net,
}

impl MonitorKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Mem => "MEM",
            Self::Net => "NET",
        }
    }

    fn studio_target(self) -> (StudioTab, &'static str) {
        match self {
            Self::Cpu | Self::Gpu | Self::Mem => (StudioTab::PerformanceGaming, "perf-cockpit"),
            Self::Net => (StudioTab::NetworkRemote, "net-wifi"),
        }
    }
}

#[derive(Clone)]
pub(super) struct MonitorCell {
    pub kind: MonitorKind,
    pub btn: gtk4::Button,
    pub inner_box: gtk4::Box,
    pub val_label: gtk4::Label,
    pub meter_bar: gtk4::DrawingArea,
    pub load_fraction: Rc<Cell<f64>>,
    pub severity: Rc<Cell<MeterSeverity>>,
    pub alt_mode: Rc<Cell<bool>>,
}

/// Live 4-cell telemetry pod and cached snapshot for instant click-toggle re-rendering.
pub(super) struct TelemetryPod {
    pub container: gtk4::Box,
    pub cells: [MonitorCell; 4],
    latest_telemetry: Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    palette: Rc<Cell<MicroMeterPalette>>,
}

/// Build the 4-cell telemetry pod (`CPU` / `GPU` / `MEM` / `NET`) wired to `ui_tx`.
pub(super) fn build(
    initial_telemetry: Option<SystemTelemetrySnapshot>,
    current_edge: &Rc<Cell<DockEdge>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TelemetryPod {
    let latest_telemetry = Rc::new(RefCell::new(initial_telemetry));
    let palette = Rc::new(Cell::new(MicroMeterPalette::default()));

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    container.add_css_class("nd-telemetry-pod");
    container.set_halign(gtk4::Align::Center);
    container.set_valign(gtk4::Align::Center);

    let cpu_cell = build_monitor_cell(
        MonitorKind::Cpu,
        &latest_telemetry,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let gpu_cell = build_monitor_cell(
        MonitorKind::Gpu,
        &latest_telemetry,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let mem_cell = build_monitor_cell(
        MonitorKind::Mem,
        &latest_telemetry,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let net_cell = build_monitor_cell(
        MonitorKind::Net,
        &latest_telemetry,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );

    container.append(&cpu_cell.btn);
    container.append(&gpu_cell.btn);
    container.append(&mem_cell.btn);
    container.append(&net_cell.btn);

    TelemetryPod {
        container,
        cells: [cpu_cell, gpu_cell, mem_cell, net_cell],
        latest_telemetry,
        palette,
    }
}

impl TelemetryPod {
    /// Update Cairo micro-meter palette from the active `ResolvedTheme` roles.
    pub fn sync_palette(&self, accent: Rgb, warning: Rgb, error: Rgb, trough: Rgb) {
        self.palette.set(MicroMeterPalette {
            accent,
            warning,
            error,
            trough,
        });
        for cell in &self.cells {
            cell.meter_bar.queue_draw();
        }
    }

    /// Store the latest telemetry snapshot and re-render all 4 monitor cells.
    pub fn sync(
        &self,
        telemetry: Option<&SystemTelemetrySnapshot>,
        horizontal: bool,
        loc: UiLocale,
    ) {
        *self.latest_telemetry.borrow_mut() = telemetry.cloned();
        self.refresh(horizontal, loc);
    }

    /// Re-render all 4 monitor cells using the cached telemetry snapshot.
    pub fn refresh(&self, horizontal: bool, loc: UiLocale) {
        let tele = self.latest_telemetry.borrow();
        for cell in &self.cells {
            render_monitor_cell(cell, tele.as_ref(), horizontal, loc);
        }
    }
}

fn build_monitor_cell(
    kind: MonitorKind,
    latest_telemetry: &Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    palette: &Rc<Cell<MicroMeterPalette>>,
    current_edge: &Rc<Cell<DockEdge>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> MonitorCell {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-telemetry-cell");
    btn.set_cursor_from_name(Some("pointer"));

    let inner_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    inner_box.set_halign(gtk4::Align::Center);
    inner_box.set_valign(gtk4::Align::Center);

    let tag_label = gtk4::Label::new(Some(kind.tag()));
    tag_label.add_css_class("nd-telemetry-tag");

    let val_label = gtk4::Label::new(Some("--"));
    val_label.add_css_class("nd-telemetry-val");
    val_label.set_justify(gtk4::Justification::Center);

    let load_fraction = Rc::new(Cell::new(0.0_f64));
    let severity = Rc::new(Cell::new(MeterSeverity::Normal));
    let meter_bar = gtk4::DrawingArea::new();
    meter_bar.set_content_width(24);
    meter_bar.set_content_height(3);
    meter_bar.set_halign(gtk4::Align::Center);
    meter_bar.set_valign(gtk4::Align::Center);
    meter_bar.set_margin_top(1);
    {
        let frac_ref = Rc::clone(&load_fraction);
        let sev_ref = Rc::clone(&severity);
        let pal_ref = Rc::clone(palette);
        meter_bar.set_draw_func(move |_, cr, w, h| {
            let wf = f64::from(w).max(1.0);
            let hf = f64::from(h).max(1.0);
            let r = hf * 0.5;
            let pal = pal_ref.get();
            let frac = frac_ref.get().clamp(0.0, 1.0);

            // Recessed pill trough
            cr.set_source_rgba(
                f64::from(pal.trough.r) / 255.0,
                f64::from(pal.trough.g) / 255.0,
                f64::from(pal.trough.b) / 255.0,
                0.55,
            );
            draw_pill_bar(cr, 0.0, 0.0, wf, hf, r);
            let _ = cr.fill();

            if frac > 0.01 {
                let fill_w = (wf * frac).max(hf);
                let c = match sev_ref.get() {
                    MeterSeverity::Normal => pal.accent,
                    MeterSeverity::Warn => pal.warning,
                    MeterSeverity::Hot => pal.error,
                };
                cr.set_source_rgba(
                    f64::from(c.r) / 255.0,
                    f64::from(c.g) / 255.0,
                    f64::from(c.b) / 255.0,
                    0.95,
                );
                draw_pill_bar(cr, 0.0, 0.0, fill_w, hf, r);
                let _ = cr.fill();
            }
        });
    }

    inner_box.append(&tag_label);
    inner_box.append(&val_label);
    inner_box.append(&meter_bar);
    btn.set_child(Some(&inner_box));

    let alt_mode = Rc::new(Cell::new(false));
    let cell = MonitorCell {
        kind,
        btn: btn.clone(),
        inner_box,
        val_label,
        meter_bar,
        load_fraction,
        severity,
        alt_mode: Rc::clone(&alt_mode),
    };

    // Left-click: toggle Usage <-> Temp (CPU/GPU/MEM) or Rate <-> IP (NET).
    {
        let cell_c = cell.clone();
        let tele_c = Rc::clone(latest_telemetry);
        let edge_c = Rc::clone(current_edge);
        let loc_c = Rc::clone(locale);
        btn.connect_clicked(move |_| {
            cell_c.alt_mode.set(!cell_c.alt_mode.get());
            render_monitor_cell(
                &cell_c,
                tele_c.borrow().as_ref(),
                edge_c.get().is_horizontal(),
                loc_c.get(),
            );
        });
    }

    // Right-click: deep-jump straight into Studio's Telemetry Cockpit or Wi-Fi/NIC card.
    {
        let tx = ui_tx.clone();
        let (target_tab, target_card) = kind.studio_target();
        let right = gtk4::GestureClick::new();
        right.set_button(3);
        right.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: target_tab,
                card_id: target_card.to_string(),
            });
        });
        btn.add_controller(right);
    }

    // Intentionally attach NO scroll controller so scroll wheel has zero effect.
    cell
}

fn draw_pill_bar(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - rad, y + h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + rad,
        y + h - rad,
        rad,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + rad,
        y + rad,
        rad,
        std::f64::consts::PI,
        std::f64::consts::PI * 1.5,
    );
    cr.close_path();
}

fn format_compact_rate(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.1}G", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 10_000_000 {
        format!("{}M", bytes_per_sec / 1_000_000)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1}M", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{}K", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec}B")
    }
}

fn format_tooltip_rate(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.2}GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1}MB/s", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{}KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec}B/s")
    }
}

fn format_vertical_ipv4(ip: &str) -> String {
    let mut parts = ip.split('.');
    if let (Some(a), Some(b), Some(c), Some(d)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    {
        format!("{a}.{b}\n.{c}.{d}")
    } else {
        ip.to_string()
    }
}

fn render_monitor_cell(
    cell: &MonitorCell,
    telemetry: Option<&SystemTelemetrySnapshot>,
    horizontal: bool,
    loc: UiLocale,
) {
    let alt = cell.alt_mode.get();
    if alt {
        cell.btn.add_css_class("alt-mode");
    } else {
        cell.btn.remove_css_class("alt-mode");
    }
    cell.btn.remove_css_class("warn");
    cell.btn.remove_css_class("hot");
    // Show the 2px Cairo micro-meter bar across all 4 rail edges (vertical AND horizontal).
    cell.meter_bar.set_visible(true);

    let mut next_frac = 0.0_f64;
    let mut next_sev = MeterSeverity::Normal;

    match cell.kind {
        MonitorKind::Cpu => {
            if let Some(tele) = telemetry {
                let pct = tele.cpu.usage_percent.clamp(0.0, 100.0);
                let temp = tele.cpu.package_temp_c;
                next_frac = f64::from(pct) / 100.0;
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else if horizontal {
                    match temp {
                        Some(t) => format!("{pct:.0}% {t:.0}°"),
                        None => format!("{pct:.0}%"),
                    }
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 85.0) {
                    cell.btn.add_css_class("hot");
                    next_sev = MeterSeverity::Hot;
                } else if pct >= 75.0 || temp.is_some_and(|t| t >= 70.0) {
                    cell.btn.add_css_class("warn");
                    next_sev = MeterSeverity::Warn;
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "不可用", "N/A").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "CPU 占用率 {pct:.0}% · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "CPU Usage {pct:.0}% · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "CPU 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "CPU Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Gpu => {
            if let Some(gpu) = telemetry.and_then(SystemTelemetrySnapshot::primary_gpu) {
                let pct = gpu.busy_percent.clamp(0.0, 100.0);
                let temp = gpu.pkg_temp_c;
                next_frac = f64::from(pct) / 100.0;
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else if horizontal {
                    match temp {
                        Some(t) => format!("{pct:.0}% {t:.0}°"),
                        None => format!("{pct:.0}%"),
                    }
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 80.0) {
                    cell.btn.add_css_class("hot");
                    next_sev = MeterSeverity::Hot;
                } else if pct >= 75.0 || temp.is_some_and(|t| t >= 65.0) {
                    cell.btn.add_css_class("warn");
                    next_sev = MeterSeverity::Warn;
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "不可用", "N/A").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "GPU 占用率 {pct:.0}% · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "GPU Usage {pct:.0}% · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "GPU 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "GPU Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Mem => {
            if let Some(tele) = telemetry {
                let pct = tele.memory.usage_percent.clamp(0.0, 100.0);
                let temp = tele.memory_temp_c();
                next_frac = f64::from(pct) / 100.0;
                let used_gib = tele.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total_gib = tele.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let text = if alt {
                    temp.map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "--°C".to_string())
                } else if horizontal {
                    match temp {
                        Some(t) => format!("{pct:.0}% {t:.0}°"),
                        None => format!("{pct:.0}%"),
                    }
                } else {
                    format!("{pct:.0}%")
                };
                cell.val_label.set_text(&text);

                if pct >= 90.0 || temp.is_some_and(|t| t >= 70.0) {
                    cell.btn.add_css_class("hot");
                    next_sev = MeterSeverity::Hot;
                } else if pct >= 80.0 || temp.is_some_and(|t| t >= 55.0) {
                    cell.btn.add_css_class("warn");
                    next_sev = MeterSeverity::Warn;
                }

                let temp_str = temp
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| tr(loc, "无传感器", "No sensor").to_string());
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "MEM 占用率 {pct:.0}% ({used_gib:.1}GiB / {total_gib:.1}GiB) · 温度 {temp_str} · 左键切换占用率与温度 · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "MEM Usage {pct:.0}% ({used_gib:.1}GiB / {total_gib:.1}GiB) · Temp {temp_str} · Left-click to toggle · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--°C" } else { "--%" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "MEM 监控 · 左键切换占用率与温度 · 右键打开 Studio",
                    "MEM Monitor · Left-click to toggle usage/temp · Right-click for Studio",
                )));
            }
        }
        MonitorKind::Net => {
            if let Some(tele) = telemetry {
                let rx = tele.network.rx_bytes_per_sec;
                let tx = tele.network.tx_bytes_per_sec;
                let peak = rx.max(tx);
                // Log-scaled throughput meter: 1 KB/s -> ~0.18, 1 MB/s -> ~0.55, 100 MB/s -> ~0.92.
                next_frac = if peak == 0 {
                    0.0
                } else {
                    ((peak as f64).log10() / 8.5).clamp(0.08, 1.0)
                };
                let ip = tele.network.ipv4.as_deref();
                let text = if alt {
                    match ip {
                        Some(addr) if horizontal => addr.to_string(),
                        Some(addr) => format_vertical_ipv4(addr),
                        None => tr(loc, "离线", "Offline").to_string(),
                    }
                } else if horizontal {
                    format!(
                        "↓{} ↑{}",
                        format_compact_rate(rx),
                        format_compact_rate(tx)
                    )
                } else if tx > rx {
                    format!("↑{}", format_compact_rate(tx))
                } else {
                    format!("↓{}", format_compact_rate(rx))
                };
                cell.val_label.set_text(&text);

                let rx_s = format_tooltip_rate(rx);
                let tx_s = format_tooltip_rate(tx);
                let ip_s = ip.unwrap_or_else(|| tr(loc, "未分配", "Unassigned"));
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "NET 下行 {rx_s} · 上行 {tx_s} · IP {ip_s} · 左键切换显示当前 IP · 右键打开 Studio"
                    ),
                    UiLocale::EnUs => format!(
                        "NET Down {rx_s} · Up {tx_s} · IP {ip_s} · Left-click to toggle IP · Right-click for Studio"
                    ),
                };
                cell.btn.set_tooltip_text(Some(&tip));
            } else {
                cell.val_label.set_text(if alt { "--" } else { "↓0B" });
                cell.btn.set_tooltip_text(Some(tr(
                    loc,
                    "NET 监控 · 左键切换显示当前 IP · 右键打开 Studio",
                    "NET Monitor · Left-click to toggle current IP · Right-click for Studio",
                )));
            }
        }
    }

    if (cell.load_fraction.get() - next_frac).abs() > 0.005 || cell.severity.get() != next_sev {
        cell.load_fraction.set(next_frac);
        cell.severity.set(next_sev);
        cell.meter_bar.queue_draw();
    }
}
