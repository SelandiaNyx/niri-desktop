//! `Spatial Rail` End Zone: GTK4 Fallback Instrument Strip (v3) Telemetry Pod.
//!
//! ## What This Module Owns
//! - The grouped `.nd-telemetry-pod` containing `CPU`, `GPU`, `MEM`, and `NET` cells
//!   mirroring `niridesk-stage`'s Instrument Strip layout:
//!   - `CPU`/`GPU`/`MEM`: `16×16` symbolic SVG glyph + right-aligned two-line numeric stack
//!     (`.nd-telemetry-num` + `.nd-telemetry-sub`) + axis-aware Cairo level gauge (`3×22`
//!     vertical on horizontal rails, `24×2` horizontal on vertical rails).
//!   - `NET`: dual-row `↓` / `↑` activity lighting (`>= 64 KiB/s` accent) or offline collapse,
//!     preserving GTK4's unique left-click IPv4 toggle.
//! - Severity and compact formatting delegated strictly to [`niridesk_design::telemetry_policy`]
//!   and isolated under `.nd-telemetry-monitor` / `.sev-warn` / `.sev-hot` CSS classes so
//!   `status_pills.rs` (`.warn`/`.hot`) is never disturbed.
//!
//! ## What This Module Does NOT Own
//! - Hardware/procfs/sysfs sampling (`niridesk-sys`) or 4-edge rail orientation reflow
//!   (`layout_reflow`).
//! - Scroll controllers are intentionally NOT attached here so rail scrolling never disturbs cells.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::telemetry_policy::{
    NET_ACTIVE_BPS, Severity, TelemKind, TempTone, cell_severity, format_compact_gib,
    format_compact_rate, temp_tone, usage_severity,
};
use niridesk_design::{Rgb, tr};
use niridesk_ipc::{DockEdge, StudioTab, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;
use tokio::sync::mpsc::UnboundedSender;

use super::bundled_icons::{TelemGlyph, build_tinted_telem_texture};
use crate::state::UiEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TelemetryPalette {
    pub accent: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub ink: Rgb,
    pub ink_secondary: Rgb,
    pub dark: bool,
}

impl Default for TelemetryPalette {
    fn default() -> Self {
        Self {
            accent: Rgb::hex("#39c5bb"),
            warning: Rgb::hex("#ffd166"),
            error: Rgb::hex("#ff6b8b"),
            ink: Rgb::hex("#e6edf3"),
            ink_secondary: Rgb::hex("#9fb0bf"),
            dark: true,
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
    fn css_class(self) -> &'static str {
        match self {
            Self::Cpu => "kind-cpu",
            Self::Gpu => "kind-gpu",
            Self::Mem => "kind-mem",
            Self::Net => "kind-net",
        }
    }

    fn glyph(self) -> Option<TelemGlyph> {
        match self {
            Self::Cpu => Some(TelemGlyph::Cpu),
            Self::Gpu => Some(TelemGlyph::Gpu),
            Self::Mem => Some(TelemGlyph::Mem),
            Self::Net => None,
        }
    }

    fn telem_kind(self) -> Option<TelemKind> {
        match self {
            Self::Cpu => Some(TelemKind::Cpu),
            Self::Gpu => Some(TelemKind::Gpu),
            Self::Mem => Some(TelemKind::Mem),
            Self::Net => None,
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
    pub glyph: Option<gtk4::Image>,
    pub num_label: gtk4::Label,
    pub sub_label: Option<gtk4::Label>,
    pub arrows: Option<[gtk4::Label; 2]>,
    pub net_rows: Option<[gtk4::Box; 2]>,
    pub gauge: Option<gtk4::DrawingArea>,
    pub gauge_vertical: Rc<Cell<bool>>,
    pub load_fraction: Rc<Cell<f64>>,
    pub severity: Rc<Cell<Severity>>,
    pub net_show_ip: Rc<Cell<bool>>,
}

/// Live 4-cell Instrument Strip telemetry pod and cached snapshot/connectivity state.
pub(super) struct TelemetryPod {
    pub container: gtk4::Box,
    pub cells: [MonitorCell; 4],
    latest_telemetry: Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    net_connected: Rc<Cell<bool>>,
    palette: Rc<Cell<TelemetryPalette>>,
    last_glyph_tint: Cell<Option<Rgb>>,
}

/// Build the 4-cell Instrument Strip pod (`CPU` / `GPU` / `MEM` / `NET`) wired to `ui_tx`.
pub(super) fn build(
    initial_telemetry: Option<SystemTelemetrySnapshot>,
    current_edge: &Rc<Cell<DockEdge>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TelemetryPod {
    let latest_telemetry = Rc::new(RefCell::new(initial_telemetry));
    let net_connected = Rc::new(Cell::new(true));
    let palette = Rc::new(Cell::new(TelemetryPalette::default()));

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    container.add_css_class("nd-telemetry-pod");
    container.set_halign(gtk4::Align::Center);
    container.set_valign(gtk4::Align::Center);

    let cpu_cell = build_monitor_cell(
        MonitorKind::Cpu,
        &latest_telemetry,
        &net_connected,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let gpu_cell = build_monitor_cell(
        MonitorKind::Gpu,
        &latest_telemetry,
        &net_connected,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let mem_cell = build_monitor_cell(
        MonitorKind::Mem,
        &latest_telemetry,
        &net_connected,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );
    let net_cell = build_monitor_cell(
        MonitorKind::Net,
        &latest_telemetry,
        &net_connected,
        &palette,
        current_edge,
        locale,
        ui_tx,
    );

    container.append(&cpu_cell.btn);
    container.append(&gpu_cell.btn);
    container.append(&mem_cell.btn);
    container.append(&net_cell.btn);

    let initial_ink_secondary = palette.get().ink_secondary;
    TelemetryPod {
        container,
        cells: [cpu_cell, gpu_cell, mem_cell, net_cell],
        latest_telemetry,
        net_connected,
        palette,
        last_glyph_tint: Cell::new(Some(initial_ink_secondary)),
    }
}

impl TelemetryPod {
    /// Update Instrument Strip glyph tints and Cairo level-gauge palette from `ResolvedTheme`.
    pub fn sync_palette(
        &self,
        accent: Rgb,
        warning: Rgb,
        error: Rgb,
        ink: Rgb,
        ink_secondary: Rgb,
        dark: bool,
    ) {
        let next = TelemetryPalette {
            accent,
            warning,
            error,
            ink,
            ink_secondary,
            dark,
        };
        let palette_changed = self.palette.replace(next) != next;
        let glyph_tint_changed = self.last_glyph_tint.replace(Some(ink_secondary))
            != Some(ink_secondary);
        if !palette_changed && !glyph_tint_changed {
            return;
        }
        for cell in &self.cells {
            if glyph_tint_changed
                && let (Some(g), Some(img)) = (cell.kind.glyph(), cell.glyph.as_ref())
                && let Some(tex) = build_tinted_telem_texture(g, ink_secondary)
            {
                img.set_paintable(Some(&tex));
            }
            if palette_changed
                && let Some(ref gauge) = cell.gauge
            {
                gauge.queue_draw();
            }
        }
    }

    /// Store the latest telemetry snapshot & network connectivity state and re-render all 4 cells.
    pub fn sync(
        &self,
        telemetry: Option<&SystemTelemetrySnapshot>,
        net_connected: bool,
        horizontal: bool,
        loc: UiLocale,
    ) {
        *self.latest_telemetry.borrow_mut() = telemetry.cloned();
        self.net_connected.set(net_connected);
        self.refresh(horizontal, loc);
    }

    /// Re-render all 4 monitor cells using the cached telemetry snapshot and connectivity state.
    pub fn refresh(&self, horizontal: bool, loc: UiLocale) {
        let tele = self.latest_telemetry.borrow();
        let connected = self.net_connected.get();
        for cell in &self.cells {
            render_monitor_cell(cell, tele.as_ref(), connected, horizontal, loc);
        }
    }
}

fn build_monitor_cell(
    kind: MonitorKind,
    latest_telemetry: &Rc<RefCell<Option<SystemTelemetrySnapshot>>>,
    net_connected: &Rc<Cell<bool>>,
    palette: &Rc<Cell<TelemetryPalette>>,
    current_edge: &Rc<Cell<DockEdge>>,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> MonitorCell {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-telemetry-cell");
    btn.add_css_class("nd-telemetry-monitor");
    btn.add_css_class(kind.css_class());
    btn.set_cursor_from_name(Some("pointer"));

    let initial_horiz = current_edge.get().is_horizontal();
    let orient = if initial_horiz {
        gtk4::Orientation::Horizontal
    } else {
        gtk4::Orientation::Vertical
    };
    let inner_box = gtk4::Box::new(orient, if initial_horiz { 4 } else { 2 });
    inner_box.set_halign(gtk4::Align::Center);
    inner_box.set_valign(gtk4::Align::Center);

    let load_fraction = Rc::new(Cell::new(0.0_f64));
    let severity = Rc::new(Cell::new(Severity::Normal));
    let gauge_vertical = Rc::new(Cell::new(initial_horiz));
    let net_show_ip = Rc::new(Cell::new(false));

    let (glyph, num_label, sub_label, arrows, net_rows, gauge) = if let Some(g) = kind.glyph() {
        let img = gtk4::Image::new();
        img.add_css_class("nd-telemetry-glyph");
        img.set_pixel_size(16);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        if let Some(tex) = build_tinted_telem_texture(g, palette.get().ink_secondary) {
            img.set_paintable(Some(&tex));
        }

        let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        stack.add_css_class("nd-telemetry-stack");
        stack.set_valign(gtk4::Align::Center);
        stack.set_halign(gtk4::Align::Center);

        let num = gtk4::Label::new(Some("--%"));
        num.add_css_class("nd-telemetry-num");
        num.set_width_chars(4);
        num.set_xalign(if initial_horiz { 1.0 } else { 0.5 });

        let sub = gtk4::Label::new(None);
        sub.add_css_class("nd-telemetry-sub");
        sub.set_width_chars(4);
        sub.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        sub.set_visible(false);

        stack.append(&num);
        stack.append(&sub);

        let area = gtk4::DrawingArea::new();
        area.add_css_class("nd-telemetry-gauge");
        if initial_horiz {
            area.set_content_width(3);
            area.set_content_height(22);
        } else {
            area.set_content_width(24);
            area.set_content_height(2);
        }
        area.set_halign(gtk4::Align::Center);
        area.set_valign(gtk4::Align::Center);
        {
            let frac_ref = Rc::clone(&load_fraction);
            let sev_ref = Rc::clone(&severity);
            let pal_ref = Rc::clone(palette);
            let vert_ref = Rc::clone(&gauge_vertical);
            area.set_draw_func(move |_, cr, w, h| {
                let wf = f64::from(w).max(1.0);
                let hf = f64::from(h).max(1.0);
                let r = wf.min(hf) * 0.5;
                let pal = pal_ref.get();
                let frac = frac_ref.get().clamp(0.0, 1.0);

                let trough_alpha = if pal.dark { 0.15 } else { 0.13 };
                cr.set_source_rgba(
                    f64::from(pal.ink.r) / 255.0,
                    f64::from(pal.ink.g) / 255.0,
                    f64::from(pal.ink.b) / 255.0,
                    trough_alpha,
                );
                draw_pill_bar(cr, 0.0, 0.0, wf, hf, r);
                let _ = cr.fill();

                if frac > 0.0 {
                    let c = match sev_ref.get() {
                        Severity::Normal => pal.accent,
                        Severity::Warn => pal.warning,
                        Severity::Hot => pal.error,
                    };
                    cr.set_source_rgba(
                        f64::from(c.r) / 255.0,
                        f64::from(c.g) / 255.0,
                        f64::from(c.b) / 255.0,
                        0.95,
                    );
                    if vert_ref.get() {
                        let fh = (hf * frac).max(2.0).min(hf);
                        draw_pill_bar(cr, 0.0, hf - fh, wf, fh, r);
                    } else {
                        let fw = (wf * frac).max(2.0).min(wf);
                        draw_pill_bar(cr, 0.0, 0.0, fw, hf, r);
                    }
                    let _ = cr.fill();
                }
            });
        }

        inner_box.append(&img);
        inner_box.append(&stack);
        inner_box.append(&area);

        (Some(img), num, Some(sub), None, None, Some(area))
    } else {
        let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        stack.set_valign(gtk4::Align::Center);
        stack.set_halign(gtk4::Align::Center);

        let row0 = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        row0.set_halign(gtk4::Align::Center);
        let arrow_down = gtk4::Label::new(Some("↓"));
        arrow_down.add_css_class("nd-telemetry-arrow");
        let rx_lbl = gtk4::Label::new(Some("0K"));
        rx_lbl.add_css_class("nd-telemetry-num");
        rx_lbl.set_width_chars(5);
        rx_lbl.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        row0.append(&arrow_down);
        row0.append(&rx_lbl);

        let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        row1.set_halign(gtk4::Align::Center);
        let arrow_up = gtk4::Label::new(Some("↑"));
        arrow_up.add_css_class("nd-telemetry-arrow");
        let tx_lbl = gtk4::Label::new(Some("0K"));
        tx_lbl.add_css_class("nd-telemetry-num");
        tx_lbl.set_width_chars(5);
        tx_lbl.set_xalign(if initial_horiz { 1.0 } else { 0.5 });
        row1.append(&arrow_up);
        row1.append(&tx_lbl);

        stack.append(&row0);
        stack.append(&row1);
        inner_box.append(&stack);

        (
            None,
            rx_lbl,
            Some(tx_lbl),
            Some([arrow_down, arrow_up]),
            Some([row0, row1]),
            None,
        )
    };

    btn.set_child(Some(&inner_box));

    let cell = MonitorCell {
        kind,
        btn: btn.clone(),
        inner_box,
        glyph,
        num_label,
        sub_label,
        arrows,
        net_rows,
        gauge,
        gauge_vertical,
        load_fraction,
        severity,
        net_show_ip: Rc::clone(&net_show_ip),
    };

    // Left-click: CPU/GPU/MEM open Studio perf-cockpit (matching Stage input.rs);
    // NET toggles IPv4 display cleanly inside the cell.
    if kind == MonitorKind::Net {
        let cell_c = cell.clone();
        let tele_c = Rc::clone(latest_telemetry);
        let conn_c = Rc::clone(net_connected);
        let edge_c = Rc::clone(current_edge);
        let loc_c = Rc::clone(locale);
        btn.connect_clicked(move |_| {
            cell_c.net_show_ip.set(!cell_c.net_show_ip.get());
            render_monitor_cell(
                &cell_c,
                tele_c.borrow().as_ref(),
                conn_c.get(),
                edge_c.get().is_horizontal(),
                loc_c.get(),
            );
        });
    } else {
        let tx = ui_tx.clone();
        let (target_tab, target_card) = kind.studio_target();
        btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenStudioCard {
                tab: target_tab,
                card_id: target_card.to_string(),
            });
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
    cr.arc(
        x + w - rad,
        y + h - rad,
        rad,
        0.0,
        std::f64::consts::FRAC_PI_2,
    );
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

fn round_temp_c(v: Option<f32>) -> Option<i16> {
    v.filter(|t| t.is_finite() && *t > -40.0 && *t < 150.0)
        .map(|t| t.round() as i16)
}

fn apply_severity_classes(widget: &impl IsA<gtk4::Widget>, sev: Severity) {
    let w = widget.as_ref();
    w.remove_css_class("sev-warn");
    w.remove_css_class("sev-hot");
    match sev {
        Severity::Normal => {}
        Severity::Warn => w.add_css_class("sev-warn"),
        Severity::Hot => w.add_css_class("sev-hot"),
    }
}

fn apply_temp_tone_classes(label: &gtk4::Label, tone: Option<TempTone>) {
    label.remove_css_class("nominal");
    label.remove_css_class("sev-warn");
    label.remove_css_class("sev-hot");
    match tone {
        Some(TempTone::Nominal) => label.add_css_class("nominal"),
        Some(TempTone::Warn) => label.add_css_class("sev-warn"),
        Some(TempTone::Hot) => label.add_css_class("sev-hot"),
        Some(TempTone::Cool) | None => {}
    }
}

fn render_monitor_cell(
    cell: &MonitorCell,
    telemetry: Option<&SystemTelemetrySnapshot>,
    net_connected: bool,
    horizontal: bool,
    loc: UiLocale,
) {
    let mut next_frac = 0.0_f64;
    let mut next_sev = Severity::Normal;

    if let Some(telem_kind) = cell.kind.telem_kind() {
        let (usage_opt, temp_raw_opt, mem_used_opt) = match (cell.kind, telemetry) {
            (MonitorKind::Cpu, Some(t)) => (Some(t.cpu.usage_percent), t.cpu.package_temp_c, None),
            (MonitorKind::Gpu, Some(t)) => match t.primary_gpu() {
                Some(g) => (Some(g.busy_percent), g.pkg_temp_c, None),
                None => (None, None, None),
            },
            (MonitorKind::Mem, Some(t)) => (
                Some(t.memory.usage_percent),
                t.memory_temp_c(),
                Some(t.memory.used_bytes),
            ),
            _ => (None, None, None),
        };

        if let Some(usage_f32) = usage_opt {
            let pct = usage_f32.clamp(0.0, 100.0).round() as u8;
            let temp_c = round_temp_c(temp_raw_opt);
            next_frac = f64::from(pct) / 100.0;
            next_sev = cell_severity(telem_kind, pct, temp_c);

            cell.num_label.set_text(&format!("{pct}%"));
            apply_severity_classes(&cell.num_label, usage_severity(telem_kind, pct));
            apply_severity_classes(&cell.btn, next_sev);

            if let Some(ref sub) = cell.sub_label {
                if let Some(tc) = temp_c {
                    sub.set_text(&format!("{tc}°"));
                    sub.set_visible(true);
                    apply_temp_tone_classes(sub, Some(temp_tone(telem_kind, tc)));
                } else if let Some(used_bytes) = mem_used_opt {
                    sub.set_text(&format_compact_gib(used_bytes));
                    sub.set_visible(true);
                    apply_temp_tone_classes(sub, None);
                } else {
                    sub.set_visible(false);
                    apply_temp_tone_classes(sub, None);
                }
            }
        } else {
            cell.num_label.set_text("--%");
            apply_severity_classes(&cell.num_label, Severity::Normal);
            apply_severity_classes(&cell.btn, Severity::Normal);
            if let Some(ref sub) = cell.sub_label {
                sub.set_visible(false);
                apply_temp_tone_classes(sub, None);
            }
        }

        let tip = match (cell.kind, telemetry) {
            (MonitorKind::Cpu, Some(t)) => {
                let pct = t.cpu.usage_percent.clamp(0.0, 100.0);
                let temp = match t.cpu.package_temp_c {
                    Some(c) => format!(" · {c:.0}°C"),
                    None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                };
                match loc {
                    UiLocale::ZhCn => format!("处理器占用 {pct:.0}%{temp} · 点击打开性能面板"),
                    UiLocale::EnUs => format!("CPU {pct:.0}%{temp} · Click for Studio"),
                }
            }
            (MonitorKind::Cpu, None) => tr(
                loc,
                "处理器监控 · 点击打开性能面板",
                "CPU Monitor · Click for Studio",
            )
            .to_string(),
            (MonitorKind::Gpu, Some(t)) => {
                if let Some(g) = t.primary_gpu() {
                    let pct = g.busy_percent.clamp(0.0, 100.0);
                    let temp = match g.pkg_temp_c {
                        Some(c) => format!(" · {c:.0}°C"),
                        None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                    };
                    match loc {
                        UiLocale::ZhCn => format!("显卡占用 {pct:.0}%{temp} · 点击打开性能面板"),
                        UiLocale::EnUs => format!("GPU {pct:.0}%{temp} · Click for Studio"),
                    }
                } else {
                    tr(
                        loc,
                        "显卡监控 · 点击打开性能面板",
                        "GPU Monitor · Click for Studio",
                    )
                    .to_string()
                }
            }
            (MonitorKind::Gpu, None) => tr(
                loc,
                "显卡监控 · 点击打开性能面板",
                "GPU Monitor · Click for Studio",
            )
            .to_string(),
            (MonitorKind::Mem, Some(t)) => {
                let pct = t.memory.usage_percent.clamp(0.0, 100.0);
                let used = t.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total = t.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let temp = match t.memory_temp_c() {
                    Some(c) => format!(" · {c:.0}°C"),
                    None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                };
                match loc {
                    UiLocale::ZhCn => {
                        format!(
                            "内存 {pct:.0}% ({used:.1}GiB / {total:.1}GiB){temp} · 点击打开性能面板"
                        )
                    }
                    UiLocale::EnUs => {
                        format!(
                            "Memory {pct:.0}% ({used:.1} GiB / {total:.1} GiB){temp} · Click for Studio"
                        )
                    }
                }
            }
            (MonitorKind::Mem, None) => tr(
                loc,
                "内存监控 · 点击打开性能面板",
                "Memory Monitor · Click for Studio",
            )
            .to_string(),
            _ => String::new(),
        };
        cell.btn.set_tooltip_text(Some(&tip));
    } else {
        // NET cell
        apply_severity_classes(&cell.btn, Severity::Normal);
        let default_xalign = if horizontal { 1.0 } else { 0.5 };
        if !net_connected {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(false);
                arrows[0].remove_css_class("active");
                arrows[1].remove_css_class("active");
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(false);
            }
            cell.num_label.set_text(tr(loc, "离线", "Offline"));
            cell.num_label.add_css_class("idle");
            cell.num_label.set_xalign(0.5);
        } else if cell.net_show_ip.get() {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(false);
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(false);
            }
            let ip_txt = telemetry
                .and_then(|t| t.network.ipv4.as_deref())
                .map(|addr| {
                    if horizontal {
                        addr.to_string()
                    } else {
                        format_vertical_ipv4(addr)
                    }
                })
                .unwrap_or_else(|| tr(loc, "未分配", "N/A").to_string());
            cell.num_label.set_text(&ip_txt);
            cell.num_label.remove_css_class("idle");
            cell.num_label.set_xalign(0.5);
        } else {
            if let Some(ref arrows) = cell.arrows {
                arrows[0].set_visible(true);
            }
            if let Some(ref rows) = cell.net_rows {
                rows[1].set_visible(true);
            }
            let (rx, tx) = telemetry.map_or((0, 0), |t| {
                (t.network.rx_bytes_per_sec, t.network.tx_bytes_per_sec)
            });
            let rx_active = rx >= NET_ACTIVE_BPS;
            let tx_active = tx >= NET_ACTIVE_BPS;

            cell.num_label.set_text(&format_compact_rate(rx));
            cell.num_label.set_xalign(default_xalign);
            if rx_active {
                cell.num_label.remove_css_class("idle");
            } else {
                cell.num_label.add_css_class("idle");
            }

            if let Some(ref sub) = cell.sub_label {
                sub.set_text(&format_compact_rate(tx));
                sub.set_xalign(default_xalign);
                if tx_active {
                    sub.remove_css_class("idle");
                } else {
                    sub.add_css_class("idle");
                }
            }

            if let Some(ref arrows) = cell.arrows {
                if rx_active {
                    arrows[0].add_css_class("active");
                } else {
                    arrows[0].remove_css_class("active");
                }
                if tx_active {
                    arrows[1].add_css_class("active");
                } else {
                    arrows[1].remove_css_class("active");
                }
            }
        }

        if let Some(tele) = telemetry {
            let rx_s = format_tooltip_rate(tele.network.rx_bytes_per_sec);
            let tx_s = format_tooltip_rate(tele.network.tx_bytes_per_sec);
            let ip_s = tele
                .network
                .ipv4
                .as_deref()
                .unwrap_or_else(|| tr(loc, "未分配", "Unassigned"));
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
            cell.btn.set_tooltip_text(Some(tr(
                loc,
                "NET 监控 · 左键切换显示当前 IP · 右键打开 Studio",
                "NET Monitor · Left-click to toggle current IP · Right-click for Studio",
            )));
        }
    }

    if let Some(ref gauge) = cell.gauge
        && ((cell.load_fraction.get() - next_frac).abs() > 0.005 || cell.severity.get() != next_sev)
    {
        cell.load_fraction.set(next_frac);
        cell.severity.set(next_sev);
        gauge.queue_draw();
    }
}
