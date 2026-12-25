//! Unit tests for pure Layer-Shell retirement, deferred unmap / unrealize gating, burst-window
//! tracking, `pending_unmaps` generation guards, and `KeyboardMode` release-before-grab ordering.
//!
//! Runs without requiring a Wayland display or GTK4 initialization.

use std::time::Duration;

use gtk4_layer_shell::KeyboardMode;

use super::policy::{
    BURST_UNMAP_RETRY_DELAY, BURST_UNREALIZE_RETRY_DELAY, DEFAULT_UNMAP_DELAY,
    FRAME_WAIT_RETRY_DELAY, FrameWaitDecision, MAX_BURST_UNMAP_RETRIES,
    MAX_BURST_UNREALIZE_RETRIES, MAX_FRAME_INCOMPLETE_RETRIES, MAX_FRAME_PREPARING_RETRIES,
    SURFACE_BURST_WINDOW, UnrealizeStepDecision, decide_frame_wait, decide_unrealize_step,
    is_pending_unmap_active, is_surface_burst_active, next_surface_seq,
    partition_keyboard_mode_updates, should_clear_pending_seq, should_retry_burst_unmap,
};

#[test]
fn next_surface_seq_increments_and_wraps_cleanly() {
    assert_eq!(next_surface_seq(None), 1);
    assert_eq!(next_surface_seq(Some(0)), 1);
    assert_eq!(next_surface_seq(Some(41)), 42);
    assert_eq!(next_surface_seq(Some(u64::MAX)), 0);
}

#[test]
fn pending_unmap_guards_require_closed_matching_generation() {
    assert!(!is_pending_unmap_active(None, Some(3), false));
    assert!(!is_pending_unmap_active(Some(3), Some(4), false));
    assert!(!is_pending_unmap_active(Some(3), None, false));
    assert!(!is_pending_unmap_active(Some(3), Some(3), true));
    assert!(is_pending_unmap_active(Some(3), Some(3), false));

    assert!(should_clear_pending_seq(Some(7), 7));
    assert!(!should_clear_pending_seq(Some(8), 7));
    assert!(!should_clear_pending_seq(None, 7));
}

#[test]
fn burst_window_and_unmap_retry_ceiling_match_contract() {
    assert!(!is_surface_burst_active(false, Some(Duration::from_millis(10))));
    assert!(!is_surface_burst_active(true, None));
    assert!(is_surface_burst_active(true, Some(Duration::from_millis(239))));
    assert!(!is_surface_burst_active(true, Some(SURFACE_BURST_WINDOW)));
    assert!(!is_surface_burst_active(true, Some(Duration::from_millis(500))));

    assert!(!should_retry_burst_unmap(false, 0));
    assert!(should_retry_burst_unmap(true, 0));
    assert!(should_retry_burst_unmap(true, MAX_BURST_UNMAP_RETRIES - 1));
    assert!(!should_retry_burst_unmap(true, MAX_BURST_UNMAP_RETRIES));
}

#[test]
fn frame_wait_decision_respects_mapped_preparing_and_incomplete_ceilings() {
    // Unmapped surfaces always unmap immediately regardless of stale frame flags.
    assert_eq!(
        decide_frame_wait(false, true, true, 0),
        FrameWaitDecision::UnmapNow {
            forced_preparing_ceiling: false
        }
    );

    // Mapped + preparing waits through retries 0..124, then forces unmap at 125.
    assert_eq!(decide_frame_wait(true, true, true, 0), FrameWaitDecision::Retry);
    assert_eq!(
        decide_frame_wait(true, true, true, MAX_FRAME_PREPARING_RETRIES - 1),
        FrameWaitDecision::Retry
    );
    assert_eq!(
        decide_frame_wait(true, true, true, MAX_FRAME_PREPARING_RETRIES),
        FrameWaitDecision::UnmapNow {
            forced_preparing_ceiling: true
        }
    );

    // Mapped + non-preparing incomplete waits through 0..43, then unmaps without force flag.
    assert_eq!(decide_frame_wait(true, false, true, 0), FrameWaitDecision::Retry);
    assert_eq!(
        decide_frame_wait(true, false, true, MAX_FRAME_INCOMPLETE_RETRIES - 1),
        FrameWaitDecision::Retry
    );
    assert_eq!(
        decide_frame_wait(true, false, true, MAX_FRAME_INCOMPLETE_RETRIES),
        FrameWaitDecision::UnmapNow {
            forced_preparing_ceiling: false
        }
    );

    // Mapped + complete frame unmaps immediately.
    assert_eq!(
        decide_frame_wait(true, false, false, 0),
        FrameWaitDecision::UnmapNow {
            forced_preparing_ceiling: false
        }
    );
}

#[test]
fn unrealize_decision_skips_when_ineligible_and_caps_burst_retries() {
    assert_eq!(
        decide_unrealize_step(false, true, 0),
        UnrealizeStepDecision::Skip
    );
    assert_eq!(
        decide_unrealize_step(false, false, MAX_BURST_UNREALIZE_RETRIES),
        UnrealizeStepDecision::Skip
    );
    assert_eq!(
        decide_unrealize_step(true, true, 0),
        UnrealizeStepDecision::RetryBurst
    );
    assert_eq!(
        decide_unrealize_step(true, true, MAX_BURST_UNREALIZE_RETRIES - 1),
        UnrealizeStepDecision::RetryBurst
    );
    assert_eq!(
        decide_unrealize_step(true, true, MAX_BURST_UNREALIZE_RETRIES),
        UnrealizeStepDecision::UnrealizeNow
    );
    assert_eq!(
        decide_unrealize_step(true, false, 0),
        UnrealizeStepDecision::UnrealizeNow
    );
}

#[test]
fn keyboard_mode_partition_releases_before_grabs_preserving_relative_order() {
    let input = [
        ("power", KeyboardMode::Exclusive),
        ("deck", KeyboardMode::None),
        ("omniray", KeyboardMode::OnDemand),
        ("ai", KeyboardMode::None),
        ("polkit", KeyboardMode::Exclusive),
    ];
    let ordered = partition_keyboard_mode_updates(input);
    assert_eq!(
        ordered,
        vec![
            ("deck", KeyboardMode::None),
            ("ai", KeyboardMode::None),
            ("power", KeyboardMode::Exclusive),
            ("omniray", KeyboardMode::OnDemand),
            ("polkit", KeyboardMode::Exclusive),
        ]
    );
}

#[test]
fn timing_constants_preserve_deferred_unmap_contract() {
    assert_eq!(SURFACE_BURST_WINDOW, Duration::from_millis(240));
    assert_eq!(DEFAULT_UNMAP_DELAY, Duration::from_millis(48));
    assert_eq!(BURST_UNMAP_RETRY_DELAY, Duration::from_millis(96));
    assert_eq!(FRAME_WAIT_RETRY_DELAY, Duration::from_millis(24));
    assert_eq!(BURST_UNREALIZE_RETRY_DELAY, Duration::from_millis(200));
    assert_eq!(MAX_BURST_UNMAP_RETRIES, 32);
    assert_eq!(MAX_FRAME_PREPARING_RETRIES, 125);
    assert_eq!(MAX_FRAME_INCOMPLETE_RETRIES, 44);
    assert_eq!(MAX_BURST_UNREALIZE_RETRIES, 6);
}
