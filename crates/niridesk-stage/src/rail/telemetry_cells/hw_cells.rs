//! Hardware telemetry cell emitters (`CPU`, `GPU`, `MEM`) for the `niridesk-stage`
//! Instrument Strip.
//!
//! ## Responsibilities
//! - Renders the 3 hardware cells in vertical (`Left`/`Right`) and horizontal (`Top`/`Bottom`,
//!   full `64px` with `3×22` vertical gauge vs. compact `58px` without gauge) layouts.
//! - Applies danger backdrops strictly *before* hover highlight overlays so pointer feedback
//!   composites cleanly above warning/hot tints.
//! - Collapses missing temperature readings (and empty sanitized `mem_used_label` fallbacks)
//!   by centering Row A vertically on the `16×16` glyph midline.
//!
//! ## Isolation
//! Pure draw-list emission; Zero-GTK, Zero-`tokio`, zero `unsafe`. External fallback text is
//! sanitized via [`sanitize_telem_label`] and meter fractions via [`meter_fill_fraction`].

use niridesk_design::telemetry_policy::{Severity, TelemKind, cell_severity, usage_severity};
use niridesk_protocol::stage::StageRailState;

use super::TelemOut;
use super::palette::{
    TELEM_GAP, TelemPalette, hw_cell_span, meter_fill_fraction, sanitize_telem_label,
    temp_color_u8,
};
use crate::layout::IntRect;
use crate::rail::layout::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailTextAlign, RailTextDraw,
};

const MAX_SUB_LABEL_CHARS: usize = 12;

fn usage_text(pct: Option<u8>) -> String {
    pct.map_or_else(|| "—".into(), |v| format!("{v}%"))
}

struct HwCellSpec<'a> {
    kind: TelemKind,
    slot: &'static str,
    fallback_tag: &'static str,
    pct: Option<u8>,
    temp_c: Option<i16>,
    sub_fallback: Option<&'a str>,
    target: RailHitTarget,
}

/// Emit `CPU`, `GPU`, and `MEM` cells starting at `start_major`.
///
/// Returns the ending major-axis cursor (including trailing [`TELEM_GAP`] before `NET`).
// Explicit geometry cursor, orientation, compact mode, corner radius, and hover state from rail builder.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_hw_cells(
    out: &mut TelemOut<'_>,
    state: &StageRailState,
    pal: &TelemPalette,
    vertical: bool,
    compact: bool,
    start_major: i32,
    track_origin_cross: i32,
    rail_w: i32,
    inner_r: f32,
    hovered: Option<&RailHitTarget>,
) -> i32 {
    let mut cur = start_major;
    let hw_span = hw_cell_span(vertical, compact);

    let sys_cells = [
        HwCellSpec {
            kind: TelemKind::Cpu,
            slot: "telem_cpu",
            fallback_tag: "CPU",
            pct: Some(state.cpu_pct),
            temp_c: state.cpu_temp_c,
            sub_fallback: None,
            target: RailHitTarget::TelemetryCpu,
        },
        HwCellSpec {
            kind: TelemKind::Gpu,
            slot: "telem_gpu",
            fallback_tag: "GPU",
            pct: state.gpu_busy_available.then_some(state.gpu_pct),
            temp_c: state.gpu_temp_c,
            sub_fallback: None,
            target: RailHitTarget::TelemetryGpu,
        },
        HwCellSpec {
            kind: TelemKind::Mem,
            slot: "telem_mem",
            fallback_tag: "MEM",
            pct: Some(state.mem_pct),
            temp_c: state.mem_temp_c,
            sub_fallback: state.mem_used_label.as_deref(),
            target: RailHitTarget::TelemetryMem,
        },
    ];

    for spec in sys_cells {
        let cell_rect = if vertical {
            IntRect::new(track_origin_cross + 4, cur, (rail_w - 8).max(1), hw_span)
        } else {
            IntRect::new(cur, track_origin_cross + 5, hw_span, 34)
        };

        // A missing load has no usage severity, yet a valid over-temperature
        // warning is still meaningful and must remain visible.
        let usage = spec.pct.unwrap_or_default();
        let sev = cell_severity(spec.kind, usage, spec.temp_c);
        // Draw severity danger backdrop FIRST so hover highlight composites cleanly above it.
        match sev {
            Severity::Normal => {}
            Severity::Warn => out.fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: pal.telem_warn_chip_f,
            }),
            Severity::Hot => out.fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: pal.telem_hot_chip_f,
            }),
        }
        if hovered == Some(&spec.target) {
            out.fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: pal.hover_f,
            });
        }

        let a_color = match usage_severity(spec.kind, usage) {
            Severity::Normal => pal.ink_u8,
            Severity::Warn => pal.warn_u8,
            Severity::Hot => pal.err_u8,
        };
        let row_b: Option<(String, [u8; 4])> = if let Some(tc) = spec.temp_c {
            Some((format!("{tc}°"), temp_color_u8(spec.kind, tc, pal)))
        } else {
            spec.sub_fallback.and_then(|lbl| {
                let clean = sanitize_telem_label(lbl, MAX_SUB_LABEL_CHARS);
                (!clean.is_empty()).then_some((clean, pal.muted_u8))
            })
        };
        let gauge_fill = match sev {
            Severity::Normal => pal.accent_f,
            Severity::Warn => pal.warn_f,
            Severity::Hot => pal.err_f,
        };
        let icon_hash = state.ui_icon_hash(spec.slot);

        if vertical {
            emit_hw_vertical(
                out,
                pal,
                icon_hash,
                spec.fallback_tag,
                spec.pct,
                a_color,
                row_b,
                gauge_fill,
                cur,
                track_origin_cross,
                rail_w,
            );
        } else {
            emit_hw_horizontal(
                out,
                pal,
                icon_hash,
                spec.fallback_tag,
                spec.pct,
                a_color,
                row_b,
                gauge_fill,
                compact,
                cur,
                track_origin_cross,
            );
        }

        out.hit_boxes.push(RailHitBox {
            rect: cell_rect,
            target: spec.target,
        });
        cur += hw_span + TELEM_GAP;
    }

    cur
}

// Internal per-cell layout emitter receiving resolved colors, label, gauge fill, and axis coords.
#[allow(clippy::too_many_arguments)]
fn emit_hw_vertical(
    out: &mut TelemOut<'_>,
    pal: &TelemPalette,
    icon_hash: Option<u64>,
    fallback_tag: &'static str,
    pct: Option<u8>,
    a_color: [u8; 4],
    row_b: Option<(String, [u8; 4])>,
    gauge_fill: [f32; 4],
    cur: i32,
    track_origin_cross: i32,
    rail_w: i32,
) {
    if let Some(hash) = icon_hash {
        out.icons.push(RailIconDraw {
            rect: IntRect::new(track_origin_cross + (rail_w - 16) / 2, cur + 4, 16, 16),
            icon_hash: hash,
            fallback_badge: false,
        });
    } else {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 2, cur + 4, rail_w - 4, 16),
            text: fallback_tag.to_string(),
            logical_px: 8.5,
            bold: true,
            mono: false,
            color_rgba: pal.muted_u8,
            align: RailTextAlign::Center,
        });
    }

    if let Some((b_text, b_color)) = row_b {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 2, cur + 21, rail_w - 4, 16),
            text: usage_text(pct),
            logical_px: 11.0,
            bold: true,
            mono: true,
            color_rgba: a_color,
            align: RailTextAlign::Center,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 2, cur + 35, rail_w - 4, 13),
            text: b_text,
            logical_px: 9.0,
            bold: true,
            mono: true,
            color_rgba: b_color,
            align: RailTextAlign::Center,
        });
    } else {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 2, cur + 27, rail_w - 4, 16),
            text: usage_text(pct),
            logical_px: 11.0,
            bold: true,
            mono: true,
            color_rgba: a_color,
            align: RailTextAlign::Center,
        });
    }

    let Some(pct) = pct else { return };
    out.meters.push(RailMeterBar {
        track_rect: IntRect::new(track_origin_cross + (rail_w - 28) / 2, cur + 50, 28, 2),
        fill_fraction: meter_fill_fraction(pct),
        fill_rgba: gauge_fill,
        track_rgba: pal.trough_f,
        axis: RailMeterAxis::Horizontal,
    });
}

// Internal per-cell layout emitter receiving resolved colors, label, gauge fill, and axis coords.
#[allow(clippy::too_many_arguments)]
fn emit_hw_horizontal(
    out: &mut TelemOut<'_>,
    pal: &TelemPalette,
    icon_hash: Option<u64>,
    fallback_tag: &'static str,
    pct: Option<u8>,
    a_color: [u8; 4],
    row_b: Option<(String, [u8; 4])>,
    gauge_fill: [f32; 4],
    compact: bool,
    cur: i32,
    track_origin_cross: i32,
) {
    if let Some(hash) = icon_hash {
        out.icons.push(RailIconDraw {
            rect: IntRect::new(cur + 4, track_origin_cross + 14, 16, 16),
            icon_hash: hash,
            fallback_badge: false,
        });
    } else {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 1, track_origin_cross + 14, 22, 16),
            text: fallback_tag.to_string(),
            logical_px: 8.5,
            bold: true,
            mono: false,
            color_rgba: pal.muted_u8,
            align: RailTextAlign::Center,
        });
    }

    // Text slot starts at `cur + 22` with width `32` (ending at `cur + 54`) so
    // TextAtlas's `+2px` rasterization pad never squishes `"100%"` at 1.0x DPI while
    // keeping a 3px gap before the `cur + 57` gauge (or 4px right inset in compact 58px).
    if let Some((b_text, b_color)) = row_b {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 22, track_origin_cross + 8, 32, 17),
            text: usage_text(pct),
            logical_px: 12.0,
            bold: true,
            mono: true,
            color_rgba: a_color,
            align: RailTextAlign::Right,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 22, track_origin_cross + 21, 32, 16),
            text: b_text,
            logical_px: 10.0,
            bold: true,
            mono: true,
            color_rgba: b_color,
            align: RailTextAlign::Right,
        });
    } else {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 22, track_origin_cross + 14, 32, 17),
            text: usage_text(pct),
            logical_px: 12.0,
            bold: true,
            mono: true,
            color_rgba: a_color,
            align: RailTextAlign::Right,
        });
    }

    if !compact && let Some(pct) = pct {
        out.meters.push(RailMeterBar {
            track_rect: IntRect::new(cur + 57, track_origin_cross + 11, 3, 22),
            fill_fraction: meter_fill_fraction(pct),
            fill_rgba: gauge_fill,
            track_rgba: pal.trough_f,
            axis: RailMeterAxis::VerticalUp,
        });
    }
}
