//! Instrument Strip (v3) 4-cell hardware & network telemetry layout emitter for `niridesk-stage`.
//!
//! ## Submodules
//! - [`palette`]: Semantic [`TelemPalette`] tokens, cell geometry queries ([`hw_cell_span`],
//!   [`net_cell_span`], [`telem_core_span`], [`choose_compact`]), finite-float clamping, and
//!   Unicode Bidi / control-character label sanitization.
//! - [`hw_cells`]: `CPU`, `GPU`, and `MEM` cell emitters for vertical and horizontal rails
//!   (full `64px` with `3×22` vertical gauge vs. compact `58px` without gauge).
//! - [`net_cell`]: `NET` dual-row (`↓` / `↑`) throughput emitter with activity lighting,
//!   compact vertical rate formatting, and localized offline state.
//! - `tests`: Unit tests covering geometry, palette tokens, non-finite clamping, Bidi
//!   sanitization, danger/hover layering, and offline/compact edge cases.
//!
//! ## What This Module Does NOT Own
//! - Hardware/procfs/sysfs sampling (`niridesk-sys`) or GTK4 fallback widgets (`niridesk-shell`).
//! - Severity thresholds or unit formatting rules (consumed from [`niridesk_design::telemetry_policy`]).
//! - SNI system tray icons or 5-island solver bounds (`layout.rs`).
//!
//! ## Design & Fault-Isolation Invariants
//! - **Zero-GTK / Zero-`tokio` / Zero-`unsafe`**: Pure draw-list emission into caller-owned vectors.
//! - **Idle 0 FPS preserved**: Stateless emitter; no timers, threads, or frame-loop scheduling.
//! - **Color = danger, gauge length = load**: 100% CPU/GPU usage fills the gauge with `accent_f`
//!   and keeps text `ink_u8`; only thermal danger or memory pressure (`>= 80%`) activates
//!   warning/hot fills and tints.
//! - **Defensive sanitization**: `inner_r` and meter fractions are clamped to finite bounds, and
//!   all dynamic label strings (`mem_used_label`, `net_rx_label`, `net_tx_label`, `net_label`)
//!   are stripped of control and Unicode Bidi formatting characters before reaching `TextAtlas`.

mod hw_cells;
mod net_cell;
mod palette;

#[cfg(test)]
mod tests;

use niridesk_protocol::stage::StageRailState;

use super::layout::{RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterBar, RailTextDraw};

pub(super) use self::palette::{TelemPalette, choose_compact, telem_core_span};

/// Mutable Stage draw-list sink passed to [`emit_telemetry_cells`].
pub(super) struct TelemOut<'a> {
    pub fills: &'a mut Vec<RailFillRect>,
    pub texts: &'a mut Vec<RailTextDraw>,
    pub icons: &'a mut Vec<RailIconDraw>,
    pub meters: &'a mut Vec<RailMeterBar>,
    pub hit_boxes: &'a mut Vec<RailHitBox>,
}

/// Emit all 4 Instrument Strip cells (`CPU`, `GPU`, `MEM`, `NET`) starting at `start_major`.
///
/// Returns the ending cursor along the major axis (excluding any trailing divider/gap).
// Explicit geometry cursor, orientation, compact mode, corner radius, and hover state from rail builder.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_telemetry_cells(
    mut out: TelemOut<'_>,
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
    let safe_r = palette::sanitize_radius(inner_r);
    let cur = hw_cells::emit_hw_cells(
        &mut out,
        state,
        pal,
        vertical,
        compact,
        start_major,
        track_origin_cross,
        rail_w,
        safe_r,
        hovered,
    );
    net_cell::emit_net_cell(
        &mut out,
        state,
        pal,
        vertical,
        cur,
        track_origin_cross,
        rail_w,
        safe_r,
        hovered,
    )
}
