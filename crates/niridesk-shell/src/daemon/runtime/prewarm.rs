//! Startup Mesa EGL `/dmabuf:` double-buffer allocation & GSK shader/texture prewarm pipeline.
//!
//! ## What This Module Owns
//! - [`ArmedSurfacePaint`]: weak-ref-backed one-shot listener on a window's `gdk4::FrameClock`
//!   `after-paint` signal with a bounded timeout and `Drop`-time cleanup of signal/timer handles.
//! - [`prewarm_overlay_surfaces_async`]: briefly maps inactive overlay layer-shell windows at
//!   near-zero opacity (`KeyboardMode::None`), pre-rasterizes Omni-Ray desktop app icons, waits
//!   until Wayland frames settle (preventing `GDK_FRAME_PREPARING` deadlocks), hides them again,
//!   and triggers `trim_allocator_memory()`.
//!
//! ## What This Module Does NOT Own
//! - Permanent surface visibility transitions (`surfaces_lifecycle`) or compositor blur rules.
//!
//! ## Safety & Lifecycle Invariants
//! - All `FrameClock` references inside signal closures use `glib::WeakRef` so dropping or
//!   cancelling the future never leaks a `FrameClock -> closure -> FrameClock` reference cycle.
//! - Prewarm wait timeouts are clamped to `[MIN_PREWARM_WAIT_MS, MAX_PREWARM_WAIT_MS]`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use tokio::sync::oneshot;

use crate::daemon::ShellCoordinator;
use crate::daemon::reclaim_budget::trim_allocator_memory;
use crate::surfaces::{
    surface_has_incomplete_frame, surface_is_frame_preparing, unmap_window_when_frame_idle,
};

/// Minimum wait bound (ms) for a single overlay surface's initial prewarm paint.
pub(super) const MIN_PREWARM_WAIT_MS: u64 = 16;
/// Maximum wait bound (ms) preventing a stalled compositor from blocking daemon IPC startup.
pub(super) const MAX_PREWARM_WAIT_MS: u64 = 5_000;

/// Clamp a prewarm `after-paint` wait timeout into the safe startup window.
pub(super) fn clamp_prewarm_timeout_ms(timeout_ms: u64) -> u64 {
    timeout_ms.clamp(MIN_PREWARM_WAIT_MS, MAX_PREWARM_WAIT_MS)
}

/// Remove a GLib timeout source only if it is still registered in the default `MainContext`.
fn remove_source_if_live(source_id: &mut Option<glib::SourceId>) {
    if let Some(id) = source_id.take()
        && glib::MainContext::default().find_source_by_id(&id).is_some()
    {
        id.remove();
    }
}

struct ArmedSurfacePaint {
    fc: glib::WeakRef<gdk4::FrameClock>,
    sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>>,
    tx_cell: Rc<RefCell<Option<oneshot::Sender<()>>>>,
    rx: Option<oneshot::Receiver<()>>,
    timeout_src: Option<glib::SourceId>,
}

impl Drop for ArmedSurfacePaint {
    fn drop(&mut self) {
        if let (Some(sid), Some(fc)) = (self.sig_slot.borrow_mut().take(), self.fc.upgrade()) {
            fc.disconnect(sid);
        }
        remove_source_if_live(&mut self.timeout_src);
    }
}

impl ArmedSurfacePaint {
    async fn wait(mut self, timeout_ms: u64) {
        let clamped_ms = clamp_prewarm_timeout_ms(timeout_ms);
        let tx_cell = Rc::clone(&self.tx_cell);
        self.timeout_src = Some(glib::timeout_add_local_once(
            Duration::from_millis(clamped_ms),
            move || {
                if let Some(tx) = tx_cell.borrow_mut().take() {
                    let _ = tx.send(());
                }
            },
        ));
        if let Some(rx) = self.rx.take() {
            let _ = rx.await;
        }
        // `Drop` disconnects any lingering `after-paint` handler and cancels the timeout if live.
    }
}

fn arm_surface_after_paint(win: &gtk4::ApplicationWindow) -> Option<ArmedSurfacePaint> {
    let fc = win.frame_clock()?;
    let fc_weak = fc.downgrade();
    let (paint_tx, rx) = oneshot::channel::<()>();
    let tx_cell = Rc::new(RefCell::new(Some(paint_tx)));
    let tx_cb = Rc::clone(&tx_cell);
    let sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let sig_slot_cb = Rc::clone(&sig_slot);
    let fc_cb = fc.downgrade();
    let id = fc.connect_after_paint(move |_| {
        if let Some(tx) = tx_cb.borrow_mut().take() {
            let _ = tx.send(());
        }
        if let (Some(sid), Some(strong_fc)) = (sig_slot_cb.borrow_mut().take(), fc_cb.upgrade()) {
            strong_fc.disconnect(sid);
        }
    });
    *sig_slot.borrow_mut() = Some(id);
    Some(ArmedSurfacePaint {
        fc: fc_weak,
        sig_slot,
        tx_cell,
        rx: Some(rx),
        timeout_src: None,
    })
}

async fn await_armed_surface_paint(armed: Option<ArmedSurfacePaint>, timeout_ms: u64) {
    if let Some(handle) = armed {
        handle.wait(timeout_ms).await;
    }
}

/// Borrow the 10 prewarmed overlay surfaces alongside their canonical keys and active states.
fn overlay_window_entries(
    guard: &ShellCoordinator,
) -> [(&'static str, &gtk4::ApplicationWindow, bool); 10] {
    [
        (
            "niridesk-deck",
            &guard.quick_deck.window,
            guard.is_quick_deck_open(),
        ),
        (
            "niridesk-island",
            &guard.dynamic_island.window,
            guard.is_dynamic_island_open(),
        ),
        (
            "niridesk-omniray",
            &guard.omniray.window,
            guard.is_omniray_open(),
        ),
        (
            "niridesk-notifications",
            &guard.notif_drawer.window,
            guard.is_notif_drawer_open(),
        ),
        (
            "niridesk-ai",
            &guard.ai_drawer.window,
            guard.is_ai_drawer_open(),
        ),
        (
            "niridesk-power",
            &guard.power.window,
            guard.is_power_open(),
        ),
        ("niridesk-osd", &guard.osd.window, guard.osd.is_active()),
        (
            "niridesk-toast",
            &guard.toast.window,
            guard.toast.is_active(),
        ),
        (
            "niridesk-polkit",
            &guard.polkit.window,
            guard.is_polkit_open(),
        ),
        (
            "niridesk-passkey",
            &guard.passkey.window,
            guard.is_passkey_open(),
        ),
    ]
}

/// Pre-allocate Mesa EGL `/dmabuf:` double-buffers & warm GSK shaders for all overlay windows
/// invisibly (`opacity = 0.01`, `KeyboardMode::None` while hidden) once at daemon startup.
pub(super) async fn prewarm_overlay_surfaces_async(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let layer_supported = gtk4_layer_shell::is_supported();
    let (armed_paints, prewarmed_toast, prewarmed_notif, prewarmed_osd) = {
        let mut guard = rc_coord.borrow_mut();
        if guard.ai_drawer_dirty {
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer_dirty = false;
        }
        let prewarmed_toast = !guard.toast.is_active();
        if prewarmed_toast {
            guard.toast.set_prewarm_glyph_sample(true);
            guard.toast.window.set_size_request(360, 48);
        }
        let prewarmed_notif = !guard.is_notif_drawer_open();
        if prewarmed_notif {
            guard.notif_drawer.set_prewarm_card_sample(true);
        }
        let prewarmed_osd = !guard.osd.is_active();
        if prewarmed_osd {
            guard.osd.set_prewarm_sample(true);
        }
        for (_, win, active) in overlay_window_entries(&guard) {
            if active || win.is_visible() {
                continue;
            }
            win.set_opacity(0.01);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(true);
            win.queue_draw();
        }
        // Arm frame clocks AFTER `win.set_visible(true)` so each `GdkSurface` is realized and
        // `win.frame_clock()` is guaranteed to be `Some`. Also pre-rasterize desktop app icons
        // into compact 48×48 textures once `omniray`'s `GskRenderer` exists so scrolling or filtering
        // in Stage 2 never decodes 512×512 PNGs / complex SVGs mid-frame.
        if !guard.is_omniray_open() {
            guard.omniray.prewarm_app_icons(&guard.model.desktop_apps);
            guard.omniray.invalidate_render_cache();
            guard.omniray.refresh_results(&guard.model);
        }
        (
            vec![
                (2000_u64, arm_surface_after_paint(&guard.notif_drawer.window)),
                (500, arm_surface_after_paint(&guard.ai_drawer.window)),
                (500, arm_surface_after_paint(&guard.quick_deck.window)),
                (350, arm_surface_after_paint(&guard.dynamic_island.window)),
                (500, arm_surface_after_paint(&guard.toast.window)),
                (500, arm_surface_after_paint(&guard.omniray.window)),
                (300, arm_surface_after_paint(&guard.osd.window)),
                (300, arm_surface_after_paint(&guard.power.window)),
                (300, arm_surface_after_paint(&guard.polkit.window)),
                (300, arm_surface_after_paint(&guard.passkey.window)),
            ],
            prewarmed_toast,
            prewarmed_notif,
            prewarmed_osd,
        )
    };

    // Wait for initial Wayland `configure` + first GL frame paint across all prewarmed overlay
    // surfaces (`rail` + `deck` + `omni` + `ai` initial EGL/Pango setup runs in parallel on the
    // compositor, so awaiting each armed `after-paint` signal completes rapidly once rendered).
    for (timeout_ms, armed) in armed_paints {
        await_armed_surface_paint(armed, timeout_ms).await;
    }
    glib::timeout_future(Duration::from_millis(24)).await;
    for (wait_ms, tick_opacity) in [
        (16_u64, 0.02_f64),
        (16, 0.03),
        (16, 0.02),
        (24, 0.01),
    ] {
        {
            let guard = rc_coord.borrow();
            for (_, win, active) in overlay_window_entries(&guard) {
                if active || !win.is_visible() {
                    continue;
                }
                win.set_opacity(tick_opacity);
                win.queue_draw();
            }
            guard.rail.queue_draw_all();
        }
        glib::timeout_future(Duration::from_millis(wait_ms)).await;
    }
    {
        let guard = rc_coord.borrow();
        // Always clear prewarm `size_request` lock-in even if a live toast/OSD became active mid-await.
        if prewarmed_toast {
            guard.toast.window.set_size_request(-1, -1);
            if !guard.toast.is_active() {
                guard.toast.set_prewarm_glyph_sample(false);
            }
        }
        if prewarmed_notif && !guard.is_notif_drawer_open() {
            guard.notif_drawer.set_prewarm_card_sample(false);
        }
        if prewarmed_osd && !guard.osd.is_active() {
            guard.osd.set_prewarm_sample(false);
        }
        for (_, win, active) in overlay_window_entries(&guard) {
            if active || !win.is_visible() {
                continue;
            }
            win.set_opacity(0.0);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
        }
    }
    glib::timeout_future(Duration::from_millis(48)).await;

    // Wait until every inactive prewarmed surface finishes its Wayland frame before hiding
    // (`set_visible(false)`), preventing mid-frame `GDK_FRAME_PREPARING` / Mesa EGL deadlocks.
    for step in 0..25_u8 {
        let mut any_incomplete = false;
        {
            let guard = rc_coord.borrow();
            for (key, win, active) in overlay_window_entries(&guard) {
                if active || !win.is_visible() {
                    continue;
                }
                if surface_is_frame_preparing(win) || surface_has_incomplete_frame(win) {
                    if step == 24 {
                        let weak = Rc::downgrade(rc_coord);
                        let win_c = win.clone();
                        let win_done = win.clone();
                        unmap_window_when_frame_idle(
                            win_c,
                            move || {
                                weak.upgrade().is_some_and(|s| {
                                    let g = s.borrow();
                                    match key {
                                        "niridesk-osd" => !g.osd.is_active(),
                                        "niridesk-toast" => !g.toast.is_active(),
                                        _ => !g.is_surface_key_open(key),
                                    }
                                })
                            },
                            move || {
                                win_done.set_opacity(1.0);
                            },
                        );
                    } else {
                        any_incomplete = true;
                    }
                    continue;
                }
                win.set_visible(false);
                win.set_opacity(1.0);
            }
        }
        if !any_incomplete {
            break;
        }
        glib::timeout_future(Duration::from_millis(24)).await;
    }

    glib::timeout_future(Duration::from_millis(64)).await;
    trim_allocator_memory();
}
