//! Unit tests for the modular `niridesk-stage` Instrument Strip telemetry cells.
//!
//! Covers pure cell geometry, semantic palette derivation, non-finite float clamping,
//! canonical 17 Unicode Bidi / 65 control-char / Unicode whitespace sanitization,
//! danger-vs-hover layering, thermal severity mapping, compact/vertical modes,
//! icon-vs-fallback slots, and localized offline network display.

use niridesk_design::telemetry_policy::{TelemKind, TempTone, temp_tone};
use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_protocol::stage::StageRailState;

use super::net_cell::compact_vertical_rate;
use super::palette::{
    TELEM_GAP, hw_cell_span, meter_fill_fraction, net_cell_span, sanitize_radius,
    sanitize_telem_label, temp_color_u8,
};
use super::{TelemOut, TelemPalette, choose_compact, emit_telemetry_cells, telem_core_span};
use crate::rail::layout::RailHitTarget;

/// Canonical 17 Unicode Bidi / zero-width / BOM format code points stripped by `sanitize_telem_label`.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode `is_whitespace()` scalars (standard 19 code points; the other 6 are control).
const NON_CONTROL_UNICODE_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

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
    assert_eq!(TELEM_GAP, 2);
    assert_eq!(hw_cell_span(false, false), 64);
    assert_eq!(hw_cell_span(false, true), 58);
    assert_eq!(hw_cell_span(true, false), 54);
    assert_eq!(hw_cell_span(true, true), 54);
    assert_eq!(net_cell_span(false), 52);
    assert_eq!(net_cell_span(true), 40);
    assert_eq!(telem_core_span(false, false), 3 * 64 + 52 + 6);
    assert_eq!(telem_core_span(false, true), 3 * 58 + 52 + 6);
    assert_eq!(telem_core_span(true, false), 3 * 54 + 40 + 6);
    assert_eq!(telem_core_span(true, true), 3 * 54 + 40 + 6);

    assert!(choose_compact(200, 250));
    assert!(choose_compact(249, 250));
    assert!(!choose_compact(250, 250));
    assert!(!choose_compact(251, 250));
    assert!(choose_compact(i32::MIN, 0));
    assert!(!choose_compact(i32::MAX, i32::MAX));
}

#[test]
fn sanitize_radius_and_meter_fraction_clamp_non_finite() {
    for non_finite in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(sanitize_radius(non_finite), 0.0);
    }
    assert_eq!(sanitize_radius(-0.0), 0.0);
    assert_eq!(sanitize_radius(-4.5), 0.0);
    assert_eq!(sanitize_radius(f32::MIN), 0.0);
    assert_eq!(sanitize_radius(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_radius(12.0), 12.0);
    assert_eq!(sanitize_radius(64.0), 64.0);
    assert_eq!(sanitize_radius(64.001), 64.0);
    assert_eq!(sanitize_radius(256.0), 64.0);
    assert_eq!(sanitize_radius(f32::MAX), 64.0);

    assert_eq!(meter_fill_fraction(0), 0.0);
    assert_eq!(meter_fill_fraction(50), 0.5);
    assert_eq!(meter_fill_fraction(100), 1.0);
    assert_eq!(meter_fill_fraction(101), 1.0);
    assert_eq!(meter_fill_fraction(u8::MAX), 1.0);

    let dark = test_palette(ColorMode::Dark);
    let light = test_palette(ColorMode::Light);
    assert!(dark.telem_hot_chip_f[3] > dark.telem_warn_chip_f[3]);
    assert!(light.telem_hot_chip_f[3] > light.telem_warn_chip_f[3]);
    for pal in [&dark, &light] {
        for color in [
            pal.accent_f,
            pal.warn_f,
            pal.err_f,
            pal.trough_f,
            pal.hover_f,
            pal.telem_warn_chip_f,
            pal.telem_hot_chip_f,
        ] {
            assert!(color.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
        }
    }
}

#[test]
fn sanitize_telem_label_covers_all_17_bidi_65_controls_and_unicode_ws() {
    // All 17 canonical Bidi/invisible format characters stripped individually and combined.
    for ch in CANONICAL_17_BIDI {
        let wrapped = format!("A{ch}B");
        assert_eq!(sanitize_telem_label(&wrapped, 12), "AB", "failed on U+{:04X}", ch as u32);
        assert_eq!(sanitize_telem_label(&ch.to_string(), 12), "");
    }
    let all_17: String = CANONICAL_17_BIDI.into_iter().collect();
    assert_eq!(sanitize_telem_label(&all_17, 64), "");

    // All 65 ASCII C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control chars.
    let mut ctrl_count = 0_usize;
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        assert!(ch.is_control());
        ctrl_count += 1;
        let wrapped = format!("X{ch}Y");
        if ch.is_whitespace() {
            // `\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}` fold to a single space before stripping.
            assert_eq!(
                sanitize_telem_label(&wrapped, 12),
                "X Y",
                "whitespace control U+{code:04X}"
            );
        } else {
            assert_eq!(
                sanitize_telem_label(&wrapped, 12),
                "XY",
                "non-ws control U+{code:04X}"
            );
        }
    }
    assert_eq!(ctrl_count, 65);

    // All 19 non-control Unicode whitespace chars fold to single ASCII space and trim at ends.
    for ws in NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control());
        let input = format!("{ws}{ws}12{ws}{ws}G{ws}");
        assert_eq!(
            sanitize_telem_label(&input, 12),
            "12 G",
            "unicode ws U+{:04X}",
            ws as u32
        );
    }

    // Length cap edge cases: leading spaces do not eat budget, trailing space trimmed.
    assert_eq!(sanitize_telem_label("            12.4G", 12), "12.4G");
    assert_eq!(sanitize_telem_label("hello", 0), "");
    assert_eq!(sanitize_telem_label("a   b", 2), "a");
    assert_eq!(sanitize_telem_label("a   b", 3), "a b");
    assert_eq!(sanitize_telem_label("你好世界", 2), "你好");
    assert_eq!(sanitize_telem_label("  12.4\u{202E}\u{0007}\nG  ", 12), "12.4 G");
    assert_eq!(sanitize_telem_label("a\r\n\t\u{0085}\u{2028}\u{3000}b", 12), "a b");
}

#[test]
fn compact_vertical_rate_boundaries_and_sanitization() {
    assert_eq!(compact_vertical_rate("12.4\u{202E}M"), "12M");
    assert_eq!(compact_vertical_rate("240K"), "240K");
    assert_eq!(compact_vertical_rate("0K"), "0K");
    assert_eq!(compact_vertical_rate("9.99G"), "9G");
    assert_eq!(compact_vertical_rate("100.5M"), "100M");
    assert_eq!(compact_vertical_rate("123456K"), "1234");
    assert_eq!(compact_vertical_rate("a.b"), "a.b");
    assert_eq!(compact_vertical_rate("\u{202E}\u{2066}\x07"), "");
    // NOTE: In `net_cell.rs`, `compact_vertical_rate` takes `clean.chars().last()` as `unit`
    // whenever `'.'` is present and len > 4, even when there is no unit suffix (e.g. `"12.345"`
    // becomes `"125"`), and `"1234.5M"` becomes `"1234M"` (5 chars, exceeding its `<= 4` doc comment).
    assert_eq!(compact_vertical_rate("12.345"), "125");
    assert_eq!(compact_vertical_rate("1234.5M"), "1234M");
}

#[test]
fn temp_color_u8_maps_all_four_tones_across_kinds() {
    let pal = test_palette(ColorMode::Dark);
    for kind in [TelemKind::Cpu, TelemKind::Gpu, TelemKind::Mem] {
        for temp in [i16::MIN, -10, 0, 35, 55, 70, 85, 95, 110, i16::MAX] {
            let expected = match temp_tone(kind, temp) {
                TempTone::Cool => pal.muted_u8,
                TempTone::Nominal => pal.ink2_u8,
                TempTone::Warn => pal.warn_u8,
                TempTone::Hot => pal.err_u8,
            };
            assert_eq!(
                temp_color_u8(kind, temp, &pal),
                expected,
                "mismatch for {kind:?} at {temp}°C"
            );
        }
    }
}

#[test]
fn emit_telemetry_sanitizes_bidi_and_control_labels_and_clamps_radius() {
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

    // Verify contiguous cell hit-box progression separated strictly by TELEM_GAP (2px).
    assert_eq!(sink.hit_boxes[0].target, RailHitTarget::TelemetryCpu);
    assert_eq!(sink.hit_boxes[1].target, RailHitTarget::TelemetryGpu);
    assert_eq!(sink.hit_boxes[2].target, RailHitTarget::TelemetryMem);
    assert_eq!(sink.hit_boxes[3].target, RailHitTarget::TelemetryNet);
    for pair in sink.hit_boxes.windows(2) {
        assert_eq!(pair[0].rect.x + pair[0].rect.width + TELEM_GAP, pair[1].rect.x);
    }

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
fn color_equals_danger_and_gauge_length_equals_load_invariant() {
    let pal = test_palette(ColorMode::Dark);
    let mut state = base_state();
    state.cpu_pct = 100;
    state.cpu_temp_c = Some(40); // cool temp: no danger backdrop, ink text, accent gauge
    state.gpu_pct = 15;
    state.gpu_temp_c = Some(40);
    state.mem_pct = 50;
    state.mem_temp_c = None;

    let mut sink = Sink::default();
    emit_telemetry_cells(sink.as_out(), &state, &pal, false, false, 0, 0, 44, 6.0, None);

    assert!(sink.fills.is_empty(), "cool 100% CPU must not draw a danger backdrop");
    let cpu_pct_text = sink.texts.iter().find(|t| t.text == "100%").unwrap();
    assert_eq!(cpu_pct_text.color_rgba, pal.ink_u8);
    assert_eq!(sink.meters.len(), 3);
    assert_eq!(sink.meters[0].fill_fraction, 1.0);
    assert_eq!(sink.meters[0].fill_rgba, pal.accent_f);
}

#[test]
fn vertical_mode_emits_horizontal_meters_fallback_tags_and_clamps_narrow_rail() {
    let pal = test_palette(ColorMode::Dark);
    let mut state = base_state();
    state.cpu_temp_c = None;
    state.gpu_temp_c = Some(-5);
    state.mem_used_label = Some("16.2G".to_string());
    state.net_rx_label = Some("12.4M".to_string());
    state.net_tx_label = Some("9.8G".to_string());

    let mut sink = Sink::default();
    let end = emit_telemetry_cells(
        sink.as_out(),
        &state,
        &pal,
        true,
        false,
        20,
        0,
        52,
        6.0,
        Some(&RailHitTarget::TelemetryMem),
    );
    assert_eq!(end, 20 + telem_core_span(true, false));
    assert_eq!(sink.meters.len(), 3);
    assert!(sink.texts.iter().any(|t| t.text == "CPU"));
    assert!(sink.texts.iter().any(|t| t.text == "GPU"));
    assert!(sink.texts.iter().any(|t| t.text == "MEM"));
    assert!(sink.texts.iter().any(|t| t.text == "-5°"));
    assert!(sink.texts.iter().any(|t| t.text == "12M"));
    assert!(sink.texts.iter().any(|t| t.text == "9.8G"));
    assert_eq!(sink.fills.len(), 1);
    assert_eq!(sink.fills[0].rgba, pal.hover_f);
    assert_eq!(sink.hit_boxes[0].rect.y, 20);
    for pair in sink.hit_boxes.windows(2) {
        assert_eq!(pair[0].rect.y + pair[0].rect.height + TELEM_GAP, pair[1].rect.y);
    }

    // Extreme narrow rail clamps hit-box cell width to >= 1 instead of negative.
    let mut narrow = Sink::default();
    emit_telemetry_cells(narrow.as_out(), &state, &pal, true, false, 0, 0, 4, 6.0, None);
    assert!(narrow.hit_boxes.iter().all(|hb| hb.rect.width >= 1));
}

#[test]
fn net_cell_offline_localized_fallback_and_activity_colors() {
    let pal = test_palette(ColorMode::Light);
    let mut offline_zh = base_state();
    offline_zh.net_connected = false;
    let mut sink = Sink::default();
    emit_telemetry_cells(sink.as_out(), &offline_zh, &pal, false, false, 0, 0, 44, 6.0, None);
    assert!(sink.texts.iter().any(|t| t.text == "离线"));

    let mut offline_en_h = offline_zh.clone();
    offline_en_h.locale = "en_US".to_string();
    let mut sink_en_h = Sink::default();
    emit_telemetry_cells(sink_en_h.as_out(), &offline_en_h, &pal, false, false, 0, 0, 44, 6.0, None);
    assert!(sink_en_h.texts.iter().any(|t| t.text == "Offline"));

    let mut sink_en_v = Sink::default();
    emit_telemetry_cells(sink_en_v.as_out(), &offline_en_h, &pal, true, false, 0, 0, 62, 6.0, None);
    assert!(sink_en_v.texts.iter().any(|t| t.text == "Off"));

    // Unknown locale gracefully defaults to Chinese offline label.
    let mut offline_other = offline_zh;
    offline_other.locale = "fr_FR".to_string();
    let mut sink_other = Sink::default();
    emit_telemetry_cells(sink_other.as_out(), &offline_other, &pal, true, false, 0, 0, 62, 6.0, None);
    assert!(sink_other.texts.iter().any(|t| t.text == "离线"));

    // `net_rx_label = None` falls back to `net_label`.
    let mut fallback = base_state();
    fallback.net_rx_label = None;
    fallback.net_label = Some("3.4M".to_string());
    fallback.net_rx_active = false;
    fallback.net_tx_active = true;
    let mut sink_fb = Sink::default();
    emit_telemetry_cells(sink_fb.as_out(), &fallback, &pal, false, false, 0, 0, 44, 6.0, None);
    assert!(sink_fb.texts.iter().any(|t| t.text == "3.4M"));
    let rx_arrow = sink_fb.texts.iter().find(|t| t.text == "↓");
    let tx_arrow = sink_fb.texts.iter().find(|t| t.text == "↑");
    assert_eq!(rx_arrow.map(|t| t.color_rgba), Some(pal.muted_u8));
    assert_eq!(tx_arrow.map(|t| t.color_rgba), Some(pal.accent_u8));

    // Active rx, inactive tx check.
    let active = base_state();
    let mut sink_active = Sink::default();
    emit_telemetry_cells(sink_active.as_out(), &active, &pal, false, false, 0, 0, 44, 6.0, None);
    let rx_arrow = sink_active.texts.iter().find(|t| t.text == "↓");
    let tx_arrow = sink_active.texts.iter().find(|t| t.text == "↑");
    assert_eq!(rx_arrow.map(|t| t.color_rgba), Some(pal.accent_u8));
    assert_eq!(tx_arrow.map(|t| t.color_rgba), Some(pal.muted_u8));
}

#[test]
fn sanitize_telem_label_handles_astral_unicode_and_bidi_space_folding() {
    // Bidi between spaces must not prevent consecutive whitespace collapsing.
    assert_eq!(sanitize_telem_label("  12  \u{202E}  G  ", 12), "12 G");
    assert_eq!(sanitize_telem_label("1\u{200B} \u{2066} \u{FEFF}2", 12), "1 2");
    // Astral scalars (4-byte UTF-8) count as single chars under `max_chars`.
    assert_eq!(sanitize_telem_label("🦀🚀🔥", 2), "🦀🚀");
    assert_eq!(sanitize_telem_label("🦀\u{202E}🚀", 2), "🦀🚀");
    // Combining marks are preserved cleanly as non-control, non-Bidi scalars.
    assert_eq!(sanitize_telem_label("e\u{0301} ok", 12), "e\u{0301} ok");
    // Truncating right after a space trims the trailing space cleanly.
    assert_eq!(sanitize_telem_label("ab cd", 3), "ab");
    assert_eq!(sanitize_telem_label("", 12), "");
}

#[test]
fn compact_vertical_rate_handles_empty_whitespace_and_dot_edges() {
    assert_eq!(compact_vertical_rate(""), "");
    assert_eq!(compact_vertical_rate("   \t\n\u{3000}"), "");
    assert_eq!(compact_vertical_rate("1234"), "1234");
    assert_eq!(compact_vertical_rate("9.9M"), "9.9M");
    assert_eq!(compact_vertical_rate("12.3"), "12.3");
    assert_eq!(compact_vertical_rate("1.2.3M"), "1M");
    assert_eq!(compact_vertical_rate("1234."), "1234.");
}

#[test]
fn emit_telemetry_cells_clamps_overflow_pct_mem_hot_and_negative_origin() {
    let pal = test_palette(ColorMode::Dark);
    let mut state = base_state();
    state.cpu_pct = u8::MAX;
    state.cpu_temp_c = Some(0);
    state.gpu_pct = 0;
    state.gpu_temp_c = None;
    state.mem_pct = 180;
    state.mem_temp_c = Some(95);
    state.mem_used_label = None;

    let mut sink = Sink::default();
    let end = emit_telemetry_cells(
        sink.as_out(),
        &state,
        &pal,
        false,
        false,
        -10,
        -20,
        44,
        128.0,
        None,
    );
    assert_eq!(end, -10 + telem_core_span(false, false));
    assert_eq!(sink.hit_boxes.len(), 4);
    assert_eq!(sink.hit_boxes[0].rect.x, -10);
    // Horizontal cells are centered on the cross axis (y = cross_origin + (44 - 34) / 2).
    assert_eq!(sink.hit_boxes[0].rect.y, -15);
    for pair in sink.hit_boxes.windows(2) {
        assert_eq!(pair[0].rect.x + pair[0].rect.width + TELEM_GAP, pair[1].rect.x);
    }

    // Meter fill fractions clamp to [0.0, 1.0] even on overflow u8 percentages.
    assert_eq!(sink.meters.len(), 3);
    assert_eq!(sink.meters[0].fill_fraction, 1.0);
    assert_eq!(sink.meters[1].fill_fraction, 0.0);
    assert_eq!(sink.meters[2].fill_fraction, 1.0);
    // Hot MEM emits its danger chip backdrop and clamps corner radius to <= 64.0.
    assert!(sink.fills.iter().any(|f| f.rgba == pal.telem_hot_chip_f));
    assert!(sink.fills.iter().all(|f| f.radius_px == 64.0));
}
