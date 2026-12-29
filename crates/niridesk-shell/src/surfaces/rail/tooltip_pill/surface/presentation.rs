//! Stage tooltip state projection and GTK4 fallback tooltip measurement/anchoring.
//!
//! - **Owns**: `TOOLTIP_MAX_WIDTH_PX`, `build_stage_tooltip_state`, and
//!   `apply_tooltip_presentation`.
//! - **Does NOT own**: Hover dwell timer state machine (`lifecycle`) or pure width/margin math
//!   (`layout`).
//! - **Sizing invariant**: Measures real Pango/GTK4 natural dimensions of `pill` instead of
//!   setting `(1, 1)` default size so ellipsized labels never collapse to `"..."`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use niridesk_ipc::stage::StageTooltipState;
use niridesk_ipc::DockEdge;

use super::super::identity::RailTooltipCopy;
use super::{TOOLTIP_EDGE_CLAMP_PX, compute_tooltip_margins, estimate_tooltip_width_px_rich};
use crate::surfaces::resolve_primary_gdk_monitor;
use crate::wayland_bridge::apply_empty_input_region;

/// Maximum logical width of a 2-line tooltip card before ellipsization clamps it (`px`).
const TOOLTIP_MAX_WIDTH_PX: i32 = 520;

pub(crate) fn build_stage_tooltip_state(
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) -> StageTooltipState {
    let (monitor_w, monitor_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));
    StageTooltipState {
        primary: copy.primary.clone(),
        tech_id: copy.tech_id.clone(),
        secondary: copy.secondary.clone(),
        edge: edge.as_slug().to_string(),
        anchor_x,
        anchor_y,
        monitor_w,
        monitor_h,
    }
    .sanitized()
}

// Flat GTK widget refs and anchor geometry (10 args) keep the presentation helper allocation-free.
#[allow(clippy::too_many_arguments)]
pub(in crate::surfaces::rail::tooltip_pill) fn apply_tooltip_presentation(
    win: &gtk4::ApplicationWindow,
    pill: &gtk4::Box,
    primary_label: &gtk4::Label,
    tech_id_badge: &gtk4::Label,
    secondary_label: &gtk4::Label,
    last_edge: &Rc<Cell<DockEdge>>,
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) {
    primary_label.set_text(&copy.primary);
    if let Some(ref tid) = copy.tech_id {
        tech_id_badge.set_text(tid);
        tech_id_badge.set_visible(true);
    } else {
        tech_id_badge.set_text("");
        tech_id_badge.set_visible(false);
    }
    if let Some(ref sec) = copy.secondary {
        secondary_label.set_text(sec);
        secondary_label.set_visible(true);
    } else {
        secondary_label.set_text("");
        secondary_label.set_visible(false);
    }

    let (mon_w, mon_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));

    // Measure the REAL Pango/GTK4 natural dimensions of `pill` (never pass `set_default_size(1, 1)`
    // because ellipsized labels report a ~14px `"…"` minimum width and would collapse to `"..."`!).
    // Pairing `set_resizable(false)` with explicit measured natural size both displays full text
    // cleanly AND shrinks the Layer-Shell surface immediately when gliding from wide to compact tips.
    let max_w = (mon_w - 2 * TOOLTIP_EDGE_CLAMP_PX).clamp(84, TOOLTIP_MAX_WIDTH_PX);
    let (_, nat_w, _, _) = pill.measure(gtk4::Orientation::Horizontal, -1);
    let measured_w = if nat_w > 0 {
        nat_w.clamp(64, max_w)
    } else {
        estimate_tooltip_width_px_rich(copy).clamp(64, max_w)
    };
    let (_, nat_h, _, _) = pill.measure(gtk4::Orientation::Vertical, measured_w);
    let measured_h = if nat_h > 0 {
        nat_h.clamp(26, 120)
    } else if copy.secondary.is_some() {
        48
    } else {
        30
    };
    win.set_default_size(measured_w, measured_h);
    win.queue_resize();

    let (cross_margin, major_margin) = compute_tooltip_margins(
        edge,
        anchor_x,
        anchor_y,
        mon_w,
        mon_h,
        measured_w,
        measured_h,
    );

    if crate::wayland_bridge::layer_shell_supported() {
        if last_edge.replace(edge) != edge || !win.is_visible() {
            win.set_anchor(Edge::Top, false);
            win.set_anchor(Edge::Bottom, false);
            win.set_anchor(Edge::Left, false);
            win.set_anchor(Edge::Right, false);
            match edge {
                DockEdge::Top => {
                    win.set_anchor(Edge::Top, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Bottom => {
                    win.set_anchor(Edge::Bottom, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Left => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Top, true);
                }
                DockEdge::Right => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Top, true);
                }
            }
        }
        win.set_margin(Edge::Top, 0);
        win.set_margin(Edge::Bottom, 0);
        win.set_margin(Edge::Left, 0);
        win.set_margin(Edge::Right, 0);
        match edge {
            DockEdge::Top => {
                win.set_margin(Edge::Top, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Bottom => {
                win.set_margin(Edge::Bottom, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Left => {
                win.set_margin(Edge::Left, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
            DockEdge::Right => {
                win.set_margin(Edge::Right, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
        }
    }

    if !win.is_visible() {
        win.set_visible(true);
    }
    apply_empty_input_region(win);
}
