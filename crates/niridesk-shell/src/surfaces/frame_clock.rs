//! Wayland `GdkFrameClock` safety guards, tooltip disarming, and transient popup retirement.
//!
//! What this file owns:
//! - Detecting in-flight (`!is_complete()`) and `GDK_FRAME_PREPARING` frames (via runtime `dlsym`
//!   so GTK 4.12–4.22 ABI compatibility is preserved).
//! - Disarming pending GTK4 tooltip popup timers before unmap/unrealize to eliminate upstream
//!   `GDK_IS_SURFACE` criticals.
//! - Deferred idle unmap and graceful retirement/destruction for transient Layer-Shell popups.
//!
//! What this file does NOT own: surface anchoring, weak focus grabs (`anchoring_and_focus.rs`),
//! or widget traversal/icon helpers (`tree_and_icons.rs`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};

fn needs_event_frame_completion(major: u32, minor: u32, micro: u32) -> bool {
    matches!((major, minor, micro), (4, 24, 0..=2))
}

/// GTK 4.24.0–4.24.2 starts a timing record even for FLUSH_EVENTS alone, but only
/// schedules AFTER_PAINT for visual phases. A pointer or scroll event with no damage
/// can thus leave PREPARING in the history until the next Wayland callback thaws the
/// clock. GTK then warns in gdk_frame_timings_throttling_hint(), and retirement may
/// wait for a frame that was never submitted. See gdkframeclock.c in GTK 4.24.2,
/// gdk_frame_clock_run_before_paint() and gdk_frame_clock_run_after_paint().
///
/// Request the missing phase inside the *existing* flush. The clock coalesces it with
/// any visual update in this cycle. This does not start an animation or queue a draw.
/// Layer windows can be unrealized and reused, so the hook follows their frame clock.
pub(super) fn complete_event_only_frames(window: &gtk4::Window) {
    if !needs_event_frame_completion(
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version(),
    ) {
        return;
    }
    let binding = Rc::new(RefCell::new(None));
    let on_realize = binding.clone();
    window.connect_realize(move |win| {
        if let Some(clock) = win.frame_clock() {
            let handler = clock.connect_flush_events(|clock| {
                clock.request_phase(gdk4::FrameClockPhase::AFTER_PAINT);
            });
            on_realize.replace(Some((clock.downgrade(), handler)));
        }
    });
    window.connect_unrealize(move |_| {
        let previous = binding.take();
        if let Some((weak, handler)) = previous
            && let Some(clock) = weak.upgrade()
        {
            clock.disconnect(handler);
        }
    });
}

/// A layer can be hidden (wl_surface.attach(NULL)) without dropping GTK's
/// renderer. An immediate open/close can then consume the first invalidation
/// while the revealer produces an empty snapshot. On the next identical open
/// GSK diffs against the *old* tree, skips attaching a new buffer and Niri
/// cannot give it the keyboard. A transparent, unmeasured Cairo node keeps
/// even the empty snapshot non-null and marks one pixel dirty on remap.
/// No timer, native surface commit or additional idle frames are involved.
pub(super) fn set_reusable_layer_child(
    window: &gtk4::ApplicationWindow,
    child: &impl IsA<gtk4::Widget>,
) {
    let stack = gtk4::Overlay::new();
    stack.set_child(Some(child));
    let damage = gtk4::DrawingArea::builder()
        .content_width(1)
        .content_height(1)
        .halign(gtk4::Align::Start)
        .valign(gtk4::Align::Start)
        .can_target(false)
        .accessible_role(gtk4::AccessibleRole::Presentation)
        .build();
    damage.set_draw_func(|_, _, _, _| {});
    damage.connect_map(|area| area.queue_draw());
    stack.add_overlay(&damage);
    window.set_child(Some(&stack));
}

/// Maximum number of recent `GdkFrameClock` history entries inspected per lifecycle check so
/// wrapped, corrupted, or huge `history_start..=frame_counter` ranges can never stall the loop.
const FRAME_HISTORY_SCAN_CAP: i64 = 16;

/// Compute the bounded inclusive `GdkFrameClock` history range to inspect (`<= 16` latest frames).
pub(crate) fn bounded_frame_history_range(
    history_start: i64,
    frame_counter: i64,
) -> Option<std::ops::RangeInclusive<i64>> {
    if frame_counter < 0 || history_start > frame_counter {
        return None;
    }
    let start = history_start
        .max(0)
        .max(frame_counter.saturating_sub(FRAME_HISTORY_SCAN_CAP - 1));
    if start > frame_counter {
        None
    } else {
        Some(start..=frame_counter)
    }
}

fn any_frame_timing_matches<W: IsA<gtk4::Window>>(
    window: &W,
    mut pred: impl FnMut(&gdk4::FrameTimings) -> bool,
) -> bool {
    let Some(clock) = window.as_ref().frame_clock() else {
        return false;
    };
    if let Some(current) = clock.current_timings()
        && pred(&current)
    {
        return true;
    }
    if let Some(range) = bounded_frame_history_range(clock.history_start(), clock.frame_counter()) {
        for counter in range.rev() {
            if let Some(timings) = clock.timings(counter)
                && pred(&timings)
            {
                return true;
            }
        }
    }
    false
}

/// Return `true` when `window`'s active Wayland `GdkFrameClock` frame is currently in flight
/// (`GDK_FRAME_PREPARING` or `GDK_FRAME_OUTSTANDING`, i.e. `!timings.is_complete()`).
///
/// Inspects only the latest/current frame (NOT the 16-frame history ring buffer) because
/// discarded or superseded frames on headless compositors stay `!is_complete()` until evicted,
/// which would stall overlay unmap/reclaim and pin SHM backing buffers. Active `GDK_FRAME_PREPARING`
/// history scanning lives in [`surface_is_frame_preparing`].
///
/// Unmapping a `gtk4-layer-shell` surface (`set_visible(false)`) while a frame is in flight
/// destroys `zwlr_layer_surface_v1` / detaches `wl_buffer` mid-frame, triggering
/// `GDK_FRAME_PREPARING` runtime checks and Mesa EGL `wl_buffer` deadlocks on subsequent maps.
pub fn surface_has_incomplete_frame<W: IsA<gtk4::Window>>(window: &W) -> bool {
    let Some(clock) = window.as_ref().frame_clock() else {
        return false;
    };
    let timings = clock
        .current_timings()
        .or_else(|| clock.timings(clock.frame_counter()));
    timings.is_some_and(|t| !t.is_complete())
}

/// Return `true` when `window`'s `GdkFrameClock` is actively preparing a frame (`GDK_FRAME_PREPARING`).
///
/// `gdk_frame_timings_get_result` was introduced in GTK 4.24; resolving it lazily via `dlsym`
/// preserves GTK 4.12–4.22 dynamic-link ABI compatibility while keeping full `GDK_FRAME_PREPARING`
/// detection on GTK >= 4.24 (older GTK gracefully falls back to `!t.is_complete()`).
pub fn surface_is_frame_preparing<W: IsA<gtk4::Window>>(window: &W) -> bool {
    use glib::translate::ToGlibPtr;
    use std::ffi::{c_int, c_void};
    use std::sync::OnceLock;

    const GDK_FRAME_PREPARING: c_int = 0;
    type GetResultFn = unsafe extern "C" fn(*mut gdk4::ffi::GdkFrameTimings) -> c_int;
    static GET_RESULT: OnceLock<Option<GetResultFn>> = OnceLock::new();
    let Some(get_result) = *GET_RESULT.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` and a static NUL-terminated symbol name are valid for `dlsym`.
        let ptr =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"gdk_frame_timings_get_result".as_ptr()) };
        if ptr.is_null() {
            None
        } else {
            // SAFETY: Matches `GdkFrameResult gdk_frame_timings_get_result(GdkFrameTimings *)`
            // in `<gdk/gdkframetimings.h>`.
            Some(unsafe { std::mem::transmute::<*mut c_void, GetResultFn>(ptr) })
        }
    }) else {
        return false;
    };

    any_frame_timing_matches(window, |t| {
        !t.is_complete() && {
            // SAFETY: `t` is a valid live `GdkFrameTimings` boxed instance for the duration of the call.
            let raw: *mut gdk4::ffi::GdkFrameTimings =
                ToGlibPtr::<*const gdk4::ffi::GdkFrameTimings>::to_glib_none(t).0 as *mut _;
            !raw.is_null() && unsafe { get_result(raw) == GDK_FRAME_PREPARING }
        }
    })
}

/// Upper bound on `24ms` retries while waiting for an incomplete frame (~1.06s).
const MAX_FRAME_WAIT_RETRIES: u8 = 44;
/// Hard upper bound on `24ms` retries while `GDK_FRAME_PREPARING` remains stuck (~3.0s) so
/// DPMS-off or unplugged monitors can never spin the main loop forever.
const MAX_PREPARING_WAIT_RETRIES: u8 = 125;

/// Clear pointer hit-targeting on `win` and force an immediate GTK tooltip re-query while the
/// surface is still realized.
///
/// Why this is required: upstream GTK 4.x `gdk_wayland_surface_hide` destroys `wl_surface`
/// without synthesizing `GDK_LEAVE_NOTIFY` into `gtk_tooltip_handle_event_internal`, leaving the
/// 500ms `tooltip->timeout_id` armed against `tooltip->last_native`. When `WidgetExt::unrealize`
/// later clears `gtk_native_get_surface`, `tooltip_popup_timeout` passes `NULL` to
/// `gdk_surface_get_device_position` and `_gtk_widget_find_at_coords`, emitting a pair of
/// `GDK_IS_SURFACE` criticals (and aborting under `G_DEBUG=fatal-criticals`). Disabling
/// `can_target` and calling `trigger_tooltip_query()` while `win` is realized makes GTK pick
/// `NULL` on the active pointer surface and immediately cancel `tooltip->timeout_id` via
/// `gtk_tooltip_hide_tooltip`.
pub fn disarm_window_tooltip_query<W: IsA<gtk4::Widget>>(win: &W) {
    win.set_can_target(false);
    if win.is_realized() {
        win.trigger_tooltip_query();
    }
}

/// Hide `win` cleanly only once no Wayland frame is in-flight (`!surface_has_incomplete_frame`),
/// deferring up to ~1.06s for incomplete frames and ~3.0s for stuck `GDK_FRAME_PREPARING`.
/// In headless unit tests without an active frame clock or unmapped surfaces, hides synchronously.
pub fn unmap_window_when_frame_idle<W, V, F>(win: W, still_valid: V, on_unmapped: F)
where
    W: IsA<gtk4::Window> + Clone + 'static,
    V: Fn() -> bool + 'static,
    F: FnOnce() + 'static,
{
    fn step<W, V, F>(win: W, still_valid: V, on_unmapped: F, retries: u8)
    where
        W: IsA<gtk4::Window> + Clone + 'static,
        V: Fn() -> bool + 'static,
        F: FnOnce() + 'static,
    {
        let w = win.as_ref();
        if !still_valid() {
            return;
        }
        if !w.is_mapped() {
            if w.is_visible() {
                disarm_window_tooltip_query(w);
                w.set_visible(false);
            }
            on_unmapped();
            return;
        }
        let preparing = surface_is_frame_preparing(&win);
        let incomplete = preparing || surface_has_incomplete_frame(&win);
        let should_wait = if preparing {
            retries < MAX_PREPARING_WAIT_RETRIES
        } else {
            retries < MAX_FRAME_WAIT_RETRIES && incomplete
        };
        if w.is_visible() && should_wait {
            glib::timeout_add_local_once(Duration::from_millis(24), move || {
                step(win, still_valid, on_unmapped, retries.saturating_add(1));
            });
            return;
        }
        if preparing && retries >= MAX_PREPARING_WAIT_RETRIES {
            tracing::warn!(
                retries,
                "forcing layer-shell unmap after GDK_FRAME_PREPARING retry ceiling"
            );
        }
        if w.is_visible() {
            disarm_window_tooltip_query(w);
            w.set_visible(false);
        }
        on_unmapped();
    }

    disarm_window_tooltip_query(win.as_ref());
    step(win, still_valid, on_unmapped, 0);
}

/// Safely retire and destroy a transient Layer-Shell popup (`niridesk-cast-menu`,
/// `niridesk-tray-menu`) without unmapping mid-frame or calling `destroy()` synchronously inside
/// a click, key-press, or focus-change signal callback.
pub fn retire_and_destroy_transient_window(win: gtk4::Window) {
    disarm_window_tooltip_query(&win);
    win.set_opacity(0.0);
    // Backend support does not imply this particular window was initialized
    // as a layer surface. Ordinary GTK fallback windows have no layer role.
    if crate::wayland_bridge::layer_shell_supported() && win.is_layer_window() {
        win.set_keyboard_mode(KeyboardMode::None);
    }
    if let Some(surf) = win.surface() {
        let empty = cairo::Region::create();
        surf.set_input_region(Some(&empty));
    }
    let win_for_destroy = win.clone();
    unmap_window_when_frame_idle(
        win,
        || true,
        move || {
            glib::idle_add_local_once(move || {
                win_for_destroy.destroy();
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::{bounded_frame_history_range, needs_event_frame_completion};

    #[test]
    fn bounded_frame_history_range_caps_and_rejects_invalid_spans() {
        assert_eq!(bounded_frame_history_range(0, -1), None);
        assert_eq!(bounded_frame_history_range(10, 9), None);
        assert_eq!(bounded_frame_history_range(0, 0), Some(0..=0));
        assert_eq!(bounded_frame_history_range(-4, 2), Some(0..=2));
        assert_eq!(bounded_frame_history_range(3, 8), Some(3..=8));
        assert_eq!(bounded_frame_history_range(0, 20), Some(5..=20));
        assert_eq!(
            bounded_frame_history_range(i64::MIN, i64::MAX).map(Iterator::count),
            Some(16)
        );
    }

    #[test]
    fn event_only_workaround_is_scoped_to_affected_releases() {
        for micro in 0..=2 {
            assert!(needs_event_frame_completion(4, 24, micro));
        }
        for (major, minor, micro) in [(4, 12, 0), (4, 22, 2), (4, 24, 3), (4, 26, 0), (5, 0, 0)] {
            assert!(!needs_event_frame_completion(major, minor, micro));
        }
    }
}
