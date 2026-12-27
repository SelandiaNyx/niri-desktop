//! Zero-`unsafe` coalesced `LOW`-priority `GdkGLContext` DMA-BUF reclamation helpers:
//!
//! - **What this module owns**: GL GSK renderer detection, `WeakRef` registry of persistent
//!   GL-backed shell windows, cancellation of pending reclaim timers, cooldown/frame-busy gating,
//!   and the three-step `180ms` + `80ms` transient context cycle draining Mesa `dri2_wl`
//!   deferred-destroy BOs.
//! - **Explicitly does NOT own**: Input regions (`input_region.rs`), Wayland blur protocols
//!   (`blur.rs`), or FFI symbol declarations (`ffi.rs`).
//! - **Safety & degradation invariants**: Zero `unsafe`, zero blocking `glFinish()`, zero
//!   recurring wakeups when idle, skips transient EGL context cycling when no registered visible
//!   window uses GL or while any visible/mapped window has an active frame, and enforces a brief
//!   cooldown so bursty teardowns never churn Mesa's shader/worker thread pool. Registered windows
//!   are stored strictly as `glib::WeakRef` so teardown never leaks.

use std::time::{Duration, Instant};

use gdk4::prelude::*;
use gtk4::prelude::*;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use crate::surfaces::{surface_has_incomplete_frame, surface_is_frame_preparing};

/// Pure predicate identifying GTK4 GL GSK renderer GType names (`GskGLRenderer`,
/// `GskNglRenderer`, `GskOldGLRenderer`), excluding Vulkan, Cairo, software fallbacks,
/// and any string containing Bidi/invisible format, control, or whitespace characters.
pub(crate) fn is_gl_renderer_type_name(name: &str) -> bool {
    if name
        .chars()
        .any(|c| is_bidi_or_invisible_format(c) || c.is_control() || c.is_whitespace())
    {
        return false;
    }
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
    static GL_RECLAIM_LAST_CYCLE: std::cell::RefCell<Option<Instant>> =
        const { std::cell::RefCell::new(None) };
}

/// Delay (`180ms`) before pumping live GL surface queues after an `unrealize` or CSS flush so
/// pending Wayland frame paints finish first and rapid bursts never pay redraw churn mid-frame.
const GL_RECLAIM_IDLE_DELAY_MS: u64 = 180;
/// Short follow-up delay (`80ms`) after queue-pumping `queue_draw()` so the compositor finishes
/// presenting and releasing old buffers before the transient EGL context cycles deferred frees.
const GL_RECLAIM_CYCLE_DELAY_MS: u64 = 80;
/// Backoff (`90ms`) when a registered visible/mapped window is mid-frame during a reclaim tick.
const GL_RECLAIM_FRAME_BACKOFF_MS: u64 = 90;
/// Bounded retry ceiling when visible/mapped windows remain busy in a preparing/incomplete frame.
const GL_RECLAIM_MAX_FRAME_RETRIES: u8 = 4;
/// Minimum cooldown (`500ms`) between completed transient GL context cycles so rapid repeated
/// reclaim triggers coalesce instead of churning Mesa's driver thread pool.
const GL_RECLAIM_COOLDOWN_MS: u64 = 500;

/// Pure decision produced by [`decide_gl_reclaim_step`] for each reclaim timer turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlReclaimDecision {
    /// No registered visible/mapped/realized GL window exists; skip context cycling entirely.
    SkipNoVisibleGl,
    /// At least one visible/mapped window has an active frame; retry after backoff.
    DeferFrameBusy { next_retry: u8 },
    /// Visible/mapped window remained mid-frame past the retry ceiling; skip instead of stealing
    /// Mesa's GL context mid-frame.
    SkipFrameBusyExhausted,
    /// Safe to cycle the transient GL context now.
    CycleNow,
}

/// Compute the initial debounce delay respecting the post-cycle cooldown window.
pub(crate) fn compute_reclaim_initial_delay_ms(
    base_delay_ms: u64,
    elapsed_since_last_cycle_ms: Option<u64>,
    cooldown_ms: u64,
) -> u64 {
    match elapsed_since_last_cycle_ms {
        Some(elapsed) if elapsed < cooldown_ms => {
            cooldown_ms.saturating_sub(elapsed).max(base_delay_ms)
        }
        _ => base_delay_ms,
    }
}

/// Decide whether a GL reclaim timer turn should skip, back off, or cycle Mesa's EGL context.
pub(crate) fn decide_gl_reclaim_step(
    has_visible_gl_window: bool,
    has_busy_frame: bool,
    frame_retries: u8,
    max_frame_retries: u8,
) -> GlReclaimDecision {
    if !has_visible_gl_window {
        return GlReclaimDecision::SkipNoVisibleGl;
    }
    if has_busy_frame {
        if frame_retries < max_frame_retries {
            return GlReclaimDecision::DeferFrameBusy {
                next_retry: frame_retries.saturating_add(1),
            };
        }
        return GlReclaimDecision::SkipFrameBusyExhausted;
    }
    GlReclaimDecision::CycleNow
}

struct ReclaimSurfaceSnapshot {
    live_gl_windows: Vec<gtk4::Window>,
    has_busy_frame: bool,
}

fn inspect_gl_reclaim_surfaces() -> ReclaimSurfaceSnapshot {
    let mut live_gl_windows = Vec::new();
    let mut has_busy_frame = false;
    GL_RECLAIM_SURFACES.with(|list| {
        let mut refs = list.borrow_mut();
        refs.retain(|w| {
            let Some(win) = w.upgrade() else {
                return false;
            };
            if win.is_visible() && win.is_mapped() {
                if surface_is_frame_preparing(&win) || surface_has_incomplete_frame(&win) {
                    has_busy_frame = true;
                }
                if win.is_realized() && window_uses_gl_renderer(&win) {
                    live_gl_windows.push(win);
                }
            }
            true
        });
    });
    ReclaimSurfaceSnapshot {
        live_gl_windows,
        has_busy_frame,
    }
}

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
    GL_RECLAIM_LAST_CYCLE.with(|slot| {
        *slot.borrow_mut() = Some(Instant::now());
    });
}

fn install_gl_reclaim_timer(src: glib::SourceId) {
    GL_RECLAIM_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(src);
    });
}

fn clear_gl_reclaim_timer() {
    GL_RECLAIM_TIMER.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

fn schedule_gl_reclaim_phase2(delay_ms: u64, frame_retries: u8) {
    let phase2 = glib::source::timeout_add_local_full(
        Duration::from_millis(delay_ms),
        glib::Priority::LOW,
        move || {
            clear_gl_reclaim_timer();
            let snapshot = inspect_gl_reclaim_surfaces();
            match decide_gl_reclaim_step(
                !snapshot.live_gl_windows.is_empty(),
                snapshot.has_busy_frame,
                frame_retries,
                GL_RECLAIM_MAX_FRAME_RETRIES,
            ) {
                GlReclaimDecision::SkipNoVisibleGl => {}
                GlReclaimDecision::DeferFrameBusy { next_retry } => {
                    schedule_gl_reclaim_phase2(GL_RECLAIM_FRAME_BACKOFF_MS, next_retry);
                }
                GlReclaimDecision::SkipFrameBusyExhausted => {
                    tracing::debug!(
                        retries = frame_retries,
                        "skipping GL reclaim phase2 while registered window remains mid-frame"
                    );
                }
                GlReclaimDecision::CycleNow => {
                    cycle_transient_gl_context();
                }
            }
            glib::ControlFlow::Break
        },
    );
    install_gl_reclaim_timer(phase2);
}

fn schedule_gl_reclaim_phase1(delay_ms: u64, frame_retries: u8) {
    let src = glib::source::timeout_add_local_full(
        Duration::from_millis(delay_ms),
        glib::Priority::LOW,
        move || {
            clear_gl_reclaim_timer();
            let snapshot = inspect_gl_reclaim_surfaces();
            match decide_gl_reclaim_step(
                !snapshot.live_gl_windows.is_empty(),
                snapshot.has_busy_frame,
                frame_retries,
                GL_RECLAIM_MAX_FRAME_RETRIES,
            ) {
                GlReclaimDecision::SkipNoVisibleGl => return glib::ControlFlow::Break,
                GlReclaimDecision::DeferFrameBusy { next_retry } => {
                    schedule_gl_reclaim_phase1(GL_RECLAIM_FRAME_BACKOFF_MS, next_retry);
                    return glib::ControlFlow::Break;
                }
                GlReclaimDecision::SkipFrameBusyExhausted => {
                    tracing::debug!(
                        retries = frame_retries,
                        "skipping GL reclaim phase1 while registered window remains mid-frame"
                    );
                    return glib::ControlFlow::Break;
                }
                GlReclaimDecision::CycleNow => {}
            }
            cycle_transient_gl_context();
            for win in snapshot.live_gl_windows {
                if let Some(child) = win.child() {
                    child.queue_draw();
                }
                if let Some(surf) = win.surface() {
                    surf.queue_render();
                }
            }
            schedule_gl_reclaim_phase2(GL_RECLAIM_CYCLE_DELAY_MS, 0);
            glib::ControlFlow::Break
        },
    );
    install_gl_reclaim_timer(src);
}

/// Schedule a three-step coalesced `LOW`-priority GL DMA-BUF reclamation after `180ms` of quiet
/// (or remaining cooldown) to drain Mesa `dri2_wl` / `gallium` retained buffers without stalling
/// active frames, flickering, or mutating widget state/opacity:
///
/// 1. **Step 1 (`+180ms` / cooldown, `LOW`)**: verifies at least one registered visible/mapped
///    window uses a GL renderer and no registered visible/mapped window has an active frame
///    (backing off up to [`GL_RECLAIM_MAX_FRAME_RETRIES`] × `90ms` otherwise), then cycles a
///    transient `GdkGLContext` (`make_current` -> `clear_current`, zero `dlsym`, zero blocking
///    `glFinish()`) to unbind `GskGLRenderer`'s shared context and flush deferred-destroy BOs from
///    unrealized overlays (`quick_deck`, `omniray`, `osd`, `toast`).
/// 2. **Step 2 (same turn)**: calls `child.queue_draw()` + `surface.queue_render()` on live
///    registered GL windows so GTK4 re-binds the shared context cleanly and dispatches unread
///    `wl_buffer.release()` events trapped inside Mesa's private `{mesa egl surface queue}`.
/// 3. **Step 3 (`+80ms`, `LOW`)**: re-checks visible GL and frame-idle invariants before cycling
///    the transient `GdkGLContext` once more to flush any deferred-destroy BOs retired during
///    Step 2's swap.
///
/// Safety invariant: all timers share `GL_RECLAIM_TIMER` (cancelled on any new theme swap) and
/// finish in `260ms` in the normal uncontended path, well inside `niridesk-ctl monkey`'s `850ms`
/// settle window and producing zero recurring wakeups when idle. Note that `GskGLRenderer`
/// intentionally keeps its `GdkGLContext` bound on the main thread between frames — skipping when
/// `GLContext::current()` is `Some(_)` would turn context cycling into a permanent no-op. GTK
/// re-binds automatically on the next frame.
pub fn schedule_gl_dmabuf_reclaim() {
    cancel_pending_gl_dmabuf_reclaim();
    let elapsed_ms = GL_RECLAIM_LAST_CYCLE.with(|slot| {
        slot.borrow()
            .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX))
    });
    let delay_ms = compute_reclaim_initial_delay_ms(
        GL_RECLAIM_IDLE_DELAY_MS,
        elapsed_ms,
        GL_RECLAIM_COOLDOWN_MS,
    );
    schedule_gl_reclaim_phase1(delay_ms, 0);
}

#[cfg(test)]
mod tests {
    use super::{
        GL_RECLAIM_COOLDOWN_MS, GL_RECLAIM_IDLE_DELAY_MS, GL_RECLAIM_MAX_FRAME_RETRIES,
        GlReclaimDecision, compute_reclaim_initial_delay_ms, decide_gl_reclaim_step,
    };

    #[test]
    fn reclaim_decision_skips_when_no_visible_gl_window() {
        assert_eq!(
            decide_gl_reclaim_step(false, false, 0, GL_RECLAIM_MAX_FRAME_RETRIES),
            GlReclaimDecision::SkipNoVisibleGl
        );
        assert_eq!(
            decide_gl_reclaim_step(false, true, 0, GL_RECLAIM_MAX_FRAME_RETRIES),
            GlReclaimDecision::SkipNoVisibleGl
        );
        assert_eq!(
            decide_gl_reclaim_step(false, true, GL_RECLAIM_MAX_FRAME_RETRIES, GL_RECLAIM_MAX_FRAME_RETRIES),
            GlReclaimDecision::SkipNoVisibleGl
        );
    }

    #[test]
    fn reclaim_decision_defers_while_frame_busy_then_skips_at_ceiling() {
        assert_eq!(
            decide_gl_reclaim_step(true, true, 0, 3),
            GlReclaimDecision::DeferFrameBusy { next_retry: 1 }
        );
        assert_eq!(
            decide_gl_reclaim_step(true, true, 2, 3),
            GlReclaimDecision::DeferFrameBusy { next_retry: 3 }
        );
        assert_eq!(
            decide_gl_reclaim_step(true, true, 3, 3),
            GlReclaimDecision::SkipFrameBusyExhausted
        );
        assert_eq!(
            decide_gl_reclaim_step(true, true, u8::MAX, u8::MAX),
            GlReclaimDecision::SkipFrameBusyExhausted
        );
        assert_eq!(
            decide_gl_reclaim_step(true, false, 0, 3),
            GlReclaimDecision::CycleNow
        );
        assert_eq!(
            decide_gl_reclaim_step(true, false, 3, 3),
            GlReclaimDecision::CycleNow
        );
    }

    #[test]
    fn reclaim_cooldown_extends_delay_only_within_window() {
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, None, GL_RECLAIM_COOLDOWN_MS),
            180
        );
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, Some(0), GL_RECLAIM_COOLDOWN_MS),
            500
        );
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, Some(100), GL_RECLAIM_COOLDOWN_MS),
            400
        );
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, Some(400), GL_RECLAIM_COOLDOWN_MS),
            180
        );
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, Some(500), GL_RECLAIM_COOLDOWN_MS),
            180
        );
        assert_eq!(
            compute_reclaim_initial_delay_ms(GL_RECLAIM_IDLE_DELAY_MS, Some(u64::MAX), GL_RECLAIM_COOLDOWN_MS),
            180
        );
    }
}
