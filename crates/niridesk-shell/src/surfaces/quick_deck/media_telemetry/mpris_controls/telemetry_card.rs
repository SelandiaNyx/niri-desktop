//! Live hardware telemetry card builder and on-demand Cairo sparkline waveform helpers.
//!
//! ## What This Module Owns
//! - [`TelemetryCardParts`] and [`build_telemetry_card`] for the CPU/GPU/RAM telemetry grid and
//!   on-demand Cairo `DrawingArea` waveforms.
//! - [`build_waveform_area`] binding each canvas cleanly to its ring buffer and `WaveformPalette`.
//!
//! ## What This Module Does NOT Own
//! - MPRIS media player controls (`builders.rs`), lifecycle timers (`lifecycle.rs`), or live
//!   telemetry snapshot rendering (`telemetry_and_sync.rs`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::build_studio_jump_button;
use super::super::telemetry_and_sync::build_telemetry_row;
use super::super::waveform::{MAX_WAVEFORM_SAMPLES, WaveformPalette, draw_compact_waveform};
use crate::state::{ShellModel, UiEvent};

/// Built GTK widgets and ring-buffer state for the live hardware telemetry card.
pub(super) struct TelemetryCardParts {
    pub card: gtk4::Box,
    pub hdr: gtk4::Label,
    pub studio_btn: gtk4::Button,
    pub cpu_key: gtk4::Label,
    pub cpu_val: gtk4::Label,
    pub cpu_wave: gtk4::DrawingArea,
    pub gpu_key: gtk4::Label,
    pub gpu_val: gtk4::Label,
    pub gpu_wave: gtk4::DrawingArea,
    pub mem_key: gtk4::Label,
    pub mem_val: gtk4::Label,
    pub cpu_history: Rc<RefCell<VecDeque<f32>>>,
    pub gpu_history: Rc<RefCell<VecDeque<f32>>>,
    pub palette: Rc<Cell<WaveformPalette>>,
}

fn build_waveform_area(
    history: &Rc<RefCell<VecDeque<f32>>>,
    palette: &Rc<Cell<WaveformPalette>>,
    is_gpu: bool,
) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::builder()
        .content_height(28)
        .hexpand(true)
        .build();
    let hist = Rc::clone(history);
    let pal = Rc::clone(palette);
    area.set_draw_func(move |_, cr, w, h| {
        let p = pal.get();
        let stroke = if is_gpu { p.gpu_stroke } else { p.cpu_stroke };
        draw_compact_waveform(
            cr,
            f64::from(w),
            f64::from(h),
            &hist.borrow(),
            stroke,
            p.sunken,
            p.grid,
        );
    });
    area
}

/// Build the live hardware telemetry card with on-demand CPU & GPU Cairo sparkline waveforms.
pub(super) fn build_telemetry_card(
    model: &ShellModel,
    loc: UiLocale,
    jump_icon: &str,
    ui_tx: &UnboundedSender<UiEvent>,
) -> TelemetryCardParts {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-preview-pane");

    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hdr = gtk4::Label::new(Some(tr(loc, "硬件实时遥测", "Hardware Telemetry")));
    hdr.add_css_class("nd-overline");
    hdr.set_halign(gtk4::Align::Start);
    hdr.set_hexpand(true);

    let studio_btn = build_studio_jump_button(
        jump_icon,
        StudioTab::PerformanceGaming,
        "perf-cockpit",
        ui_tx,
    );
    hdr_row.append(&hdr);
    hdr_row.append(&studio_btn);
    card.append(&hdr_row);

    let cpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
    let gpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
    let palette = Rc::new(Cell::new(WaveformPalette::from_model(model)));

    let cpu_wave = build_waveform_area(&cpu_history, &palette, false);
    let gpu_wave = build_waveform_area(&gpu_history, &palette, true);

    let grid = gtk4::Grid::new();
    grid.set_column_spacing(8);
    grid.set_row_spacing(3);

    let (cpu_key, cpu_val) = build_telemetry_row("CPU");
    let (gpu_key, gpu_val) = build_telemetry_row("GPU");
    let (mem_key, mem_val) = build_telemetry_row(tr(loc, "内存", "RAM"));

    grid.attach(&cpu_key, 0, 0, 1, 1);
    grid.attach(&cpu_val, 1, 0, 1, 1);
    grid.attach(&cpu_wave, 0, 1, 2, 1);
    grid.attach(&gpu_key, 0, 2, 1, 1);
    grid.attach(&gpu_val, 1, 2, 1, 1);
    grid.attach(&gpu_wave, 0, 3, 2, 1);
    grid.attach(&mem_key, 0, 4, 1, 1);
    grid.attach(&mem_val, 1, 4, 1, 1);

    card.append(&grid);

    TelemetryCardParts {
        card,
        hdr,
        studio_btn,
        cpu_key,
        cpu_val,
        cpu_wave,
        gpu_key,
        gpu_val,
        gpu_wave,
        mem_key,
        mem_val,
        cpu_history,
        gpu_history,
        palette,
    }
}
