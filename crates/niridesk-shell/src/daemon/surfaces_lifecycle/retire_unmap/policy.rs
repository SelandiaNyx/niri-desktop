//! Pure timing constants and decision helpers for Layer-Shell retirement, deferred unmap,
//! deferred `WidgetExt::unrealize`, and double-buffered `KeyboardMode` ordering.
//!
//! Does NOT touch GTK widgets, Wayland surfaces, or `ShellCoordinator` state so every
//! retry ceiling, staleness guard, and focus-release ordering invariant can be unit-tested
//! without a Wayland display.

use std::time::Duration;

use gtk4_layer_shell::KeyboardMode;

/// Window during which back-to-back surface transitions keep `surface_burst_active` hot.
pub(super) const SURFACE_BURST_WINDOW: Duration = Duration::from_millis(240);

/// Default delay before the first deferred offscreen unmap probe fires.
pub(super) const DEFAULT_UNMAP_DELAY: Duration = Duration::from_millis(48);

/// Retry cadence while `surface_burst_active` stays hot during a deferred unmap.
pub(super) const BURST_UNMAP_RETRY_DELAY: Duration = Duration::from_millis(96);

/// Retry cadence while waiting for an in-flight frame clock cycle to finish before unmapping.
pub(super) const FRAME_WAIT_RETRY_DELAY: Duration = Duration::from_millis(24);

/// Maximum burst-deferral retries (`32 × 96 ms ≈ 3.07 s`) while `surface_burst_active` stays hot.
/// Raising this from `8` (`768 ms`) prevents mid-burst `zwlr_layer_surface_v1` teardown and costly
/// 60 Hz re-map `wl_display_roundtrip()` stalls without adding idle latency (`burst_active` clears
/// 240 ms after the final transition).
pub(super) const MAX_BURST_UNMAP_RETRIES: u8 = 32;

/// Maximum `24 ms` retries while a mapped surface reports `GDK_FRAME_PREPARING` (`≈ 3.0 s`).
pub(super) const MAX_FRAME_PREPARING_RETRIES: u8 = 125;

/// Maximum `24 ms` retries while a mapped surface has an incomplete (non-preparing) frame (`≈ 1.06 s`).
pub(super) const MAX_FRAME_INCOMPLETE_RETRIES: u8 = 44;

/// Maximum `200 ms` burst-deferral retries before reclaiming a retired hidden overlay (`≈ 1.2 s`).
pub(super) const MAX_BURST_UNREALIZE_RETRIES: u8 = 6;

/// Retry cadence while deferring `WidgetExt::unrealize` during an active transition burst.
pub(super) const BURST_UNREALIZE_RETRY_DELAY: Duration = Duration::from_millis(200);

/// Frame-clock gating decision for a retired surface whose burst window has settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameWaitDecision {
    /// Wait another [`FRAME_WAIT_RETRY_DELAY`] before re-probing the frame clock.
    Retry,
    /// Proceed with `set_visible(false)`; `forced_preparing_ceiling` is `true` only when a
    /// mapped surface remained stuck in `GDK_FRAME_PREPARING` through all retries.
    UnmapNow { forced_preparing_ceiling: bool },
}

/// Decision for a single deferred `WidgetExt::unrealize` tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnrealizeStepDecision {
    /// Surface is no longer eligible (reopened, superseded, unmapped policy, or already unrealized).
    Skip,
    /// Eligible, but defer another [`BURST_UNREALIZE_RETRY_DELAY`] while the burst stays hot.
    RetryBurst,
    /// Eligible and clear to release compositor blur, unrealize, and reclaim memory.
    UnrealizeNow,
}

/// Advance a surface's monotonic transition generation counter with wrapping arithmetic.
pub(super) const fn next_surface_seq(current: Option<u64>) -> u64 {
    match current {
        Some(seq) => seq.wrapping_add(1),
        None => 1,
    }
}

/// Return `true` when a previous transition occurred strictly within [`SURFACE_BURST_WINDOW`].
pub(super) fn is_within_burst_window(elapsed: Option<Duration>) -> bool {
    elapsed.is_some_and(|d| d < SURFACE_BURST_WINDOW)
}

/// Return `true` when `surface_burst_active` is set and the last transition is still fresh.
pub(super) fn is_surface_burst_active(burst_flag: bool, elapsed: Option<Duration>) -> bool {
    burst_flag && is_within_burst_window(elapsed)
}

/// Return `true` when `key` is still retired on the exact `scheduled_seq` generation recorded in
/// `pending_unmaps`.
pub(super) fn is_pending_unmap_active(
    scheduled_seq: Option<u64>,
    current_seq: Option<u64>,
    is_open: bool,
) -> bool {
    match scheduled_seq {
        Some(seq) => !is_open && current_seq == Some(seq),
        None => false,
    }
}

/// Return `true` when a `pending_unmaps` entry still matches the callback's `target_seq` and
/// should be removed without clobbering a newer scheduled retirement.
pub(super) fn should_clear_pending_seq(stored_seq: Option<u64>, target_seq: u64) -> bool {
    stored_seq == Some(target_seq)
}

/// Return `true` when a retired surface should defer unmapping due to an active transition burst.
pub(super) const fn should_retry_burst_unmap(burst_active: bool, burst_retries: u8) -> bool {
    burst_active && burst_retries < MAX_BURST_UNMAP_RETRIES
}

/// Decide whether to wait for the frame clock to finish before calling `set_visible(false)`.
///
/// Unmapped surfaces never wait; mapped surfaces wait up to [`MAX_FRAME_PREPARING_RETRIES`] while
/// actively preparing a frame, or [`MAX_FRAME_INCOMPLETE_RETRIES`] for other incomplete frames.
pub(super) const fn decide_frame_wait(
    is_mapped: bool,
    preparing: bool,
    incomplete: bool,
    frame_wait_retries: u8,
) -> FrameWaitDecision {
    let should_wait = if !is_mapped {
        false
    } else if preparing {
        frame_wait_retries < MAX_FRAME_PREPARING_RETRIES
    } else {
        frame_wait_retries < MAX_FRAME_INCOMPLETE_RETRIES && incomplete
    };
    if should_wait {
        FrameWaitDecision::Retry
    } else {
        FrameWaitDecision::UnmapNow {
            forced_preparing_ceiling: preparing && is_mapped && frame_wait_retries >= MAX_FRAME_PREPARING_RETRIES,
        }
    }
}

/// Decide whether to skip, retry, or execute a deferred `WidgetExt::unrealize` step.
pub(super) const fn decide_unrealize_step(
    should_unrealize: bool,
    burst_active: bool,
    burst_retries: u8,
) -> UnrealizeStepDecision {
    if !should_unrealize {
        UnrealizeStepDecision::Skip
    } else if burst_active && burst_retries < MAX_BURST_UNREALIZE_RETRIES {
        UnrealizeStepDecision::RetryBurst
    } else {
        UnrealizeStepDecision::UnrealizeNow
    }
}

/// Reorder pending `KeyboardMode` updates so every `KeyboardMode::None` release strictly precedes
/// any `OnDemand` or `Exclusive` grab, preventing `HashMap` drain order from stripping focus from
/// a newly opened sibling overlay.
pub(super) fn partition_keyboard_mode_updates<T>(
    entries: impl IntoIterator<Item = (T, KeyboardMode)>,
) -> Vec<(T, KeyboardMode)> {
    let mut releases = Vec::new();
    let mut grabs = Vec::new();
    for (target, mode) in entries {
        if mode == KeyboardMode::None {
            releases.push((target, mode));
        } else {
            grabs.push((target, mode));
        }
    }
    releases.extend(grabs);
    releases
}
