//! Pure-Rust unit tests for the Focus Timer state machine, presets, formatters,
//! completion notifications, and ambient `Spatial Rail` badge broadcast bus.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::rail_bus::{
    FocusTimerRailBadge, current_rail_badge_label, has_rail_badge_listeners,
    notify_rail_badge_listeners, subscribe_rail_badge,
};
use super::state::{
    FOCUS_TIMER_NOTIF_EXT_ID, FocusCompletion, FocusPhase, FocusPreset, FocusRunStatus,
    FocusTimerState, build_completion_notification, format_completed_sessions,
    format_countdown_mm_ss, format_status_caption,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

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

#[test]
fn focus_preset_cycle_indices_durations_icons_and_locale_purity() {
    assert_eq!(FocusPreset::default(), FocusPreset::Pomodoro);
    assert_eq!(FocusPreset::Pomodoro.next(), FocusPreset::DeepWork);
    assert_eq!(FocusPreset::DeepWork.next(), FocusPreset::EyeBreak);
    assert_eq!(FocusPreset::EyeBreak.next(), FocusPreset::Pomodoro);

    assert_eq!(FocusPreset::Pomodoro.work_duration(), Duration::from_secs(25 * 60));
    assert_eq!(FocusPreset::Pomodoro.break_duration(), Duration::from_secs(5 * 60));
    assert_eq!(FocusPreset::DeepWork.work_duration(), Duration::from_secs(50 * 60));
    assert_eq!(FocusPreset::DeepWork.break_duration(), Duration::from_secs(10 * 60));
    assert_eq!(FocusPreset::EyeBreak.work_duration(), Duration::from_secs(20 * 60));
    assert_eq!(FocusPreset::EyeBreak.break_duration(), Duration::from_secs(20));

    for (i, preset) in FocusPreset::ALL.iter().enumerate() {
        assert_eq!(preset.index(), i);
        assert!(preset.icon_name().ends_with("-symbolic"));
    }

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let mut labels = HashSet::new();
        let mut shorts = HashSet::new();
        let mut tips = HashSet::new();
        for preset in FocusPreset::ALL {
            let lbl = preset.label(loc);
            let short = preset.short_label(loc);
            let tip = preset.spec_tooltip(loc);
            assert!(!lbl.is_empty() && !short.is_empty() && !tip.is_empty());
            assert!(labels.insert(lbl), "duplicate label {lbl:?} in {loc:?}");
            assert!(shorts.insert(short), "duplicate short_label {short:?} in {loc:?}");
            assert!(tips.insert(tip), "duplicate spec_tooltip {tip:?} in {loc:?}");
            assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()), "label {lbl:?}");
            assert_eq!(validate_single_language_copy(d_loc, short), Ok(()), "short {short:?}");
            assert_eq!(validate_single_language_copy(d_loc, tip), Ok(()), "tip {tip:?}");
        }
    }
}

#[test]
fn focus_phase_toggle_and_default_are_involutive() {
    assert_eq!(FocusPhase::default(), FocusPhase::Work);
    assert_eq!(FocusPhase::Work.toggle(), FocusPhase::Break);
    assert_eq!(FocusPhase::Break.toggle(), FocusPhase::Work);
    for phase in [FocusPhase::Work, FocusPhase::Break] {
        assert_eq!(phase.toggle().toggle(), phase);
    }
}

#[test]
fn focus_timer_default_matches_new_and_initial_invariants() {
    let t0 = Instant::now();
    let st = FocusTimerState::default();
    assert_eq!(st.preset(), FocusPreset::Pomodoro);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert!(!st.is_running());
    assert_eq!(st.completed_sessions(), 0);
    assert_eq!(st.phase_duration(), Duration::from_secs(25 * 60));
    assert_eq!(st.elapsed_at(t0), Duration::ZERO);
    assert_eq!(st.remaining_at(t0), Duration::from_secs(25 * 60));
    assert_eq!(st.progress_at(t0), 0.0);
    assert_eq!(st.rail_badge_at(t0), None);
}

#[test]
fn focus_timer_pause_at_zero_elapsed_returns_idle_and_noop_guards() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();

    // Pausing while already idle is a safe no-op.
    st.pause_at(t0 + Duration::from_secs(30));
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(30)), Duration::ZERO);

    // Pausing immediately after start (zero elapsed) settles back to Idle, not Paused.
    st.start_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Running);
    st.pause_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(10)), Duration::ZERO);

    // Calling start_at again while already running must NOT reset running_since.
    st.start_at(t0);
    st.start_at(t0 + Duration::from_secs(120));
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(180)), Duration::from_secs(180));
}

#[test]
fn focus_timer_multi_segment_pause_resume_excludes_paused_time() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.skip_phase_at(t0); // Break = 20s

    st.toggle_start_pause_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Running);

    let t1 = t0 + Duration::from_secs(5);
    st.toggle_start_pause_at(t1);
    assert_eq!(st.status(), FocusRunStatus::Paused);
    assert_eq!(st.elapsed_at(t1), Duration::from_secs(5));
    assert_eq!(st.remaining_at(t1), Duration::from_secs(15));
    assert!((st.progress_at(t1) - 0.25).abs() < 1e-9);

    // Time spent paused must not accrue.
    let t2 = t1 + Duration::from_secs(600);
    assert_eq!(st.elapsed_at(t2), Duration::from_secs(5));
    assert_eq!(st.remaining_at(t2), Duration::from_secs(15));
    // Pausing while already paused is a no-op and preserves accumulated duration.
    st.pause_at(t2 + Duration::from_secs(30));
    assert_eq!(st.status(), FocusRunStatus::Paused);
    assert_eq!(st.elapsed_at(t2 + Duration::from_secs(60)), Duration::from_secs(5));

    // Resume and accumulate second segment.
    st.toggle_start_pause_at(t2);
    let t3 = t2 + Duration::from_secs(10);
    assert_eq!(st.elapsed_at(t3), Duration::from_secs(15));
    assert_eq!(st.remaining_at(t3), Duration::from_secs(5));
    assert!((st.progress_at(t3) - 0.75).abs() < 1e-9);
}

#[test]
fn focus_timer_monotonic_backward_clock_and_overshoot_clamp() {
    let t0 = Instant::now();
    let t_start = t0 + Duration::from_secs(100);
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.skip_phase_at(t_start); // Break = 20s
    st.start_at(t_start);

    // Earlier `now` saturates cleanly without panicking.
    assert_eq!(st.elapsed_at(t0), Duration::ZERO);
    assert_eq!(st.remaining_at(t0), Duration::from_secs(20));
    assert_eq!(st.progress_at(t0), 0.0);
    let early_badge = st.rail_badge_at(t0).unwrap();
    assert_eq!(early_badge.remaining_mmss, "00:20");
    assert_eq!(st.advance_if_due_at(t0), None);

    // Far-future overshoot clamps elapsed, remaining, progress, and rail badge text.
    let t_late = t_start + Duration::from_secs(3600);
    assert_eq!(st.elapsed_at(t_late), Duration::from_secs(20));
    assert_eq!(st.remaining_at(t_late), Duration::ZERO);
    assert_eq!(st.progress_at(t_late), 1.0);
    let due_badge = st.rail_badge_at(t_late).unwrap();
    assert_eq!(due_badge.remaining_mmss, "00:00");
    assert!(due_badge.is_break && due_badge.running);

    // Pausing at an earlier instant after running keeps state safe and non-negative.
    st.pause_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t_late), Duration::ZERO);
}

#[test]
fn focus_timer_reset_set_preset_and_cycle_preserve_completed_sessions() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.start_at(t0);
    let done = st.advance_if_due_at(t0 + Duration::from_secs(20 * 60)).unwrap();
    assert_eq!(done.completed_sessions, 1);
    assert_eq!(st.phase(), FocusPhase::Break);

    // reset() from running break restores Work/Idle, keeps preset and completed_sessions.
    st.start_at(t0 + Duration::from_secs(20 * 60));
    st.reset();
    assert_eq!(st.preset(), FocusPreset::EyeBreak);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(30 * 60)), Duration::ZERO);
    assert_eq!(st.completed_sessions(), 1);

    // set_preset() from running break restores Work/Idle and preserves completed_sessions.
    st.skip_phase_at(t0);
    st.start_at(t0);
    st.set_preset(FocusPreset::DeepWork);
    assert_eq!(st.preset(), FocusPreset::DeepWork);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.completed_sessions(), 1);

    // cycle_preset() wraps DeepWork -> EyeBreak -> Pomodoro and preserves completed_sessions.
    st.skip_phase_at(t0);
    st.start_at(t0);
    assert_eq!(st.cycle_preset(), FocusPreset::EyeBreak);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.completed_sessions(), 1);
    assert_eq!(st.cycle_preset(), FocusPreset::Pomodoro);
    assert_eq!(st.completed_sessions(), 1);
}

#[test]
fn focus_timer_skip_phase_from_idle_paused_and_running() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();

    // Idle -> skips phase, stays Idle, no session completion.
    assert_eq!(st.skip_phase_at(t0), FocusPhase::Break);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.completed_sessions(), 0);

    // Paused with elapsed time -> skips phase, clears accumulated, becomes Idle.
    st.start_at(t0);
    st.pause_at(t0 + Duration::from_secs(45));
    assert_eq!(st.status(), FocusRunStatus::Paused);
    assert_eq!(st.skip_phase_at(t0 + Duration::from_secs(50)), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(60)), Duration::ZERO);
    assert_eq!(st.completed_sessions(), 0);

    // Running -> skips phase, stays Running anchored at skip timestamp, resets elapsed.
    let t_run = t0 + Duration::from_secs(100);
    st.start_at(t_run);
    let t_skip = t_run + Duration::from_secs(30);
    assert_eq!(st.skip_phase_at(t_skip), FocusPhase::Break);
    assert_eq!(st.status(), FocusRunStatus::Running);
    assert_eq!(st.elapsed_at(t_skip), Duration::ZERO);
    assert_eq!(st.elapsed_at(t_skip + Duration::from_secs(7)), Duration::from_secs(7));
    assert_eq!(st.completed_sessions(), 0);
}

#[test]
fn focus_timer_advance_boundary_full_cycle_and_stops_idle() {
    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    let work_dur = FocusPreset::EyeBreak.work_duration();
    let break_dur = FocusPreset::EyeBreak.break_duration();

    // Idle timer never advances even far into the future.
    assert_eq!(st.advance_if_due_at(t0 + Duration::from_secs(99_999)), None);

    // Paused timer never advances even far into the future.
    st.start_at(t0);
    st.pause_at(t0 + Duration::from_secs(10));
    assert_eq!(st.advance_if_due_at(t0 + Duration::from_secs(99_999)), None);

    // Resume: 1ns before target must NOT complete; exact target completes.
    let t_resume = t0 + Duration::from_secs(20);
    st.start_at(t_resume);
    let remaining_work = work_dur - Duration::from_secs(10);
    assert_eq!(
        st.advance_if_due_at(t_resume + remaining_work - Duration::from_nanos(1)),
        None
    );
    let work_done = st.advance_if_due_at(t_resume + remaining_work).unwrap();
    assert_eq!(
        work_done,
        FocusCompletion {
            preset: FocusPreset::EyeBreak,
            completed_phase: FocusPhase::Work,
            next_phase: FocusPhase::Break,
            completed_sessions: 1,
        }
    );
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.phase(), FocusPhase::Break);
    // Repeated check while stopped in Idle must return None.
    assert_eq!(st.advance_if_due_at(t_resume + Duration::from_secs(50_000)), None);

    // Break completion transitions back to Work without incrementing completed_sessions.
    let t_break = t_resume + remaining_work;
    st.start_at(t_break);
    assert_eq!(
        st.advance_if_due_at(t_break + break_dur - Duration::from_nanos(1)),
        None
    );
    let break_done = st.advance_if_due_at(t_break + break_dur).unwrap();
    assert_eq!(
        break_done,
        FocusCompletion {
            preset: FocusPreset::EyeBreak,
            completed_phase: FocusPhase::Break,
            next_phase: FocusPhase::Work,
            completed_sessions: 1,
        }
    );
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.phase(), FocusPhase::Work);

    // Second work session with overshoot increments completed_sessions to 2.
    let t_work2 = t_break + break_dur;
    st.start_at(t_work2);
    let work2_done = st.advance_if_due_at(t_work2 + work_dur + Duration::from_secs(99)).unwrap();
    assert_eq!(work2_done.completed_sessions, 2);
    assert_eq!(st.completed_sessions(), 2);
    assert_eq!(st.elapsed_at(t_work2 + work_dur + Duration::from_secs(200)), Duration::ZERO);
}

#[test]
fn format_countdown_mm_ss_ceiling_rounding_and_hour_rollover() {
    let cases = [
        (Duration::ZERO, "00:00"),
        (Duration::from_nanos(1), "00:01"),
        (Duration::from_millis(999), "00:01"),
        (Duration::from_secs(1), "00:01"),
        (Duration::from_secs(1) + Duration::from_nanos(1), "00:02"),
        (Duration::from_secs(59), "00:59"),
        (Duration::from_secs(59) + Duration::from_nanos(1), "01:00"),
        (Duration::from_secs(60), "01:00"),
        (Duration::from_secs(3599), "59:59"),
        (Duration::from_secs(3599) + Duration::from_nanos(1), "1:00:00"),
        (Duration::from_secs(3600), "1:00:00"),
        (Duration::from_secs(3661), "1:01:01"),
        (Duration::from_secs(36_000), "10:00:00"),
    ];
    for (dur, expected) in cases {
        assert_eq!(format_countdown_mm_ss(dur), expected, "duration={dur:?}");
    }
}

#[test]
fn format_countdown_mm_ss_saturates_duration_max_without_overflow() {
    let expected_max = format!(
        "{}:{:02}:{:02}",
        u64::MAX / 3600,
        (u64::MAX % 3600) / 60,
        u64::MAX % 60
    );
    assert_eq!(format_countdown_mm_ss(Duration::MAX), expected_max);
    assert_eq!(
        format_countdown_mm_ss(Duration::new(u64::MAX, 1)),
        expected_max
    );
    assert_eq!(
        format_countdown_mm_ss(Duration::new(u64::MAX - 1, 1)),
        expected_max
    );
    assert_ne!(format_countdown_mm_ss(Duration::MAX), "00:00");
}

#[test]
fn format_status_caption_exhaustive_matrix_and_locale_purity() {
    let statuses = [
        FocusRunStatus::Idle,
        FocusRunStatus::Running,
        FocusRunStatus::Paused,
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for preset in FocusPreset::ALL {
            for phase in [FocusPhase::Work, FocusPhase::Break] {
                for status in statuses {
                    let caption = format_status_caption(preset, phase, status, loc);
                    assert!(!caption.is_empty());
                    assert_eq!(
                        validate_single_language_copy(d_loc, caption),
                        Ok(()),
                        "caption={caption:?} for {preset:?}/{phase:?}/{status:?}/{loc:?}"
                    );
                }
            }
        }
        // EyeBreak running break has a dedicated caption distinct from Pomodoro/DeepWork.
        assert_ne!(
            format_status_caption(FocusPreset::EyeBreak, FocusPhase::Break, FocusRunStatus::Running, loc),
            format_status_caption(FocusPreset::Pomodoro, FocusPhase::Break, FocusRunStatus::Running, loc)
        );
        assert_eq!(
            format_status_caption(FocusPreset::Pomodoro, FocusPhase::Break, FocusRunStatus::Running, loc),
            format_status_caption(FocusPreset::DeepWork, FocusPhase::Break, FocusRunStatus::Running, loc)
        );
    }
}

#[test]
fn format_completed_sessions_and_completion_notifications_are_locale_pure() {
    assert_eq!(FOCUS_TIMER_NOTIF_EXT_ID, 0x7F00_0701);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for count in [0, 1, 42, u32::MAX] {
            let s = format_completed_sessions(count, loc);
            assert!(s.contains(&count.to_string()), "missing count in {s:?}");
            assert_eq!(validate_single_language_copy(d_loc, &s), Ok(()), "sessions={s:?}");
        }

        for preset in FocusPreset::ALL {
            for completed_phase in [FocusPhase::Work, FocusPhase::Break] {
                let completion = FocusCompletion {
                    preset,
                    completed_phase,
                    next_phase: completed_phase.toggle(),
                    completed_sessions: 3,
                };
                let notif = build_completion_notification(completion, loc);
                assert_eq!(notif.app_name, "NiriDesk");
                assert_eq!(notif.replaces_id, 0);
                assert_eq!(notif.sync_tag.as_deref(), Some("niridesk-focus-timer"));
                assert_eq!(notif.app_icon, preset.icon_name());
                assert_eq!(notif.category, "device.timer");
                assert_eq!(notif.desktop_entry, "");
                assert_eq!(notif.urgency, 1);
                assert!(notif.actions.is_empty());
                assert_eq!(notif.expire_timeout_ms, 8000);
                assert!(!notif.summary.is_empty() && !notif.body.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, &notif.summary), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, &notif.body), Ok(()));
            }
        }
    }
}

#[test]
fn rail_badge_bus_current_label_filters_stopped_and_supports_multi_listener() {
    let seen_a = Rc::new(RefCell::new(Vec::<Option<FocusTimerRailBadge>>::new()));
    let seen_b = Rc::new(RefCell::new(Vec::<Option<FocusTimerRailBadge>>::new()));
    let a_clone = Rc::clone(&seen_a);
    let b_clone = Rc::clone(&seen_b);

    let sub_a = subscribe_rail_badge(Rc::new(move |badge| a_clone.borrow_mut().push(badge)));
    let sub_b = subscribe_rail_badge(Rc::new(move |badge| b_clone.borrow_mut().push(badge)));

    let running = FocusTimerRailBadge {
        remaining_mmss: "12:34".to_string(),
        is_break: true,
        running: true,
    };
    notify_rail_badge_listeners(Some(running.clone()));
    assert_eq!(current_rail_badge_label().as_deref(), Some("12:34"));
    assert_eq!(*seen_a.borrow(), vec![Some(running.clone())]);
    assert_eq!(*seen_b.borrow(), vec![Some(running)]);

    // `running == false` is delivered to listeners, yet filtered out of `current_rail_badge_label()`.
    let stopped = FocusTimerRailBadge {
        remaining_mmss: "05:00".to_string(),
        is_break: false,
        running: false,
    };
    notify_rail_badge_listeners(Some(stopped.clone()));
    assert_eq!(current_rail_badge_label(), None);
    assert_eq!(seen_a.borrow().last().unwrap(), &Some(stopped.clone()));
    assert_eq!(seen_b.borrow().last().unwrap(), &Some(stopped));

    // Dropping only listener A prunes A while keeping B active.
    drop(sub_a);
    notify_rail_badge_listeners(None);
    assert_eq!(seen_a.borrow().len(), 2);
    assert_eq!(seen_b.borrow().len(), 3);
    assert_eq!(seen_b.borrow().last().unwrap(), &None);
    assert_eq!(current_rail_badge_label(), None);

    drop(sub_b);
    assert!(!has_rail_badge_listeners());
}

#[test]
fn rail_badge_bus_allows_reentrant_queries_and_subscription_inside_callback() {
    type BadgeListenerSlot = Rc<RefCell<Option<Rc<dyn Fn(Option<FocusTimerRailBadge>)>>>>;
    let nested_slot: BadgeListenerSlot = Rc::new(RefCell::new(None));
    let nested_slot_cb = Rc::clone(&nested_slot);
    let observed_label = Rc::new(RefCell::new(None::<String>));
    let observed_label_cb = Rc::clone(&observed_label);
    let saw_listener = Rc::new(RefCell::new(false));
    let saw_listener_cb = Rc::clone(&saw_listener);
    let nested_hits = Rc::new(RefCell::new(0_usize));
    let nested_hits_cb = Rc::clone(&nested_hits);

    let sub = subscribe_rail_badge(Rc::new(move |_| {
        *saw_listener_cb.borrow_mut() = has_rail_badge_listeners();
        *observed_label_cb.borrow_mut() = current_rail_badge_label();
        if nested_slot_cb.borrow().is_none() {
            let hits = Rc::clone(&nested_hits_cb);
            let h = subscribe_rail_badge(Rc::new(move |_| {
                *hits.borrow_mut() += 1;
            }));
            *nested_slot_cb.borrow_mut() = Some(h);
        }
    }));

    let badge = FocusTimerRailBadge {
        remaining_mmss: "08:00".to_string(),
        is_break: false,
        running: true,
    };
    notify_rail_badge_listeners(Some(badge));
    assert!(*saw_listener.borrow());
    assert_eq!(observed_label.borrow().as_deref(), Some("08:00"));
    // Newly subscribed listener inside callback is notified on the NEXT broadcast, not the current one.
    assert_eq!(*nested_hits.borrow(), 0);

    notify_rail_badge_listeners(None);
    assert_eq!(*nested_hits.borrow(), 1);
    assert_eq!(current_rail_badge_label(), None);

    drop(nested_slot);
    drop(sub);
    assert!(!has_rail_badge_listeners());
}
