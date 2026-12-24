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
//! - Submodules:
//!   - `cell_build`: widget construction, weak-ref `NET` click toggle, and NaN-safe Cairo gauge.
//!   - `render`: pure tooltip/rate/IPv4/temp sanitizers and live cell updates.
//!   - `tests`: offline pure-Rust unit tests covering `NaN`/bogus-temp/Bidi sanitization.
//! - Severity and compact formatting delegated strictly to [`niridesk_design::telemetry_policy`]
//!   and isolated under `.nd-telemetry-monitor` / `.sev-warn` / `.sev-hot` CSS classes so
//!   `status_pills/` (`.warn`/`.hot`) is never disturbed.
//!
//! ## What This Module Does NOT Own
//! - Hardware/procfs/sysfs sampling (`niridesk-sys`) or 4-edge rail orientation reflow
//!   (`layout_reflow`).
//! - Scroll controllers are intentionally NOT attached here so rail scrolling never disturbs cells.

mod cell_build;
mod render;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::Rgb;
use niridesk_design::telemetry_policy::{Severity, TelemKind};
use niridesk_ipc::{DockEdge, StudioTab, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;
use tokio::sync::mpsc::UnboundedSender;

use super::bundled_icons::{TelemGlyph, build_tinted_telem_texture};
use cell_build::{TelemetryCellShared, build_monitor_cell};
use render::render_monitor_cell;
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
    pub(super) fn css_class(self) -> &'static str {
        match self {
            Self::Cpu => "kind-cpu",
            Self::Gpu => "kind-gpu",
            Self::Mem => "kind-mem",
            Self::Net => "kind-net",
        }
    }

    pub(super) fn glyph(self) -> Option<TelemGlyph> {
        match self {
            Self::Cpu => Some(TelemGlyph::Cpu),
            Self::Gpu => Some(TelemGlyph::Gpu),
            Self::Mem => Some(TelemGlyph::Mem),
            Self::Net => None,
        }
    }

    pub(super) fn telem_kind(self) -> Option<TelemKind> {
        match self {
            Self::Cpu => Some(TelemKind::Cpu),
            Self::Gpu => Some(TelemKind::Gpu),
            Self::Mem => Some(TelemKind::Mem),
            Self::Net => None,
        }
    }

    pub(super) fn studio_target(self) -> (StudioTab, &'static str) {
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

/// Weak GTK handle mirror of [`MonitorCell`] breaking the `NET` button clicked-closure cycle.
pub(super) struct WeakMonitorCell {
    kind: MonitorKind,
    btn: glib::WeakRef<gtk4::Button>,
    inner_box: glib::WeakRef<gtk4::Box>,
    glyph: Option<glib::WeakRef<gtk4::Image>>,
    num_label: glib::WeakRef<gtk4::Label>,
    sub_label: Option<glib::WeakRef<gtk4::Label>>,
    arrows: Option<[glib::WeakRef<gtk4::Label>; 2]>,
    net_rows: Option<[glib::WeakRef<gtk4::Box>; 2]>,
    gauge: Option<glib::WeakRef<gtk4::DrawingArea>>,
    gauge_vertical: Rc<Cell<bool>>,
    load_fraction: Rc<Cell<f64>>,
    severity: Rc<Cell<Severity>>,
    net_show_ip: Rc<Cell<bool>>,
}

impl MonitorCell {
    pub(super) fn downgrade(&self) -> WeakMonitorCell {
        WeakMonitorCell {
            kind: self.kind,
            btn: self.btn.downgrade(),
            inner_box: self.inner_box.downgrade(),
            glyph: self.glyph.as_ref().map(ObjectExt::downgrade),
            num_label: self.num_label.downgrade(),
            sub_label: self.sub_label.as_ref().map(ObjectExt::downgrade),
            arrows: self
                .arrows
                .as_ref()
                .map(|[a, b]| [a.downgrade(), b.downgrade()]),
            net_rows: self
                .net_rows
                .as_ref()
                .map(|[a, b]| [a.downgrade(), b.downgrade()]),
            gauge: self.gauge.as_ref().map(ObjectExt::downgrade),
            gauge_vertical: Rc::clone(&self.gauge_vertical),
            load_fraction: Rc::clone(&self.load_fraction),
            severity: Rc::clone(&self.severity),
            net_show_ip: Rc::clone(&self.net_show_ip),
        }
    }
}

impl WeakMonitorCell {
    pub(super) fn upgrade(&self) -> Option<MonitorCell> {
        let btn = self.btn.upgrade()?;
        let inner_box = self.inner_box.upgrade()?;
        let num_label = self.num_label.upgrade()?;
        let glyph = match &self.glyph {
            Some(w) => Some(w.upgrade()?),
            None => None,
        };
        let sub_label = match &self.sub_label {
            Some(w) => Some(w.upgrade()?),
            None => None,
        };
        let arrows = match &self.arrows {
            Some([a, b]) => Some([a.upgrade()?, b.upgrade()?]),
            None => None,
        };
        let net_rows = match &self.net_rows {
            Some([a, b]) => Some([a.upgrade()?, b.upgrade()?]),
            None => None,
        };
        let gauge = match &self.gauge {
            Some(w) => Some(w.upgrade()?),
            None => None,
        };
        Some(MonitorCell {
            kind: self.kind,
            btn,
            inner_box,
            glyph,
            num_label,
            sub_label,
            arrows,
            net_rows,
            gauge,
            gauge_vertical: Rc::clone(&self.gauge_vertical),
            load_fraction: Rc::clone(&self.load_fraction),
            severity: Rc::clone(&self.severity),
            net_show_ip: Rc::clone(&self.net_show_ip),
        })
    }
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

    let shared = TelemetryCellShared {
        latest_telemetry: &latest_telemetry,
        net_connected: &net_connected,
        palette: &palette,
        current_edge,
        locale,
        ui_tx,
    };
    let cpu_cell = build_monitor_cell(MonitorKind::Cpu, &shared);
    let gpu_cell = build_monitor_cell(MonitorKind::Gpu, &shared);
    let mem_cell = build_monitor_cell(MonitorKind::Mem, &shared);
    let net_cell = build_monitor_cell(MonitorKind::Net, &shared);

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
        let glyph_tint_changed =
            self.last_glyph_tint.replace(Some(ink_secondary)) != Some(ink_secondary);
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
