//! Network throughput (`NET`) telemetry cell emitter for the `niridesk-stage` Instrument Strip.
//!
//! ## Responsibilities
//! - Renders dual-row `↓` / `↑` rates with independent activity lighting (no level gauge).
//! - Collapses disconnected networks cleanly into a localized muted `"离线"` / `"Off"` /
//!   `"Offline"` label.
//! - Sanitizes rate strings via [`sanitize_telem_label`] and compacts decimal rates on narrow
//!   vertical rails (`12.4M` → `12M`).
//!
//! ## Isolation
//! Pure draw-list emission; Zero-GTK, Zero-`tokio`, zero `unsafe`.

use niridesk_protocol::stage::StageRailState;

use super::TelemOut;
use super::palette::{TelemPalette, net_cell_span, sanitize_telem_label};
use crate::layout::IntRect;
use crate::rail::layout::{RailFillRect, RailHitBox, RailHitTarget, RailTextAlign, RailTextDraw};

const MAX_RATE_CHARS: usize = 12;

/// Strip fractional decimal on tight vertical rails so `12.4M` becomes `12M` (`<= 4` chars).
pub(super) fn compact_vertical_rate(rate: &str) -> String {
    let clean = sanitize_telem_label(rate, MAX_RATE_CHARS);
    if clean.chars().count() <= 4 {
        return clean;
    }
    if let Some(dot) = clean.find('.')
        && let Some(unit) = clean.chars().last()
    {
        return format!("{}{}", &clean[..dot], unit);
    }
    clean.chars().take(4).collect()
}

fn sanitize_rate_or_zero(primary: Option<&str>, fallback: Option<&str>) -> String {
    for candidate in [primary, fallback].into_iter().flatten() {
        let clean = sanitize_telem_label(candidate, MAX_RATE_CHARS);
        if !clean.is_empty() {
            return clean;
        }
    }
    "0K".to_string()
}

/// Emit the 4th (`NET`) telemetry cell starting at `cur`, returning the ending major cursor.
// Explicit geometry cursor, orientation, corner radius, and hover state matching `emit_hw_cells`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_net_cell(
    out: &mut TelemOut<'_>,
    state: &StageRailState,
    pal: &TelemPalette,
    vertical: bool,
    cur: i32,
    track_origin_cross: i32,
    rail_w: i32,
    inner_r: f32,
    hovered: Option<&RailHitTarget>,
) -> i32 {
    let net_span = net_cell_span(vertical);
    let target = RailHitTarget::TelemetryNet;
    let cell_rect = if vertical {
        IntRect::new(track_origin_cross + 4, cur, (rail_w - 8).max(1), net_span)
    } else {
        IntRect::new(cur, track_origin_cross + 5, net_span, 34)
    };
    if hovered == Some(&target) {
        out.fills.push(RailFillRect {
            rect: cell_rect,
            radius_px: inner_r,
            rgba: pal.hover_f,
        });
    }

    if !state.net_connected {
        emit_offline_label(out, state, pal, vertical, cur, track_origin_cross, rail_w);
    } else {
        emit_connected_rates(out, state, pal, vertical, cur, track_origin_cross, rail_w);
    }

    out.hit_boxes.push(RailHitBox {
        rect: cell_rect,
        target,
    });
    cur + net_span
}

fn emit_offline_label(
    out: &mut TelemOut<'_>,
    state: &StageRailState,
    pal: &TelemPalette,
    vertical: bool,
    cur: i32,
    track_origin_cross: i32,
    rail_w: i32,
) {
    if vertical {
        let txt = if state.locale == "en_US" {
            "Off"
        } else {
            "离线"
        };
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 2, cur + 12, rail_w - 4, 17),
            text: txt.to_string(),
            logical_px: 9.5,
            bold: true,
            mono: true,
            color_rgba: pal.muted_u8,
            align: RailTextAlign::Center,
        });
    } else {
        let txt = if state.locale == "en_US" {
            "Offline"
        } else {
            "离线"
        };
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 4, track_origin_cross + 13, 44, 18),
            text: txt.to_string(),
            logical_px: 10.0,
            bold: true,
            mono: true,
            color_rgba: pal.muted_u8,
            align: RailTextAlign::Center,
        });
    }
}

fn emit_connected_rates(
    out: &mut TelemOut<'_>,
    state: &StageRailState,
    pal: &TelemPalette,
    vertical: bool,
    cur: i32,
    track_origin_cross: i32,
    rail_w: i32,
) {
    let rx_clean = sanitize_rate_or_zero(state.net_rx_label.as_deref(), state.net_label.as_deref());
    let tx_clean = sanitize_rate_or_zero(state.net_tx_label.as_deref(), None);

    let rx_arrow_c = if state.net_rx_active {
        pal.accent_u8
    } else {
        pal.muted_u8
    };
    let rx_val_c = if state.net_rx_active {
        pal.ink_u8
    } else {
        pal.muted_u8
    };
    let tx_arrow_c = if state.net_tx_active {
        pal.accent_u8
    } else {
        pal.muted_u8
    };
    let tx_val_c = if state.net_tx_active {
        pal.ink_u8
    } else {
        pal.muted_u8
    };

    if vertical {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 3, cur + 5, 9, 15),
            text: "↓".to_string(),
            logical_px: 9.5,
            bold: true,
            mono: true,
            color_rgba: rx_arrow_c,
            align: RailTextAlign::Center,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 12, cur + 5, rail_w - 15, 15),
            text: compact_vertical_rate(&rx_clean),
            logical_px: 9.5,
            bold: true,
            mono: true,
            color_rgba: rx_val_c,
            align: RailTextAlign::Right,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 3, cur + 21, 9, 15),
            text: "↑".to_string(),
            logical_px: 9.5,
            bold: true,
            mono: true,
            color_rgba: tx_arrow_c,
            align: RailTextAlign::Center,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(track_origin_cross + 12, cur + 21, rail_w - 15, 15),
            text: compact_vertical_rate(&tx_clean),
            logical_px: 9.5,
            bold: true,
            mono: true,
            color_rgba: tx_val_c,
            align: RailTextAlign::Right,
        });
    } else {
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 4, track_origin_cross + 8, 9, 17),
            text: "↓".to_string(),
            logical_px: 10.5,
            bold: true,
            mono: true,
            color_rgba: rx_arrow_c,
            align: RailTextAlign::Center,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 13, track_origin_cross + 8, 35, 17),
            text: rx_clean,
            logical_px: 10.5,
            bold: true,
            mono: true,
            color_rgba: rx_val_c,
            align: RailTextAlign::Right,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 4, track_origin_cross + 21, 9, 16),
            text: "↑".to_string(),
            logical_px: 10.5,
            bold: true,
            mono: true,
            color_rgba: tx_arrow_c,
            align: RailTextAlign::Center,
        });
        out.texts.push(RailTextDraw {
            rect: IntRect::new(cur + 13, track_origin_cross + 21, 35, 16),
            text: tx_clean,
            logical_px: 10.5,
            bold: true,
            mono: true,
            color_rgba: tx_val_c,
            align: RailTextAlign::Right,
        });
    }
}
