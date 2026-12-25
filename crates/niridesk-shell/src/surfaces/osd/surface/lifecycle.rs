//! Cycle-free `WeakRef` auto-hide timer arming, immediate cancellation, and timing helpers
//! for `MicroOsdSurface`.
//!
//! - **Owns**: Ephemeral vs. persistent fade/reclaim timing calculation, cancelling pending
//!   `glib::SourceId` timers, presenting the layer window with an explicit empty `0×0` input
//!   region, and arming the auto-hide timeout.
//! - **Does NOT own**: Deferred DMA-BUF reclaim and frame-idle unmap (`../reclaim.rs`).
//! - **Safety boundaries**: The auto-hide timeout closure captures only `glib::WeakRef` and
//!   `std::rc::Weak` handles to the window, active/seq cells, and timer slot so tearing down or
//!   dropping the OSD never triggers a strong reference cycle or keeps destroyed widgets alive.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

use super::MicroOsdSurface;
use crate::state::UiEvent;
use crate::surfaces::osd::reclaim::{
    OSD_EPHEMERAL_RECLAIM_DELAY_MS, OSD_RECLAIM_DELAY_MS, schedule_osd_unmap,
};
use crate::wayland_bridge::apply_empty_input_region;

/// Compute fade-out duration before unmapping (`0ms` for ephemeral probes or reduced motion).
pub(super) const fn unmap_fade_ms(ephemeral: bool, reduced_motion: bool) -> u64 {
    if ephemeral || reduced_motion {
        0
    } else {
        120
    }
}

/// Compute delayed GL DMA-BUF reclaim interval after unmapping.
pub(super) const fn reclaim_delay_ms(ephemeral: bool) -> u64 {
    if ephemeral {
        OSD_EPHEMERAL_RECLAIM_DELAY_MS
    } else {
        OSD_RECLAIM_DELAY_MS
    }
}

/// Remove and clear any armed auto-hide timer handle.
pub(super) fn cancel_hide_timer(slot: &RefCell<Option<glib::SourceId>>) {
    if let Some(src) = slot.borrow_mut().take() {
        src.remove();
    }
}

/// Cancel the active hide timer and immediately trigger a frame-clock-safe unmap.
pub(super) fn hide_immediately(surface: &MicroOsdSurface) {
    cancel_hide_timer(&surface.hide_timer);
    schedule_osd_unmap(
        surface.window.clone(),
        Rc::clone(&surface.active),
        Rc::clone(&surface.unmap_seq),
        surface.ui_tx.clone(),
        unmap_fade_ms(surface.ephemeral, surface.reduced_motion.get()),
        reclaim_delay_ms(surface.ephemeral),
    );
}

/// Reveal the OSD window with an exact `0×0` click-through input region and coalesce its
/// auto-hide timer using weak references to prevent widget/slot reference cycles.
pub(super) fn present_and_arm_hide(surface: &MicroOsdSurface) {
    surface.active.set(true);
    surface
        .unmap_seq
        .set(surface.unmap_seq.get().wrapping_add(1));
    surface.window.set_opacity(1.0);
    if !surface.window.is_visible() {
        surface.window.set_visible(true);
        // Re-apply on every transition back to visible so compositor commits never inherit a
        // non-empty default input region and intercept pointer events underneath the pill.
        apply_empty_input_region(&surface.window);
        let _ = surface.ui_tx.send(UiEvent::SyncCompositorBlur);
    }

    cancel_hide_timer(&surface.hide_timer);

    // Downgrade all GTK and Rc handles so an armed timer cannot keep a dropped OSD surface or
    // its ApplicationWindow alive in a strong cycle.
    let win_weak = surface.window.downgrade();
    let active_weak = Rc::downgrade(&surface.active);
    let seq_weak = Rc::downgrade(&surface.unmap_seq);
    let slot_weak = Rc::downgrade(&surface.hide_timer);
    let tx_ref = surface.ui_tx.clone();
    let timeout_ms = surface.timeout_ms;
    let fade_ms = unmap_fade_ms(surface.ephemeral, surface.reduced_motion.get());
    let reclaim_ms = reclaim_delay_ms(surface.ephemeral);

    let src = glib::timeout_add_local(Duration::from_millis(timeout_ms), move || {
        // Clear the slot before returning Break so later callers never hold a dead SourceId.
        if let Some(slot) = slot_weak.upgrade() {
            *slot.borrow_mut() = None;
        }
        if let (Some(win), Some(active), Some(seq)) = (
            win_weak.upgrade(),
            active_weak.upgrade(),
            seq_weak.upgrade(),
        ) {
            schedule_osd_unmap(win, active, seq, tx_ref.clone(), fade_ms, reclaim_ms);
        }
        glib::ControlFlow::Break
    });
    *surface.hide_timer.borrow_mut() = Some(src);
}
