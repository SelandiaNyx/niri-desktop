//! `Micro-OSD` bottom-margin placement solver, frame-clock-safe unmap fading, and
//! `Priority::LOW` GL DMA-BUF / allocator reclaim scheduling.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use niridesk_ipc::DockEdge;

use crate::state::UiEvent;

pub(super) const OSD_TIMEOUT_MS: u64 = 1400;
pub(super) const OSD_EPHEMERAL_TIMEOUT_MS: u64 = 180;
pub(super) const OSD_RECLAIM_DELAY_MS: u64 = 350;
pub(super) const OSD_EPHEMERAL_RECLAIM_DELAY_MS: u64 = 150;
const OSD_RECLAIM_FRAME_RETRY_MS: u64 = 24;
const OSD_RECLAIM_MAX_FRAME_RETRIES: u8 = 12;

/// Compute bottom-center offset for `Micro-OSD` proportionally to active monitor height so the
/// pill breathes cleanly above the bottom edge from `720p` through `4K`.
pub(crate) fn compute_osd_bottom_margin(monitor_height_px: i32) -> i32 {
    ((f64::from(monitor_height_px.max(600))) * 0.06)
        .round()
        .clamp(44.0, 72.0) as i32
}

/// Compute Layer-Shell bottom margin for GTK4 `niridesk-osd` (`exclusive_zone = -1`),
/// adding docked Bottom-rail clearance when visible while keeping horizontal centering
/// unaffected by Left/Right rails.
pub(crate) fn compute_osd_bottom_margin_for_edge(
    monitor_height_px: i32,
    rail_edge: DockEdge,
    rail_visible: bool,
    rail_exclusive_zone_px: i32,
) -> i32 {
    let base = compute_osd_bottom_margin(monitor_height_px);
    if rail_edge == DockEdge::Bottom && rail_visible {
        base.saturating_add(rail_exclusive_zone_px.clamp(0, 256))
    } else {
        base
    }
}

fn schedule_osd_reclaim(
    win_weak: glib::WeakRef<gtk4::ApplicationWindow>,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    seq: u64,
    reclaim_delay_ms: u64,
    frame_retries: u8,
) {
    glib::source::timeout_add_local_full(
        Duration::from_millis(reclaim_delay_ms),
        glib::Priority::LOW,
        move || {
            if let Some(win) = win_weak.upgrade()
                && !active.get()
                && unmap_seq.get() == seq
                && !win.is_visible()
                && !win.is_mapped()
                && win.is_realized()
            {
                if crate::surfaces::surface_is_frame_preparing(&win) {
                    if frame_retries < OSD_RECLAIM_MAX_FRAME_RETRIES {
                        schedule_osd_reclaim(
                            win_weak.clone(),
                            Rc::clone(&active),
                            Rc::clone(&unmap_seq),
                            seq,
                            OSD_RECLAIM_FRAME_RETRY_MS,
                            frame_retries.saturating_add(1),
                        );
                    }
                    return glib::ControlFlow::Break;
                }
                let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
                crate::wayland_bridge::WaylandBlurManager::release_window_blur_if_bound(
                    win.upcast_ref(),
                );
                WidgetExt::unrealize(&win);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
                crate::daemon::schedule_coalesced_allocator_trim();
            }
            glib::ControlFlow::Break
        },
    );
}

pub(super) fn schedule_osd_unmap(
    win: gtk4::ApplicationWindow,
    active: Rc<Cell<bool>>,
    unmap_seq: Rc<Cell<u64>>,
    ui_tx: UnboundedSender<UiEvent>,
    fade_ms: u64,
    reclaim_delay_ms: u64,
) {
    active.set(false);
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    if fade_ms == 0 {
        let win_weak = win.downgrade();
        let active_done = Rc::clone(&active);
        let seq_done = Rc::clone(&unmap_seq);
        crate::surfaces::unmap_window_when_frame_idle(
            win,
            move || !active.get() && unmap_seq.get() == seq,
            move || {
                if let Some(win_done) = win_weak.upgrade() {
                    win_done.set_opacity(1.0);
                    let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                    schedule_osd_reclaim(
                        win_done.downgrade(),
                        active_done,
                        seq_done,
                        seq,
                        reclaim_delay_ms,
                        0,
                    );
                }
            },
        );
        return;
    }
    // Avoid calling `win.set_opacity(0.0)` before unmapping: on GTK4 Layer-Shell surfaces it
    // schedules a brand-new `GDK_FRAME_PREPARING` frame solely to paint an invisible surface.
    let win_weak = win.downgrade();
    glib::timeout_add_local_once(Duration::from_millis(fade_ms), move || {
        let Some(win) = win_weak.upgrade() else {
            return;
        };
        if !active.get() && unmap_seq.get() == seq {
            let win_done_weak = win.downgrade();
            let active_done = Rc::clone(&active);
            let seq_done = Rc::clone(&unmap_seq);
            crate::surfaces::unmap_window_when_frame_idle(
                win,
                move || !active.get() && unmap_seq.get() == seq,
                move || {
                    if let Some(win_done) = win_done_weak.upgrade() {
                        win_done.set_opacity(1.0);
                        let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                        schedule_osd_reclaim(
                            win_done.downgrade(),
                            active_done,
                            seq_done,
                            seq,
                            reclaim_delay_ms,
                            0,
                        );
                    }
                },
            );
        }
    });
}
