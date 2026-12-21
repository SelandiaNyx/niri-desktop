//! Instrument Strip (v3) 4-cell hardware & network telemetry layout emitter for `niridesk-stage`.
//!
//! ## What This Module Owns
//! - [`TelemPalette`]: Semantic theme tokens derived from [`ResolvedTheme`] (including AAA
//!   `ink_secondary` nominal temperatures, unified accent level-gauge fills, and dark/light
//!   danger backdrop tints `telem_warn_chip_f` / `telem_hot_chip_f`).
//! - Pure cell geometry queries ([`hw_cell_span`], [`net_cell_span`], [`telem_core_span`],
//!   [`choose_compact`]) used by the Stage adaptive 5-island solver.
//! - [`emit_telemetry_cells`]: Renders `CPU`, `GPU`, `MEM`, and `NET` cells across all 4 rail
//!   edges (`Left`/`Right`/`Top`/`Bottom`) and horizontal full vs. compact modes (`64px` with
//!   `3×22` vertical level gauge vs. `58px` without gauge).
//!
//! ## What This Module Does NOT Own
//! - Hardware/procfs/sysfs sampling (`niridesk-sys`) or GTK4 fallback widgets (`niridesk-shell`).
//! - Severity thresholds or unit formatting rules (consumed from [`niridesk_design::telemetry_policy`]).
//! - SNI system tray icons or 5-island solver bounds (`layout.rs`).
//!
//! ## Design & Fault-Isolation Invariants
//! - **Color = danger, gauge length = load**: 100% CPU/GPU usage fills the gauge with `accent_f`
//!   and keeps text `ink_u8`; only thermal danger or memory pressure (`>= 80%`) activates
//!   warning/hot fills and tints.
//! - **Zero black-hole degradation**: Missing temperature sensors automatically center Row A
//!   vertically on the `16×16` glyph midline (or display `mem_used_label` for `MEM`), and
//!   disconnected networks collapse cleanly into a single muted `"离线"` / `"Offline"` label.

use niridesk_design::ResolvedTheme;
use niridesk_design::telemetry_policy::{
    Severity, TelemKind, TempTone, cell_severity, temp_tone, usage_severity,
};
use niridesk_ipc::stage::StageRailState;

use super::layout::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailTextAlign, RailTextDraw,
};

const TELEM_GAP: i32 = 2;

#[inline]
fn rgb_to_f32(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

#[inline]
fn rgb_to_u8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
}

/// Semantic color tokens for the Stage Instrument Strip derived strictly from `theme.roles`.
pub(super) struct TelemPalette {
    pub ink_u8: [u8; 4],
    pub ink2_u8: [u8; 4],
    pub muted_u8: [u8; 4],
    pub accent_u8: [u8; 4],
    pub warn_u8: [u8; 4],
    pub err_u8: [u8; 4],
    pub accent_f: [f32; 4],
    pub warn_f: [f32; 4],
    pub err_f: [f32; 4],
    pub trough_f: [f32; 4],
    pub hover_f: [f32; 4],
    pub telem_warn_chip_f: [f32; 4],
    pub telem_hot_chip_f: [f32; 4],
}

impl TelemPalette {
    pub fn from_theme(theme: &ResolvedTheme) -> Self {
        let r = &theme.roles;
        let dark = theme.mode.is_dark();
        Self {
            ink_u8: rgb_to_u8(r.ink.r, r.ink.g, r.ink.b, 255),
            ink2_u8: rgb_to_u8(r.ink_secondary.r, r.ink_secondary.g, r.ink_secondary.b, 255),
            muted_u8: rgb_to_u8(r.ink_muted.r, r.ink_muted.g, r.ink_muted.b, 225),
            accent_u8: rgb_to_u8(r.accent.r, r.accent.g, r.accent.b, 255),
            warn_u8: rgb_to_u8(r.warning.r, r.warning.g, r.warning.b, 255),
            err_u8: rgb_to_u8(r.error.r, r.error.g, r.error.b, 255),
            accent_f: rgb_to_f32(r.accent.r, r.accent.g, r.accent.b, 0.94),
            warn_f: rgb_to_f32(r.warning.r, r.warning.g, r.warning.b, 0.94),
            err_f: rgb_to_f32(r.error.r, r.error.g, r.error.b, 0.94),
            trough_f: rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.15 } else { 0.13 }),
            hover_f: rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.11 } else { 0.08 }),
            telem_warn_chip_f: rgb_to_f32(
                r.warning.r,
                r.warning.g,
                r.warning.b,
                if dark { 0.16 } else { 0.14 },
            ),
            telem_hot_chip_f: rgb_to_f32(
                r.error.r,
                r.error.g,
                r.error.b,
                if dark { 0.20 } else { 0.16 },
            ),
        }
    }
}

/// Major-axis span of a single hardware telemetry cell (`CPU` / `GPU` / `MEM`).
pub(super) const fn hw_cell_span(vertical: bool, compact: bool) -> i32 {
    if vertical {
        54
    } else if compact {
        58
    } else {
        64
    }
}

/// Major-axis span of the `NET` cell.
pub(super) const fn net_cell_span(vertical: bool) -> i32 {
    if vertical { 40 } else { 52 }
}

/// Total major-axis span of all 4 telemetry cells (`CPU` + `GPU` + `MEM` + `NET` + 3×2px gaps).
pub(super) const fn telem_core_span(vertical: bool, compact: bool) -> i32 {
    3 * hw_cell_span(vertical, compact) + net_cell_span(vertical) + 3 * TELEM_GAP
}

/// Pure predicate deciding whether a horizontal rail must drop vertical level gauges (`-18px`)
/// to protect the centered clock island without colliding with left/right bounds.
pub(super) const fn choose_compact(room: i32, full_len: i32) -> bool {
    full_len > room
}

/// Mutable Stage draw-list sink passed to [`emit_telemetry_cells`].
pub(super) struct TelemOut<'a> {
    pub fills: &'a mut Vec<RailFillRect>,
    pub texts: &'a mut Vec<RailTextDraw>,
    pub icons: &'a mut Vec<RailIconDraw>,
    pub meters: &'a mut Vec<RailMeterBar>,
    pub hit_boxes: &'a mut Vec<RailHitBox>,
}

fn temp_color_u8(kind: TelemKind, temp_c: i16, pal: &TelemPalette) -> [u8; 4] {
    match temp_tone(kind, temp_c) {
        TempTone::Cool => pal.muted_u8,
        TempTone::Nominal => pal.ink2_u8,
        TempTone::Warn => pal.warn_u8,
        TempTone::Hot => pal.err_u8,
    }
}

/// Strip fractional decimal on tight vertical rails so `12.4M` becomes `12M` (`<= 4` chars).
fn compact_vertical_rate(rate: &str) -> String {
    if rate.len() <= 4 {
        return rate.to_string();
    }
    if let Some(dot) = rate.find('.')
        && let Some(unit) = rate.chars().last()
    {
        return format!("{}{}", &rate[..dot], unit);
    }
    rate.chars().take(4).collect()
}

/// Emit all 4 Instrument Strip cells (`CPU`, `GPU`, `MEM`, `NET`) starting at `start_major`.
///
/// Returns the ending cursor along the major axis (excluding any trailing divider/gap).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_telemetry_cells(
    out: TelemOut<'_>,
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
    use crate::layout::IntRect;

    let mut cur = start_major;
    let hw_span = hw_cell_span(vertical, compact);
    let net_span = net_cell_span(vertical);

    struct HwCellSpec<'a> {
        kind: TelemKind,
        slot: &'static str,
        fallback_tag: &'static str,
        pct: u8,
        temp_c: Option<i16>,
        sub_fallback: Option<&'a str>,
        target: RailHitTarget,
    }

    let sys_cells = [
        HwCellSpec {
            kind: TelemKind::Cpu,
            slot: "telem_cpu",
            fallback_tag: "CPU",
            pct: state.cpu_pct,
            temp_c: state.cpu_temp_c,
            sub_fallback: None,
            target: RailHitTarget::TelemetryCpu,
        },
        HwCellSpec {
            kind: TelemKind::Gpu,
            slot: "telem_gpu",
            fallback_tag: "GPU",
            pct: state.gpu_pct,
            temp_c: state.gpu_temp_c,
            sub_fallback: None,
            target: RailHitTarget::TelemetryGpu,
        },
        HwCellSpec {
            kind: TelemKind::Mem,
            slot: "telem_mem",
            fallback_tag: "MEM",
            pct: state.mem_pct,
            temp_c: state.mem_temp_c,
            sub_fallback: state.mem_used_label.as_deref(),
            target: RailHitTarget::TelemetryMem,
        },
    ];

    for HwCellSpec {
        kind,
        slot,
        fallback_tag,
        pct,
        temp_c,
        sub_fallback,
        target,
    } in sys_cells
    {
        let cell_rect = if vertical {
            IntRect::new(track_origin_cross + 4, cur, (rail_w - 8).max(1), hw_span)
        } else {
            IntRect::new(cur, track_origin_cross + 5, hw_span, 34)
        };

        let sev = cell_severity(kind, pct, temp_c);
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
        if hovered == Some(&target) {
            out.fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: pal.hover_f,
            });
        }

        let a_color = match usage_severity(kind, pct) {
            Severity::Normal => pal.ink_u8,
            Severity::Warn => pal.warn_u8,
            Severity::Hot => pal.err_u8,
        };
        let row_b: Option<(String, [u8; 4])> = if let Some(tc) = temp_c {
            Some((format!("{tc}°"), temp_color_u8(kind, tc, pal)))
        } else {
            sub_fallback.map(|lbl| (lbl.to_string(), pal.muted_u8))
        };
        let gauge_fill = match sev {
            Severity::Normal => pal.accent_f,
            Severity::Warn => pal.warn_f,
            Severity::Hot => pal.err_f,
        };

        if vertical {
            if let Some(hash) = state.ui_icon_hash(slot) {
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
                    text: format!("{pct}%"),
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
                    text: format!("{pct}%"),
                    logical_px: 11.0,
                    bold: true,
                    mono: true,
                    color_rgba: a_color,
                    align: RailTextAlign::Center,
                });
            }

            out.meters.push(RailMeterBar {
                track_rect: IntRect::new(track_origin_cross + (rail_w - 28) / 2, cur + 50, 28, 2),
                fill_fraction: f32::from(pct.min(100)) / 100.0,
                fill_rgba: gauge_fill,
                track_rgba: pal.trough_f,
                axis: RailMeterAxis::Horizontal,
            });
        } else {
            if let Some(hash) = state.ui_icon_hash(slot) {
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
                    text: format!("{pct}%"),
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
                    text: format!("{pct}%"),
                    logical_px: 12.0,
                    bold: true,
                    mono: true,
                    color_rgba: a_color,
                    align: RailTextAlign::Right,
                });
            }

            if !compact {
                out.meters.push(RailMeterBar {
                    track_rect: IntRect::new(cur + 57, track_origin_cross + 11, 3, 22),
                    fill_fraction: f32::from(pct.min(100)) / 100.0,
                    fill_rgba: gauge_fill,
                    track_rgba: pal.trough_f,
                    axis: RailMeterAxis::VerticalUp,
                });
            }
        }

        out.hit_boxes.push(RailHitBox {
            rect: cell_rect,
            target,
        });
        cur += hw_span + TELEM_GAP;
    }

    // 4th cell: NET (dual-row `↓` / `↑` with activity lighting, or offline single-line pill; no meter).
    {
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
        } else {
            let rx_raw = state
                .net_rx_label
                .as_deref()
                .or(state.net_label.as_deref())
                .unwrap_or("0K");
            let tx_raw = state.net_tx_label.as_deref().unwrap_or("0K");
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
                    text: compact_vertical_rate(rx_raw),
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
                    text: compact_vertical_rate(tx_raw),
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
                    text: rx_raw.to_string(),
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
                    text: tx_raw.to_string(),
                    logical_px: 10.5,
                    bold: true,
                    mono: true,
                    color_rgba: tx_val_c,
                    align: RailTextAlign::Right,
                });
            }
        }

        out.hit_boxes.push(RailHitBox {
            rect: cell_rect,
            target,
        });
        cur += net_span;
    }

    cur
}
