//! Unit tests for the modular `niridesk-stage` Instrument Strip telemetry cells.
//!
//! Covers pure cell geometry, semantic palette derivation, non-finite float clamping,
//! Unicode Bidi / control-char sanitization, danger-vs-hover layering, compact mode,
//! and localized offline network display.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::stage::StageRailState;

use super::net_cell::compact_vertical_rate;
use super::palette::{
    hw_cell_span, meter_fill_fraction, net_cell_span, sanitize_radius, sanitize_telem_label,
};
use super::{TelemOut, TelemPalette, choose_compact, emit_telemetry_cells, telem_core_span};
use crate::rail::layout::RailHitTarget;

fn test_palette(mode: ColorMode) -> TelemPalette {
    let theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
    TelemPalette::from_theme(&theme)
}

fn base_state() -> StageRailState {
    StageRailState {
        locale: "zh_CN".to_string(),
        cpu_pct: 40,
        cpu_temp_c: Some(55),
        gpu_pct: 25,
        gpu_temp_c: Some(48),
        mem_pct: 50,
        mem_temp_c: None,
        mem_used_label: Some("12.4G".to_string()),
        net_connected: true,
        net_rx_label: Some("1.2M".to_string()),
        net_tx_label: Some("240K".to_string()),
        net_rx_active: true,
        net_tx_active: false,
        ..StageRailState::default()
    }
}

#[derive(Default)]
struct Sink {
    fills: Vec<crate::rail::layout::RailFillRect>,
    texts: Vec<crate::rail::layout::RailTextDraw>,
    icons: Vec<crate::rail::layout::RailIconDraw>,
    meters: Vec<crate::rail::layout::RailMeterBar>,
    hit_boxes: Vec<crate::rail::layout::RailHitBox>,
}

impl Sink {
    fn as_out(&mut self) -> TelemOut<'_> {
        TelemOut {
            fills: &mut self.fills,
            texts: &mut self.texts,
            icons: &mut self.icons,
            meters: &mut self.meters,
            hit_boxes: &mut self.hit_boxes,
        }
    }
}

#[test]
fn geometry_and_compact_solver_invariants() {
    assert_eq!(hw_cell_span(false, false), 64);
    assert_eq!(hw_cell_span(false, true), 58);
    assert_eq!(hw_cell_span(true, false), 54);
    assert_eq!(net_cell_span(false), 52);
    assert_eq!(net_cell_span(true), 40);
    assert_eq!(telem_core_span(false, false), 3 * 64 + 52 + 6);
    assert_eq!(telem_core_span(false, true), 3 * 58 + 52 + 6);
    assert_eq!(telem_core_span(true, false), 3 * 54 + 40 + 6);
    assert!(choose_compact(200, 250));
    assert!(!choose_compact(250, 250));
}

#[test]
fn sanitize_radius_and_meter_fraction_clamp_non_finite() {
    assert_eq!(sanitize_radius(f32::NAN), 0.0);
    assert_eq!(sanitize_radius(f32::INFINITY), 0.0);
    assert_eq!(sanitize_radius(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_radius(-4.5), 0.0);
    assert_eq!(sanitize_radius(12.0), 12.0);
    assert_eq!(sanitize_radius(256.0), 64.0);

    assert_eq!(meter_fill_fraction(0), 0.0);
    assert_eq!(meter_fill_fraction(50), 0.5);
    assert_eq!(meter_fill_fraction(100), 1.0);
    assert_eq!(meter_fill_fraction(255), 1.0);

    let dark = test_palette(ColorMode::Dark);
    let light = test_palette(ColorMode::Light);
    assert!(dark.telem_hot_chip_f[3] > dark.telem_warn_chip_f[3]);
    assert!(light.telem_hot_chip_f[3] > light.telem_warn_chip_f[3]);
    assert!(dark.hover_f.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
}

#[test]
fn emit_telemetry_sanitizes_bidi_and_control_labels_and_clamps_radius() {
    assert_eq!(
        sanitize_telem_label("  12.4\u{202E}\u{0007}\nG  ", 12),
        "12.4 G"
    );
    assert_eq!(
        sanitize_telem_label("a\r\n\t\u{0085}\u{2028}\u{3000}b", 12),
        "a b"
    );
    assert_eq!(sanitize_telem_label("            12.4G", 12), "12.4G");
    assert_eq!(sanitize_telem_label("hello", 0), "");
    assert_eq!(sanitize_telem_label("\u{2066}\u{2069}\u{200F}\t", 12), "");
    assert_eq!(compact_vertical_rate("12.4\u{202E}M"), "12M");
    assert_eq!(compact_vertical_rate("240K"), "240K");

    let pal = test_palette(ColorMode::Dark);
    let mut state = base_state();
    state.mem_used_label = Some("\u{202E}\u{2066}\u{0007}".to_string());
    state.net_rx_label = Some("\u{202E}\u{2069}".to_string());
    state.net_label = None;
    state.net_tx_label = Some("8.5\u{202E}M\n".to_string());

    let mut sink = Sink::default();
    let end = emit_telemetry_cells(
        sink.as_out(),
        &state,
        &pal,
        false,
        false,
        10,
        0,
        44,
        f32::NAN,
        Some(&RailHitTarget::TelemetryNet),
    );
    assert_eq!(end, 10 + telem_core_span(false, false));
    assert_eq!(sink.hit_boxes.len(), 4);
    assert!(sink.fills.iter().all(|f| f.radius_px == 0.0));

    // Bidi-only mem_used_label collapses cleanly so MEM Row A centers vertically at y=14.
    let mem_pct = sink.texts.iter().find(|t| t.text == "50%");
    assert_eq!(mem_pct.map(|t| t.rect.y), Some(14));

    // Bidi-only rx label falls back to "0K"; tx label is stripped cleanly.
    let rendered: Vec<&str> = sink.texts.iter().map(|t| t.text.as_str()).collect();
    assert!(rendered.contains(&"0K"));
    assert!(rendered.contains(&"8.5M"));
    assert!(
        sink.texts
            .iter()
            .all(|t| !t.text.chars().any(|c| c.is_control()))
    );
}

#[test]
fn danger_backdrop_layers_before_hover_and_compact_drops_horizontal_meters() {
    let pal = test_palette(ColorMode::Dark);
    let mut state = base_state();
    state.cpu_pct = 100;
    state.cpu_temp_c = Some(95);
    state.mem_pct = 40;
    state.mem_temp_c = None;
    state.mem_used_label = None;

    let mut sink = Sink::default();
    emit_telemetry_cells(
        sink.as_out(),
        &state,
        &pal,
        false,
        true,
        0,
        0,
        44,
        8.0,
        Some(&RailHitTarget::TelemetryCpu),
    );

    assert!(sink.meters.is_empty());
    assert!(sink.fills.len() >= 2);
    assert_eq!(sink.fills[0].rgba, pal.telem_hot_chip_f);
    assert_eq!(sink.fills[1].rgba, pal.hover_f);
}

#[test]
fn net_cell_offline_localized_and_activity_colors() {
    let pal = test_palette(ColorMode::Light);
    let mut offline_zh = base_state();
    offline_zh.net_connected = false;
    let mut sink = Sink::default();
    emit_telemetry_cells(sink.as_out(), &offline_zh, &pal, false, false, 0, 0, 44, 6.0, None);
    assert!(sink.texts.iter().any(|t| t.text == "离线"));

    let mut offline_en = offline_zh;
    offline_en.locale = "en_US".to_string();
    let mut sink_en_v = Sink::default();
    emit_telemetry_cells(sink_en_v.as_out(), &offline_en, &pal, true, false, 0, 0, 62, 6.0, None);
    assert!(sink_en_v.texts.iter().any(|t| t.text == "Off"));

    let active = base_state();
    let mut sink_active = Sink::default();
    emit_telemetry_cells(sink_active.as_out(), &active, &pal, false, false, 0, 0, 44, 6.0, None);
    let rx_arrow = sink_active.texts.iter().find(|t| t.text == "↓");
    let tx_arrow = sink_active.texts.iter().find(|t| t.text == "↑");
    assert_eq!(rx_arrow.map(|t| t.color_rgba), Some(pal.accent_u8));
    assert_eq!(tx_arrow.map(|t| t.color_rgba), Some(pal.muted_u8));
}
