//! Zero-`unsafe` coalesced `LOW`-priority `GdkGLContext` DMA-BUF reclamation helpers:
//!
//! - **What this module owns**: GL GSK renderer detection, `WeakRef` registry of persistent
//!   GL-backed shell windows, cancellation of pending reclaim timers, and the three-step
//!   `180ms` + `80ms` transient context cycle draining Mesa `dri2_wl` deferred-destroy BOs.
//! - **Explicitly does NOT own**: Input regions (`input_region.rs`), Wayland blur protocols
//!   (`blur.rs`), or FFI symbol declarations (`ffi.rs`).
//! - **Safety & degradation invariants**: Zero `unsafe`, zero blocking `glFinish()`, zero
//!   recurring wakeups when idle, and silent no-op on Vulkan, Cairo, or headless backends.
//!   Registered windows are stored strictly as `glib::WeakRef` so teardown never leaks.

use gdk4::prelude::*;
use gtk4::prelude::*;

/// Pure predicate identifying GTK4 GL GSK renderer GType names (`GskGLRenderer`,
/// `GskNglRenderer`, `GskOldGLRenderer`), excluding Vulkan, Cairo, and software fallbacks.
pub(crate) fn is_gl_renderer_type_name(name: &str) -> bool {
    name.starts_with("GskGL") || name.starts_with("GskNgl") || name.starts_with("GskOldGL")
}

/// Return `true` when `window` is currently realized with a GL-backed GSK renderer.
///
/// Must be queried **before** `WidgetExt::unrealize(&window)`, since `window.renderer()` becomes
/// `None` once the `GdkSurface` is torn down. Gracefully returns `false` on Vulkan, Cairo, or
/// headless environments.
pub fn window_uses_gl_renderer(window: &impl IsA<gtk4::Widget>) -> bool {
    window
        .as_ref()
        .downcast_ref::<gtk4::Window>()
        .and_then(|win| win.renderer())
        .is_some_and(|renderer| is_gl_renderer_type_name(renderer.type_().name()))
}

thread_local! {
    static GL_RECLAIM_TIMER: std::cell::RefCell<Option<glib::SourceId>> =
        const { std::cell::RefCell::new(None) };
    static GL_RECLAIM_SURFACES: std::cell::RefCell<Vec<glib::WeakRef<gtk4::Window>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Delay (`180ms`) before pumping live GL surface queues after an `unrealize` or CSS flush so
/// pending Wayland frame paints finish first and rapid bursts never pay redraw churn mid-frame.
const GL_RECLAIM_IDLE_DELAY_MS: u64 = 180;
/// Short follow-up delay (`80ms`) after queue-pumping `queue_draw()` so the compositor finishes
/// presenting and releasing old buffers before the transient EGL context cycles deferred frees.
const GL_RECLAIM_CYCLE_DELAY_MS: u64 = 80;

/// Register a persistent GL-backed shell window (e.g. `Spatial Rail` islands) so idle DMA-BUF
/// reclamation can pump Mesa `dri2_wl`'s private `{mesa egl surface queue}` via one coalesced
/// `queue_draw()` after bursts settle. Stored as weak references so window teardown never leaks.
pub fn register_gl_reclaim_surface(window: &impl IsA<gtk4::Window>) {
    let target = window.as_ref();
    GL_RECLAIM_SURFACES.with(|list| {
        let mut refs = list.borrow_mut();
        refs.retain(|w| w.upgrade().is_some());
        if refs.iter().any(|w| w.upgrade().as_ref() == Some(target)) {
            return;
        }
        let weak = glib::WeakRef::new();
        weak.set(Some(target));
        refs.push(weak);
    });
}

/// Cancel any pending delayed GL DMA-BUF reclamation timer so active storms stay stall-free.
pub fn cancel_pending_gl_dmabuf_reclaim() {
    let pending = GL_RECLAIM_TIMER.with(|slot| slot.borrow_mut().take());
    if let Some(src) = pending {
        src.remove();
    }
}

fn cycle_transient_gl_context() {
    let Some(display) = gdk4::Display::default() else {
        return;
    };
    if let Ok(ctx) = display.create_gl_context()
        && ctx.realize().is_ok()
    {
        ctx.make_current();
        gdk4::GLContext::clear_current();
    }
}

/// Schedule a three-step coalesced `LOW`-priority GL DMA-BUF reclamation after `180ms` of quiet
/// to drain Mesa `dri2_wl` / `gallium` retained buffers without stalling active frames, flickering,
/// or mutating widget state/opacity:
///
/// 1. **Step 1 (`+180ms`, `LOW`)**: cycles a transient `GdkGLContext` (`make_current` ->
///    `clear_current`, zero `dlsym`, zero blocking `glFinish()`) to unbind `GskGLRenderer`'s
///    shared context and flush deferred-destroy BOs from unrealized overlays (`quick_deck`,
///    `omniray`, `osd`, `toast`).
/// 2. **Step 2 (same turn)**: calls `child.queue_draw()` + `surface.queue_render()` on live
///    registered GL windows so GTK4 re-binds the shared context cleanly and dispatches unread
///    `wl_buffer.release()` events trapped inside Mesa's private `{mesa egl surface queue}`.
///    *(Empirically verified on Mesa 26.3.2 / GTK 4.24.2: calling `queue_draw()` *before*
///    `clear_current()` left `27–36` buffers open; cycling *first* then queuing render + cycling
///    again deterministically dropped `MIXED_ARCH` from `27–36` to `9`.)*
/// 3. **Step 3 (`+80ms`, `LOW`)**: cycles the transient `GdkGLContext` once more to flush any
///    deferred-destroy BOs retired during Step 2's swap.
///
/// Safety invariant: all timers share `GL_RECLAIM_TIMER` (cancelled on any new theme swap) and
/// finish in `260ms`, well inside `niridesk-ctl monkey`'s `850ms` settle window and producing zero
/// recurring wakeups when idle. Note that `GskGLRenderer` intentionally keeps its `GdkGLContext`
/// bound on the main thread between frames — skipping when `GLContext::current()` is `Some(_)`
/// would turn context cycling into a permanent no-op. GTK re-binds automatically on the next frame.
pub fn schedule_gl_dmabuf_reclaim() {
    cancel_pending_gl_dmabuf_reclaim();
    let src = glib::source::timeout_add_local_full(
        std::time::Duration::from_millis(GL_RECLAIM_IDLE_DELAY_MS),
        glib::Priority::LOW,
        || {
            GL_RECLAIM_TIMER.with(|slot| {
                let _ = slot.borrow_mut().take();
            });
            cycle_transient_gl_context();
            let mut pumped_any = false;
            GL_RECLAIM_SURFACES.with(|list| {
                let mut refs = list.borrow_mut();
                refs.retain(|w| {
                    let Some(win) = w.upgrade() else {
                        return false;
                    };
                    if win.is_visible()
                        && win.is_mapped()
                        && win.is_realized()
                        && window_uses_gl_renderer(&win)
                    {
                        if let Some(child) = win.child() {
                            child.queue_draw();
                        }
                        if let Some(surf) = win.surface() {
                            surf.queue_render();
                        }
                        pumped_any = true;
                    }
                    true
                });
            });
            if !pumped_any {
                return glib::ControlFlow::Break;
            }
            let phase2 = glib::source::timeout_add_local_full(
                std::time::Duration::from_millis(GL_RECLAIM_CYCLE_DELAY_MS),
                glib::Priority::LOW,
                || {
                    GL_RECLAIM_TIMER.with(|slot| {
                        let _ = slot.borrow_mut().take();
                    });
                    cycle_transient_gl_context();
                    glib::ControlFlow::Break
                },
            );
            GL_RECLAIM_TIMER.with(|slot| {
                *slot.borrow_mut() = Some(phase2);
            });
            glib::ControlFlow::Break
        },
    );
    GL_RECLAIM_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(src);
    });
}
