//! Offscreen GTK4 + pure-logic unit tests for the modularized `Spatial Rail` surface.
//!
//! ## What This Test Suite Verifies
//! - `layout_and_scroll`: `RailCellDims` vertical budgets, workspace/volume scroll stepping,
//!   scroll controller attachment, and 4-edge/3-width reflow invariants.
//! - `pills_and_reflow`: wireless peripheral battery pill thresholds/copy/reflow, floating island
//!   app capacity scaling (`720p..=4K`), and live `FloatingIslands <-> UnifiedSpine` reparenting.
//! - `focus_and_configurable`: brightness scroll clamping, activity capsule signature, micro
//!   status pills, Focus Timer Rail pill lifecycle, and configurable Rail layout ordering/capsules.

use gio::prelude::*;
use gtk4::prelude::*;

mod focus_and_configurable;
mod layout_and_scroll;
mod pills_and_reflow;

pub(super) fn find_scroll_controller(
    widget: &impl IsA<gtk4::Widget>,
    required_flags: gtk4::EventControllerScrollFlags,
) -> Option<gtk4::EventControllerScroll> {
    let ctrls = widget.as_ref().observe_controllers();
    for idx in 0..ctrls.n_items() {
        if let Some(obj) = ctrls.item(idx)
            && let Ok(scroll) = obj.downcast::<gtk4::EventControllerScroll>()
            && scroll.flags().contains(required_flags)
        {
            return Some(scroll);
        }
    }
    None
}
