//! GTK4 `MicroOsdSurface` thin facade uniting widget construction, payload presentation,
//! and cycle-free `WeakRef` auto-hide lifecycle management.
//!
//! - **Owns**: The public [`MicroOsdSurface`] handle, its field invariants, and `Drop` cleanup.
//! - **Submodules**:
//!   - `build`: layer-shell window (`Layer::Overlay`, `KeyboardMode::None`, `0×0` click-through
//!     guard), pill widget tree, swatch draw closure, monitor margin sync, and prewarm samples.
//!   - `present`: pure single-language view-model projection matching `stage_projection` plus
//!     widget application and semantic volume tone CSS class toggling.
//!   - `lifecycle`: ephemeral/reduced-motion timing constants, `WeakRef` auto-hide timer arming,
//!     and immediate cancellation / frame-idle unmap delegation.
//!   - `tests`: Stage fallback parity, `Custom` non-finite progress, click-through, and timer tests.
//! - **Does NOT own**: `StageOsdState` projection (`../stage_projection.rs`) or DMA-BUF reclaim
//!   scheduling (`../reclaim.rs`).
//! - **Safety boundaries**: Zero `unsafe` blocks, zero production `.unwrap()`/`.expect()`, and
//!   all armed hide timers downgrade widget/slot handles so no strong reference cycle persists.

mod build;
mod lifecycle;
mod present;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, OsdPayload, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::reclaim::{OSD_EPHEMERAL_TIMEOUT_MS, OSD_TIMEOUT_MS};
use crate::state::UiEvent;

/// Click-through, non-focus-stealing GTK4 fallback pill for `niridesk-osd`.
pub struct MicroOsdSurface {
    pub window: gtk4::ApplicationWindow,
    pub(super) pill: gtk4::Box,
    pub(super) icon_image: gtk4::Image,
    pub(super) swatch_dot: gtk4::DrawingArea,
    pub(super) swatch_rgb: Rc<Cell<(f64, f64, f64)>>,
    pub(super) title_label: gtk4::Label,
    pub(super) level_bar: gtk4::LevelBar,
    pub(super) value_label: gtk4::Label,
    pub(super) locale: Cell<UiLocale>,
    pub(super) rail_edge: Cell<DockEdge>,
    pub(super) rail_visible: Cell<bool>,
    pub(super) rail_exclusive_zone_px: Cell<i32>,
    pub(super) ephemeral: bool,
    pub(super) reduced_motion: Rc<Cell<bool>>,
    pub(super) timeout_ms: u64,
    pub(super) active: Rc<Cell<bool>>,
    pub(super) unmap_seq: Rc<Cell<u64>>,
    pub(super) hide_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pub(super) ui_tx: UnboundedSender<UiEvent>,
}

impl MicroOsdSurface {
    pub fn new(
        app: &gtk4::Application,
        ephemeral: bool,
        locale: UiLocale,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let widgets = build::build_osd_widgets(app, locale);
        Self {
            window: widgets.window,
            pill: widgets.pill,
            icon_image: widgets.icon_image,
            swatch_dot: widgets.swatch_dot,
            swatch_rgb: widgets.swatch_rgb,
            title_label: widgets.title_label,
            level_bar: widgets.level_bar,
            value_label: widgets.value_label,
            locale: Cell::new(locale),
            rail_edge: Cell::new(DockEdge::Left),
            rail_visible: Cell::new(true),
            rail_exclusive_zone_px: Cell::new(0),
            ephemeral,
            reduced_motion: Rc::new(Cell::new(false)),
            timeout_ms: if ephemeral {
                OSD_EPHEMERAL_TIMEOUT_MS
            } else {
                OSD_TIMEOUT_MS
            },
            active: Rc::new(Cell::new(false)),
            unmap_seq: Rc::new(Cell::new(0)),
            hide_timer: Rc::new(RefCell::new(None)),
            ui_tx,
        }
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
    }

    /// Re-synchronize `Micro-OSD` bottom offset to the active monitor height and rail clearance.
    pub fn sync_monitor_placement(&self) {
        build::sync_monitor_margin(
            &self.window,
            self.rail_edge.get(),
            self.rail_visible.get(),
            self.rail_exclusive_zone_px.get(),
        );
    }

    /// Update docked-rail clearance metadata so `exclusive_zone = -1` clears a visible Bottom rail.
    pub fn sync_rail_clearance(
        &self,
        rail_edge: DockEdge,
        rail_visible: bool,
        rail_exclusive_zone_px: i32,
    ) {
        self.rail_edge.set(rail_edge);
        self.rail_visible.set(rail_visible);
        self.rail_exclusive_zone_px.set(rail_exclusive_zone_px);
        self.sync_monitor_placement();
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk OSD 提示", "NiriDesk Micro-OSD")));
        if !self.is_active() {
            self.title_label
                .set_text(tr(loc, "音频输出", "Audio Output"));
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Populate or reset sample widgets during startup prewarm without arming hide timers or IPC.
    pub(crate) fn set_prewarm_sample(&self, active: bool) {
        build::apply_prewarm_sample(self, active);
    }

    /// Immediately cancel any armed auto-hide timer and schedule a frame-clock-safe unmap.
    pub fn hide_immediately(&self) {
        lifecycle::hide_immediately(self);
    }

    /// Display a crisp, non-focus-stealing confirmation pill after a Desktop Mode apply or Undo.
    pub fn show_desktop_mode(&self, mode_key: &str, locale: UiLocale) {
        let vm = present::resolve_desktop_mode_view_model(mode_key, locale);
        present::apply_view_model(self, &vm);
        lifecycle::present_and_arm_hide(self);
    }

    /// Show or update the click-through Micro-OSD pill without touching keyboard/pointer focus.
    pub fn show_payload(&self, payload: &OsdPayload) {
        let vm = present::resolve_payload_view_model(payload, self.locale.get());
        present::apply_view_model(self, &vm);
        lifecycle::present_and_arm_hide(self);
    }
}

impl Drop for MicroOsdSurface {
    fn drop(&mut self) {
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        lifecycle::cancel_hide_timer(&self.hide_timer);
    }
}
