//! Unit tests for pure helpers extracted from `dynamic_island::view_build`.

use std::cell::Cell;
use std::time::Duration;

use super::controllers::{IslandKeyAction, classify_island_key, should_dismiss_on_active_change};
use super::scrubber::compute_scrub_target_us;
use super::transport::compute_optimistic_seek_us;

#[test]
fn scrub_target_clamps_and_ignores_invalid_track_length() {
    assert_eq!(compute_scrub_target_us(12.0, None), None);
    assert_eq!(compute_scrub_target_us(12.0, Some(0)), None);
    assert_eq!(compute_scrub_target_us(12.0, Some(-5)), None);
    assert_eq!(compute_scrub_target_us(f64::NAN, Some(60_000_000)), Some(0));
    assert_eq!(compute_scrub_target_us(-4.2, Some(60_000_000)), Some(0));
    assert_eq!(
        compute_scrub_target_us(42.5, Some(60_000_000)),
        Some(42_500_000)
    );
    assert_eq!(
        compute_scrub_target_us(120.0, Some(60_000_000)),
        Some(60_000_000)
    );
}

#[test]
fn optimistic_seek_adds_elapsed_time_and_clamps_bounds() {
    let len = Some(90_000_000);
    assert_eq!(
        compute_optimistic_seek_us(10_000_000, Some(Duration::from_secs(5)), 15_000_000, len),
        30_000_000
    );
    assert_eq!(
        compute_optimistic_seek_us(85_000_000, Some(Duration::from_secs(2)), 15_000_000, len),
        90_000_000
    );
    assert_eq!(
        compute_optimistic_seek_us(5_000_000, None, -15_000_000, len),
        0
    );
}

#[test]
fn classify_island_key_respects_slider_focus_and_shortcuts() {
    assert_eq!(
        classify_island_key(gdk4::Key::Escape, false),
        IslandKeyAction::Close
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Escape, true),
        IslandKeyAction::Close
    );
    assert_eq!(
        classify_island_key(gdk4::Key::space, true),
        IslandKeyAction::PlayPause
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Left, false),
        IslandKeyAction::Left
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Right, false),
        IslandKeyAction::Right
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Left, true),
        IslandKeyAction::Ignore
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Right, true),
        IslandKeyAction::Ignore
    );
    assert_eq!(
        classify_island_key(gdk4::Key::Tab, false),
        IslandKeyAction::Ignore
    );
}

#[test]
fn focus_loss_dismiss_transitions_only_after_active_focus() {
    let had_focus = Cell::new(false);
    // Losing focus before ever gaining it must not dismiss.
    assert!(!should_dismiss_on_active_change(true, false, &had_focus));
    assert!(!had_focus.get());
    // Gaining focus arms the dismissal flag.
    assert!(!should_dismiss_on_active_change(true, true, &had_focus));
    assert!(had_focus.get());
    // Losing focus after being active triggers dismissal once and disarms.
    assert!(should_dismiss_on_active_change(true, false, &had_focus));
    assert!(!had_focus.get());
    assert!(!should_dismiss_on_active_change(true, false, &had_focus));
    // Hidden window clears armed state without dismissing.
    had_focus.set(true);
    assert!(!should_dismiss_on_active_change(false, false, &had_focus));
    assert!(!had_focus.get());
}
