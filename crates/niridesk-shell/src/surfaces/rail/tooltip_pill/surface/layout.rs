//! Pure width estimation, 4-edge screen-clamped margin solver, fallback tooltip formatting,
//! and compact network rate formatter for `tooltip_pill::surface`.
//!
//! - **Owns**: `estimate_line_text_px`, `estimate_tooltip_width_px_rich`,
//!   `format_gtk4_fallback_tooltip`, `compute_tooltip_margins`, and `format_rate_short`.
//! - **Does NOT own**: GTK4 widgets, Layer-Shell surfaces, or hover timers (`lifecycle`,
//!   `presentation`).

use niridesk_ipc::DockEdge;

use super::super::identity::RailTooltipCopy;
use super::{TOOLTIP_EDGE_CLAMP_PX, TOOLTIP_RAIL_GAP_PX};

fn estimate_line_text_px(text: &str, max_chars: usize) -> i32 {
    text.chars()
        .take(max_chars)
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum()
}

/// Estimate visual 2-line pill width (`px`) from Row 1 (`primary` + optional `tech_id`) and Row 2.
pub(crate) fn estimate_tooltip_width_px_rich(copy: &RailTooltipCopy) -> i32 {
    let primary_px = estimate_line_text_px(&copy.primary, 38);
    let tech_px = copy
        .tech_id
        .as_deref()
        .map(|t| estimate_line_text_px(t, 24) + 20)
        .unwrap_or(0);
    let row1_px = primary_px + tech_px;
    let row2_px = copy
        .secondary
        .as_deref()
        .map(|s| estimate_line_text_px(s, 56))
        .unwrap_or(0);
    (row1_px.max(row2_px) + 24).clamp(84, 460)
}

/// Format a structured [`RailTooltipCopy`] into a crisp 2-line string for GTK4 fallback tooltips
/// and screen-reader accessible labels.
pub(crate) fn format_gtk4_fallback_tooltip(copy: &RailTooltipCopy) -> String {
    let line1 = match copy.tech_id {
        Some(ref tid) if copy.primary.is_empty() => format!("({tid})"),
        Some(ref tid) => format!("{} ({tid})", copy.primary),
        None => copy.primary.clone(),
    };
    match copy.secondary {
        Some(ref sec) => format!("{line1}\n{sec}"),
        None => line1,
    }
}

/// Compute `(cross_edge_margin, major_axis_margin)` clamped safely within monitor bounds.
///
/// `cross_edge_margin` is strictly [`TOOLTIP_RAIL_GAP_PX`] (`6px`) because `exclusive_zone = 0`
/// already places the `Layer::Overlay` surface right outside `niridesk-stage-rail`'s exclusive zone.
pub(crate) fn compute_tooltip_margins(
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
    monitor_w: i32,
    monitor_h: i32,
    pill_w: i32,
    pill_h: i32,
) -> (i32, i32) {
    let cross_margin = TOOLTIP_RAIL_GAP_PX;
    let major_margin = if edge.is_horizontal() {
        let w = pill_w.max(0);
        let raw = anchor_x.saturating_sub(w / 2);
        let max_left = monitor_w
            .saturating_sub(w)
            .saturating_sub(TOOLTIP_EDGE_CLAMP_PX)
            .max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_left)
    } else {
        let h = pill_h.max(0);
        let raw = anchor_y.saturating_sub(h / 2);
        let max_top = monitor_h
            .saturating_sub(h)
            .saturating_sub(TOOLTIP_EDGE_CLAMP_PX)
            .max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_top)
    };
    (cross_margin, major_margin)
}

pub(in crate::surfaces::rail::tooltip_pill) fn format_rate_short(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.2} GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        let mb = bytes_per_sec as f64 / 1_000_000.0;
        // Promote when 1-decimal rounding reaches 1000.0 (e.g. 999_950_000..=999_999_999)
        // so we never emit "1000.0 MB/s" below the 1 GB/s threshold.
        if (mb * 10.0).round() >= 10_000.0 {
            format!("{:.2} GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
        } else {
            format!("{mb:.1} MB/s")
        }
    } else if bytes_per_sec >= 1_000 {
        format!("{} KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}
