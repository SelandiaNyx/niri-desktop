//! Pure geometry for anchoring the standalone Stage SNI tray menu (`niridesk-tray-menu`).
//!
//! ## What This Module Owns
//! - [`StandaloneTrayMenuPlacement`] and [`compute_standalone_tray_menu_placement`] across all
//!   four `DockEdge` orientations with strict monitor-bound clamping and a `6px` bridge gap.
//!
//! ## What This Module Does NOT Own
//! - GTK4 window creation, `LayerShell` calls, focus tracking, or menu row rendering (`super`).

use niridesk_ipc::DockEdge;

/// Layer-shell anchor flags and margins for the standalone Stage SNI tray menu (`niridesk-tray-menu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StandaloneTrayMenuPlacement {
    pub anchor_top: bool,
    pub anchor_bottom: bool,
    pub anchor_left: bool,
    pub anchor_right: bool,
    pub margin_top: i32,
    pub margin_bottom: i32,
    pub margin_left: i32,
    pub margin_right: i32,
}

/// Compute exact Layer-Shell anchors and margins for `niridesk-tray-menu` across all 4 `DockEdge`s.
///
/// IMPORTANT: Because `niridesk-tray-menu` runs on `Layer::Overlay` with `exclusive_zone = 0`,
/// Niri already offsets it past `niridesk-stage-rail`'s reserved exclusive zone (`rail_w + margin`).
/// Never add `rail_w` again here — a crisp `6px` bridge gap places the menu right beside the tray
/// icon while centering along the rail axis and clamping strictly within monitor logical bounds.
pub(crate) fn compute_standalone_tray_menu_placement(
    edge: DockEdge,
    mon_w: i32,
    mon_h: i32,
    menu_w: i32,
    menu_h: i32,
    anchor_xy: Option<(i32, i32)>,
) -> StandaloneTrayMenuPlacement {
    const BRIDGE_GAP_PX: i32 = 6;
    const OUTER_MARGIN_PX: i32 = 8;

    let safe_w = mon_w.max(320);
    let safe_h = mon_h.max(240);
    let mw = menu_w.clamp(160, safe_w.saturating_sub(2 * OUTER_MARGIN_PX).max(160));
    let mh = menu_h.clamp(44, safe_h.saturating_sub(2 * OUTER_MARGIN_PX).max(44));
    let max_left = safe_w
        .saturating_sub(mw)
        .saturating_sub(OUTER_MARGIN_PX)
        .max(OUTER_MARGIN_PX);
    let max_top = safe_h
        .saturating_sub(mh)
        .saturating_sub(OUTER_MARGIN_PX)
        .max(OUTER_MARGIN_PX);

    match edge {
        DockEdge::Top => {
            let ax = anchor_xy
                .map(|(x, _)| x)
                .unwrap_or_else(|| safe_w.saturating_sub(mw / 2).saturating_sub(OUTER_MARGIN_PX));
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: true,
                anchor_right: false,
                margin_top: BRIDGE_GAP_PX,
                margin_bottom: 0,
                margin_left: ax.saturating_sub(mw / 2).clamp(OUTER_MARGIN_PX, max_left),
                margin_right: 0,
            }
        }
        DockEdge::Bottom => {
            let ax = anchor_xy
                .map(|(x, _)| x)
                .unwrap_or_else(|| safe_w.saturating_sub(mw / 2).saturating_sub(OUTER_MARGIN_PX));
            StandaloneTrayMenuPlacement {
                anchor_top: false,
                anchor_bottom: true,
                anchor_left: true,
                anchor_right: false,
                margin_top: 0,
                margin_bottom: BRIDGE_GAP_PX,
                margin_left: ax.saturating_sub(mw / 2).clamp(OUTER_MARGIN_PX, max_left),
                margin_right: 0,
            }
        }
        DockEdge::Left => {
            let ay = anchor_xy.map(|(_, y)| y).unwrap_or(120);
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: true,
                anchor_right: false,
                margin_top: ay.saturating_sub(18).clamp(OUTER_MARGIN_PX, max_top),
                margin_bottom: 0,
                margin_left: BRIDGE_GAP_PX,
                margin_right: 0,
            }
        }
        DockEdge::Right => {
            let ay = anchor_xy.map(|(_, y)| y).unwrap_or(120);
            StandaloneTrayMenuPlacement {
                anchor_top: true,
                anchor_bottom: false,
                anchor_left: false,
                anchor_right: true,
                margin_top: ay.saturating_sub(18).clamp(OUTER_MARGIN_PX, max_top),
                margin_bottom: 0,
                margin_left: 0,
                margin_right: BRIDGE_GAP_PX,
            }
        }
    }
}
