//! Frame-clock-safe unmap fade (`120ms`) and delayed `unrealize` (`350ms`) DMA-BUF reclaim for
//! `ToastOverlaySurface`.
//!
//! - **What this file owns**: [`schedule_toast_unmap`] and `schedule_toast_reclaim`.
//! - **Does NOT own**: Toast queue management (`mod.rs`) or card construction (`card_builder.rs`).
//! - **Safety boundaries**: Uses `glib::WeakRef<gtk4::ApplicationWindow>` in deferred timers so
//!   pending fade/reclaim callbacks never pin destroyed windows alive.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use super::ToastItem;
use crate::state::UiEvent;

const TOAST_RECLAIM_DELAY_MS: u64 = 350;
const TOAST_RECLAIM_FRAME_RETRY_MS: u64 = 24;
const TOAST_RECLAIM_MAX_FRAME_RETRIES: u8 = 12;

fn schedule_toast_reclaim(
    win_weak: glib::WeakRef<gtk4::ApplicationWindow>,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    unmap_seq: Rc<Cell<u64>>,
    seq: u64,
    delay_ms: u64,
    frame_retries: u8,
) {
    glib::source::timeout_add_local_full(
        Duration::from_millis(delay_ms),
        glib::Priority::LOW,
        move || {
            if let Some(win) = win_weak.upgrade()
                && items.borrow().is_empty()
                && unmap_seq.get() == seq
                && !win.is_visible()
                && !win.is_mapped()
                && win.is_realized()
            {
                if crate::surfaces::surface_is_frame_preparing(&win) {
                    if frame_retries < TOAST_RECLAIM_MAX_FRAME_RETRIES {
                        schedule_toast_reclaim(
                            win_weak.clone(),
                            Rc::clone(&items),
                            Rc::clone(&unmap_seq),
                            seq,
                            TOAST_RECLAIM_FRAME_RETRY_MS,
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

pub(super) fn schedule_toast_unmap(
    win: gtk4::ApplicationWindow,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    unmap_seq: Rc<Cell<u64>>,
    hovered: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
    fade_ms: u64,
) {
    hovered.set(false);
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    if fade_ms == 0 {
        let win_weak = win.downgrade();
        let items_done = Rc::clone(&items);
        let seq_done = Rc::clone(&unmap_seq);
        crate::surfaces::unmap_window_when_frame_idle(
            win,
            move || items.borrow().is_empty() && unmap_seq.get() == seq,
            move || {
                if let Some(win_done) = win_weak.upgrade() {
                    win_done.set_opacity(1.0);
                    let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                    schedule_toast_reclaim(
                        win_done.downgrade(),
                        items_done,
                        seq_done,
                        seq,
                        TOAST_RECLAIM_DELAY_MS,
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
        if items.borrow().is_empty() && unmap_seq.get() == seq {
            hovered.set(false);
            let win_done_weak = win.downgrade();
            let items_done = Rc::clone(&items);
            let seq_done = Rc::clone(&unmap_seq);
            crate::surfaces::unmap_window_when_frame_idle(
                win,
                move || items.borrow().is_empty() && unmap_seq.get() == seq,
                move || {
                    if let Some(win_done) = win_done_weak.upgrade() {
                        win_done.set_opacity(1.0);
                        let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                        schedule_toast_reclaim(
                            win_done.downgrade(),
                            items_done,
                            seq_done,
                            seq,
                            TOAST_RECLAIM_DELAY_MS,
                            0,
                        );
                    }
                },
            );
        }
    });
}
