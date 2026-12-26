//! Background heap reclamation coalescing and staggered `LOW`-priority surface reclaim timing.
//!
//! ## What This Module Owns
//! - [`trim_allocator_memory`]: safe glibc `malloc_trim(0)` wrapper.
//! - [`schedule_coalesced_allocator_trim`]: single `90ms` `glib::Priority::LOW` coalesced trim timer
//!   so rapid surface retirements, satellite island hides, and theme swaps never call
//!   `malloc_trim(0)` back-to-back on the GTK4 main loop.
//! - [`cancel_and_flush_allocator_trim`]: cancels any pending coalesced timer and trims immediately
//!   so deterministic health probes (`MonkeyAction::HealthMetrics`) observe settled RSS.
//! - [`island_reclaim_delay_ms`]: staggered per-island `unrealize` delays (`180..=320 ms`) preventing
//!   all four satellite islands from unrealizing on the same compositor frame.
//!
//! ## What This Module Does NOT Own
//! - GTK4 CSS provider swapping (`theme_engine.rs`).
//! - GL/EGL DMA-BUF context cycling (`wayland_bridge.rs`).
//!
//! ## Concurrency & Safety Invariants
//! - All helpers execute strictly on the GTK4 main thread (`thread_local!`).
//! - Staggered delays stay strictly below `niridesk-ctl monkey`'s `850ms` settle window.

use std::cell::RefCell;
use std::time::Duration;

const ALLOCATOR_TRIM_COALESCE_DELAY: Duration = Duration::from_millis(90);
const ISLAND_RECLAIM_BASE_MS: u64 = 180;
const ISLAND_RECLAIM_STEP_MS: u64 = 35;
const ISLAND_RECLAIM_MAX_IDX: u64 = 4;

thread_local! {
    static ALLOCATOR_TRIM_TIMER: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

/// Immediately ask glibc to return free top-of-heap pages to the OS.
pub(crate) fn trim_allocator_memory() {
    // SAFETY: `malloc_trim(0)` is standard thread-safe glibc heap trimming on Arch Linux.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

/// Schedule a single coalesced `LOW`-priority `malloc_trim(0)` after `90ms` of quiet.
/// Cancels any previously armed timer so burst retirements pay at most one heap trim.
pub(crate) fn schedule_coalesced_allocator_trim() {
    let mut prev = ALLOCATOR_TRIM_TIMER.with(|slot| slot.borrow_mut().take());
    let _ = super::remove_source_if_live(&mut prev);
    let src = glib::source::timeout_add_local_full(
        ALLOCATOR_TRIM_COALESCE_DELAY,
        glib::Priority::LOW,
        || {
            ALLOCATOR_TRIM_TIMER.with(|inner| {
                let _ = inner.borrow_mut().take();
            });
            trim_allocator_memory();
            glib::ControlFlow::Break
        },
    );
    ALLOCATOR_TRIM_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(src);
    });
}

/// Cancel any pending coalesced trim timer and flush `malloc_trim(0)` synchronously.
/// Intended for deterministic RSS accounting inside `MonkeyAction::HealthMetrics`.
pub(crate) fn cancel_and_flush_allocator_trim() {
    let mut prev = ALLOCATOR_TRIM_TIMER.with(|slot| slot.borrow_mut().take());
    if super::remove_source_if_live(&mut prev) {
        trim_allocator_memory();
    }
}

/// Cancel any pending coalesced trim timer without invoking `malloc_trim(0)` (for teardown).
pub(crate) fn cancel_pending_allocator_trim() {
    let mut prev = ALLOCATOR_TRIM_TIMER.with(|slot| slot.borrow_mut().take());
    let _ = super::remove_source_if_live(&mut prev);
}

/// Staggered post-unmap `WidgetExt::unrealize` delay for Rail island index `0..=4`.
/// Separates simultaneous `UnifiedSpine` satellite hides across distinct frames while staying well
/// inside Chaos Monkey's `850ms` settle window.
pub(crate) const fn island_reclaim_delay_ms(idx: usize) -> u64 {
    let clamped = if (idx as u64) > ISLAND_RECLAIM_MAX_IDX {
        ISLAND_RECLAIM_MAX_IDX
    } else {
        idx as u64
    };
    ISLAND_RECLAIM_BASE_MS + clamped * ISLAND_RECLAIM_STEP_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_reclaim_delays_are_strictly_increasing_and_within_settle_window() {
        let mut prev = 0;
        for idx in 0..=4 {
            let delay = island_reclaim_delay_ms(idx);
            assert!(delay > prev, "expected strictly increasing delay for idx={idx}");
            assert!(delay <= 350, "delay {delay}ms exceeded 350ms target (< 850ms settle)");
            prev = delay;
        }
        assert_eq!(island_reclaim_delay_ms(0), 180);
        assert_eq!(island_reclaim_delay_ms(4), 320);
        assert_eq!(island_reclaim_delay_ms(99), 320);
    }

    #[test]
    fn coalesced_trim_helpers_do_not_panic_without_pending_timer() {
        cancel_and_flush_allocator_trim();
        trim_allocator_memory();
    }
}
