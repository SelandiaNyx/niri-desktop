//! Pure scheduler decisions and synthetic state roots. Never install a live
//! timer, query the real wall clock, or send commands to a desktop.

use super::*;
use niridesk_sys::{DayNightSettings, fs_safe::sockets::SocketWorkspace};

fn slot() -> SolarSchedulerSlot {
    SolarSchedulerSlot {
        state: DayNightSchedulerState::default(),
        timer: None,
        coord: Weak::new(),
        ephemeral: false,
        generation: 0,
        loading: true,
        initialized: false,
        manual_while_loading: None,
        system_zone: None,
    }
}

fn fixed() -> DayNightSchedulerState {
    DayNightSchedulerState {
        schedule: DayNightSchedule::FixedClock {
            day_start_min: 420,
            night_start_min: 1140,
        },
        revision: Some([1; 32]),
        ..Default::default()
    }
}

#[test]
fn load_is_not_apply_and_a_changed_file_seen_first_by_tick_waits() {
    let mut state = slot();
    assert_eq!(
        state.resolve(fixed(), Intent::Load([1; 32]), 720, 90, true),
        Decision::Armed
    );
    assert_eq!(
        state.resolve(fixed(), Intent::Tick, 780, 90, true),
        Decision::Armed
    );
    assert_eq!(state.state.override_latched_window, Some(ColorMode::Light));
    assert_eq!(
        state.resolve(fixed(), Intent::Tick, 1200, 90, true),
        Decision::Armed
    );
    assert_eq!(state.state.override_latched_window, None);
    assert_eq!(
        state.resolve(fixed(), Intent::Tick, 420, 91, true),
        Decision::Project(false)
    );
    let replacement = DayNightSchedulerState {
        schedule: DayNightSchedule::FixedClock {
            day_start_min: 700,
            night_start_min: 1200,
        },
        revision: Some([2; 32]),
        ..Default::default()
    };
    assert_eq!(
        state.resolve(replacement.clone(), Intent::Tick, 500, 91, false),
        Decision::Armed
    );
    assert_eq!(
        state.resolve(replacement, Intent::Tick, 501, 91, false),
        Decision::Armed
    );
}

#[test]
fn explicit_resume_honors_newer_manual_polarity_and_refuses_wrong_revision() {
    let mut state = slot();
    state.manual_while_loading = Some(true);
    assert_eq!(
        state.resolve(fixed(), Intent::Resume([1; 32]), 720, 90, true),
        Decision::Reject
    );
    assert_eq!(
        state.resolve(fixed(), Intent::Tick, 721, 90, true),
        Decision::Armed
    );
    assert_eq!(
        state.resolve(fixed(), Intent::Resume([0; 32]), 721, 90, true),
        Decision::Reject
    );
    assert_eq!(
        state.resolve(fixed(), Intent::Resume([1; 32]), 721, 90, true),
        Decision::Project(false)
    );
    assert_eq!(state.state.override_latched_window, None);
}

#[test]
fn startup_active_plan_then_deactivation_or_invalid_file_cancels_projection() {
    let mut state = slot();
    assert_eq!(
        state.resolve(fixed(), Intent::Tick, 1200, 90, false),
        Decision::Project(true)
    );
    let disabled = DayNightSchedulerState {
        revision: Some([2; 32]),
        ..Default::default()
    };
    assert_eq!(
        state.resolve(disabled.clone(), Intent::Load([2; 32]), 1200, 90, false),
        Decision::Armed
    );
    assert!(!state.state.is_active());
    assert!(arm_or_cancel_solar_timer_locked(&mut state).is_none());
    assert!(state.timer.is_none());
    assert_eq!(
        state.resolve(disabled, Intent::Resume([2; 32]), 1201, 90, false),
        Decision::Reject
    );
    assert_eq!(
        state.resolve(Default::default(), Intent::Load([0; 32]), 720, 90, false),
        Decision::Reject
    );
    assert!(!state.state.is_active());
}

#[test]
fn confirmed_requires_live_plan_and_exact_saved_polarity() {
    let dir = SocketWorkspace::new().unwrap();
    let saved = DayNightDocument::open_in(&dir)
        .unwrap()
        .save(DayNightSettings {
            mode: DayNightMode::FixedClock,
            ..Default::default()
        })
        .unwrap();
    let id = saved.revision();
    assert!(!confirmed(&dir, id, false));
    std::fs::write(dir.join("appearance.json"), r#"{"color_mode":"light"}"#).unwrap();
    assert!(confirmed(&dir, id, false));
    assert!(!confirmed(&dir, id, true));
    assert!(!confirmed(&dir, [0; 32], false));
    let stopped = saved.save(DayNightSettings::default()).unwrap();
    assert!(!confirmed(&dir, id, false));
    assert!(!confirmed(&dir, stopped.revision(), false));
}

#[test]
fn an_obsolete_request_cannot_start_automation() {
    let mut state = slot();
    for intent in [Intent::Load([0; 32]), Intent::Resume([0; 32])] {
        assert_eq!(
            state.resolve(fixed(), intent, 720, 90, true),
            Decision::Reject
        );
        assert!(!state.state.is_active());
        assert!(state.timer.is_none());
    }
}
