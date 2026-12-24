//! Unit tests for the Focus Timer ambient `Spatial Rail` badge broadcast bus.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::rail_bus::{
    FocusTimerRailBadge, has_rail_badge_listeners, notify_rail_badge_listeners,
    subscribe_rail_badge,
};
use super::state::{FocusPhase, FocusPreset, FocusTimerState};

#[test]
fn focus_timer_rail_badge_none_when_idle_or_paused_and_some_when_running() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    assert_eq!(st.rail_badge_at(t0), None);

    st.start_at(t0);
    let running = st.rail_badge_at(t0 + Duration::from_secs(65)).unwrap();
    assert!(running.running);
    assert!(!running.is_break);
    assert_eq!(running.remaining_mmss, "23:55");

    st.pause_at(t0 + Duration::from_secs(65));
    assert_eq!(st.rail_badge_at(t0 + Duration::from_secs(120)), None);
}

#[test]
fn focus_timer_rail_badge_tracks_break_phase_and_resets_to_none_on_completion() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.start_at(t0);

    let work = st.rail_badge_at(t0).unwrap();
    assert!(!work.is_break);
    assert_eq!(work.remaining_mmss, "20:00");

    let break_phase = st.skip_phase_at(t0 + Duration::from_secs(10));
    assert_eq!(break_phase, FocusPhase::Break);
    let rest = st.rail_badge_at(t0 + Duration::from_secs(10)).unwrap();
    assert!(rest.running);
    assert!(rest.is_break);
    assert_eq!(rest.remaining_mmss, "00:20");

    assert!(st.advance_if_due_at(t0 + Duration::from_secs(30)).is_some());
    assert_eq!(st.rail_badge_at(t0 + Duration::from_secs(30)), None);
}

#[test]
fn focus_timer_rail_badge_subscription_prunes_dropped_listeners() {
    let seen = Rc::new(RefCell::new(Vec::<Option<FocusTimerRailBadge>>::new()));
    let seen_clone = Rc::clone(&seen);
    let sub = subscribe_rail_badge(Rc::new(move |badge| {
        seen_clone.borrow_mut().push(badge);
    }));
    assert!(has_rail_badge_listeners());

    let sample = FocusTimerRailBadge {
        remaining_mmss: "10:00".to_string(),
        is_break: false,
        running: true,
    };
    notify_rail_badge_listeners(Some(sample.clone()));
    assert_eq!(*seen.borrow(), vec![Some(sample)]);

    drop(sub);
    notify_rail_badge_listeners(None);
    // Dropped listener must not receive updates after pruning.
    assert_eq!(seen.borrow().len(), 1);
}
