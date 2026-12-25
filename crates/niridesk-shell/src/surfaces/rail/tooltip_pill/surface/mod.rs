//! Wayland Layer-Shell hover tooltip pill surface facade, shared geometry/timing constants,
//! and `RailTooltipSurface` lifecycle struct with timer teardown on `Drop`.
//!
//! - **Owns**: `TOOLTIP_*` shared constants, `RailTooltipSurface` struct definition + `Drop`,
//!   and submodule re-exports (`lifecycle`, `presentation`, `layout`, `tests`).
//! - **Does NOT own**: Tooltip text identity resolvers (`identity`, `stage_resolve`).
//! - **Fault-isolation & focus invariants**: Strictly `KeyboardMode::None` +
//!   `install_click_through_guard` + `can_target(false)`.

mod layout;
mod lifecycle;
mod presentation;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use niridesk_ipc::DockEdge;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

pub(crate) use self::layout::{
    compute_tooltip_margins, estimate_tooltip_width_px_rich, format_gtk4_fallback_tooltip,
};
pub(super) use self::layout::format_rate_short;
pub(super) use self::presentation::apply_tooltip_presentation;
pub(crate) use self::presentation::build_stage_tooltip_state;

/// Initial hover dwell before surfacing a tooltip from idle (`200ms` prevents casual pass-through flicker).
pub(super) const TOOLTIP_SHOW_DELAY_MS: u64 = 200;
/// Gap between the optical rail's exclusive zone edge and the tooltip pill (`px`).
///
/// IMPORTANT: Because `niridesk-rail-tooltip` uses `Layer::Overlay` with `exclusive_zone = 0`,
/// Niri already offsets it past `niridesk-stage-rail`'s exclusive zone (`rail_w + margin`), just
/// like `niridesk-tray-menu` (`sni_tray_ui.rs`). Never add `rail_w` again here.
pub(super) const TOOLTIP_RAIL_GAP_PX: i32 = 6;
/// Screen-edge safety margin preventing clipping at monitor corners (`px`).
pub(super) const TOOLTIP_EDGE_CLAMP_PX: i32 = 8;

/// Lightweight click-through 2-line semantic hover tooltip surface paired with `niridesk-stage --role full`.
pub struct RailTooltipSurface {
    pub window: gtk4::ApplicationWindow,
    pub(super) pill: gtk4::Box,
    pub(super) primary_label: gtk4::Label,
    pub(super) tech_id_badge: gtk4::Label,
    pub(super) secondary_label: gtk4::Label,
    pending_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hover_gen: Rc<Cell<u64>>,
    visible_now: Rc<Cell<bool>>,
    last_active_at: Rc<Cell<Option<Instant>>>,
    pub(super) last_edge: Rc<Cell<DockEdge>>,
    stage_delegated: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl Drop for RailTooltipSurface {
    fn drop(&mut self) {
        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
    }
}
