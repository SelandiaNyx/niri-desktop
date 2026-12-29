//! Frame-clock-aware deferred offscreen unmap, `pending_unmaps` generation tracking, next-idle
//! empty `wl_region` click-through masking, deferred `WidgetExt::unrealize`, GL DMA-BUF
//! reclamation, and coalesced `malloc_trim(0)`.
//!
//! All callbacks hold `Rc::downgrade` (`Weak`) references so dropping `ShellCoordinator` cancels
//! pending work cleanly without leaking or panicking.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};

use crate::daemon::ShellCoordinator;
use crate::daemon::reclaim_budget::schedule_coalesced_allocator_trim;
use crate::daemon::stage_rail_bridge::{
    overlay_retire_unrealize_delay, should_unrealize_overlay_on_retire,
};
use crate::surfaces::{surface_has_incomplete_frame, surface_is_frame_preparing};
use crate::wayland_bridge::apply_empty_input_region;

use super::policy::{
    BURST_UNMAP_RETRY_DELAY, BURST_UNREALIZE_RETRY_DELAY, DEFAULT_UNMAP_DELAY,
    FRAME_WAIT_RETRY_DELAY, FrameWaitDecision, UnrealizeStepDecision, decide_frame_wait,
    decide_unrealize_step, is_pending_unmap_active, is_surface_burst_active,
    should_clear_pending_seq, should_retry_burst_unmap,
};

impl ShellCoordinator {
    /// Return `true` when `key` is already retired and has an active deferred unmap pending for
    /// its current `surface_unmap_seq` generation.
    pub(in crate::daemon) fn has_pending_unmap(&self, key: &'static str) -> bool {
        is_pending_unmap_active(
            self.pending_unmaps.get(key).copied(),
            self.surface_unmap_seq.get(key).copied(),
            self.is_surface_key_open(key),
        )
    }

    pub(in crate::daemon) fn schedule_deferred_unmap(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
    ) {
        Self::schedule_deferred_unmap_with_delay(
            rc_self,
            key,
            seq,
            win,
            DEFAULT_UNMAP_DELAY,
        );
    }

    pub(in crate::daemon) fn schedule_deferred_unmap_with_delay(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        initial_delay: Duration,
    ) {
        rc_self.borrow_mut().pending_unmaps.insert(key, seq);
        // Defer empty `wl_region` click-through mask to the next main-loop idle turn so tight
        // synchronous toggle bursts never flood `libwayland-client`'s outgoing buffer (`EAGAIN`).
        let weak_idle = Rc::downgrade(rc_self);
        let win_idle = win.clone();
        glib::idle_add_local_once(move || {
            let Some(strong) = weak_idle.upgrade() else {
                return;
            };
            let mut guard = strong.borrow_mut();
            if !guard.is_surface_key_open(key)
                && guard.surface_unmap_seq.get(key).copied() == Some(seq)
                && win_idle.is_visible()
                && guard.input_region_cleared.insert(key)
            {
                apply_empty_input_region(&win_idle);
            }
        });
        Self::schedule_deferred_unmap_step(rc_self, key, seq, win, initial_delay, 0, 0);
    }

    fn schedule_deferred_unmap_step(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        delay: Duration,
        burst_retries: u8,
        frame_wait_retries: u8,
    ) {
        let weak = Rc::downgrade(rc_self);
        glib::timeout_add_local_once(delay, move || {
            let Some(strong) = weak.upgrade() else {
                return;
            };
            let (still_stale, burst_active) = {
                let guard = strong.borrow();
                let stale = !guard.is_surface_key_open(key)
                    && guard.surface_unmap_seq.get(key).copied() == Some(seq);
                let active = is_surface_burst_active(
                    guard.surface_burst_active,
                    guard.last_surface_transition.map(|t| t.elapsed()),
                );
                (stale, active)
            };
            if !still_stale {
                let mut guard = strong.borrow_mut();
                if should_clear_pending_seq(guard.pending_unmaps.get(key).copied(), seq) {
                    guard.pending_unmaps.remove(key);
                }
                return;
            }
            if should_retry_burst_unmap(burst_active, burst_retries) {
                Self::schedule_deferred_unmap_step(
                    &strong,
                    key,
                    seq,
                    win,
                    BURST_UNMAP_RETRY_DELAY,
                    burst_retries.saturating_add(1),
                    frame_wait_retries,
                );
                return;
            }
            let preparing = surface_is_frame_preparing(&win);
            let incomplete = preparing || surface_has_incomplete_frame(&win);
            let is_mapped = win.is_mapped();
            match decide_frame_wait(is_mapped, preparing, incomplete, frame_wait_retries) {
                FrameWaitDecision::Retry => {
                    Self::schedule_deferred_unmap_step(
                        &strong,
                        key,
                        seq,
                        win,
                        FRAME_WAIT_RETRY_DELAY,
                        burst_retries,
                        frame_wait_retries.saturating_add(1),
                    );
                    return;
                }
                FrameWaitDecision::UnmapNow {
                    forced_preparing_ceiling,
                } => {
                    if forced_preparing_ceiling {
                        tracing::warn!(
                            surface = key,
                            retries = frame_wait_retries,
                            "forcing deferred unmap after GDK_FRAME_PREPARING retry ceiling"
                        );
                    }
                }
            }
            if crate::wayland_bridge::layer_shell_supported() && win.keyboard_mode() != KeyboardMode::None {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            crate::surfaces::disarm_window_tooltip_query(&win);
            win.set_visible(false);
            win.set_opacity(1.0);
            // Leave `can_target` false while unmapped; `present_layer_surface` unconditionally
            // restores `win.set_can_target(true)` before re-mapping so GTK4 never synthesizes
            // crossing events against a detached/null `GdkSurface` (`GDK_IS_SURFACE`).
            let mut guard = strong.borrow_mut();
            if should_clear_pending_seq(guard.pending_unmaps.get(key).copied(), seq) {
                guard.pending_unmaps.remove(key);
            }
            if guard.input_region_cleared.remove(key)
                && let Some(surf) = win.surface()
            {
                surf.set_input_region(None);
            }
            let residence_policy = guard.residence_policy;
            drop(guard);

            // Reclaim hidden overlay Mesa EGL / Vulkan swapchain / DMA-BUF buffers according to
            // the active `StageUiResidencePolicy` (`UltraLowLatency` keeps primary overlays warm;
            // `BalancedResident` unrealizes after 350ms; `EcoOnDemand` unrealizes after 120ms),
            // deferring teardown while a rapid surface toggle burst is still active.
            if should_unrealize_overlay_on_retire(residence_policy, key) {
                let reclaim_delay = overlay_retire_unrealize_delay(residence_policy);
                Self::schedule_deferred_unrealize_step(
                    &strong,
                    key,
                    seq,
                    win.clone(),
                    reclaim_delay,
                    0,
                );
            }
        });
    }

    fn schedule_deferred_unrealize_step(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win_reclaim: gtk4::ApplicationWindow,
        delay: Duration,
        burst_retries: u8,
    ) {
        let weak_reclaim = Rc::downgrade(rc_self);
        glib::source::timeout_add_local_full(delay, glib::Priority::LOW, move || {
            let Some(s) = weak_reclaim.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let decision = {
                let mut g = s.borrow_mut();
                let ok = should_unrealize_overlay_on_retire(g.residence_policy, key)
                    && !g.is_surface_key_open(key)
                    && g.surface_unmap_seq.get(key).copied() == Some(seq)
                    && !win_reclaim.is_visible()
                    && !win_reclaim.is_mapped()
                    && win_reclaim.is_realized();
                let active = is_surface_burst_active(
                    g.surface_burst_active,
                    g.last_surface_transition.map(|t| t.elapsed()),
                );
                let step = decide_unrealize_step(ok, active, burst_retries);
                if step == UnrealizeStepDecision::UnrealizeNow
                    && let Some(ref mut mgr) = g.blur_mgr
                {
                    mgr.release_window_blur(win_reclaim.upcast_ref());
                }
                step
            };
            match decision {
                UnrealizeStepDecision::Skip => {}
                UnrealizeStepDecision::RetryBurst => {
                    Self::schedule_deferred_unrealize_step(
                        &s,
                        key,
                        seq,
                        win_reclaim.clone(),
                        BURST_UNREALIZE_RETRY_DELAY,
                        burst_retries.saturating_add(1),
                    );
                }
                UnrealizeStepDecision::UnrealizeNow => {
                    let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win_reclaim);
                    WidgetExt::unrealize(&win_reclaim);
                    if was_gl {
                        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                    }
                    schedule_coalesced_allocator_trim();
                }
            }
            glib::ControlFlow::Break
        });
    }
}
