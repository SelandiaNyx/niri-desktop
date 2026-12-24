//! Quick Deck tests covering focus timer presets, countdown rounding, pause/resume drift freedom,
//! phase transitions, notifications, copy purity, and GTK widget idle/unmap/rebuild lifecycles.

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::super::focus_timer::{
    FOCUS_TIMER_NOTIF_EXT_ID, FocusCompletion, FocusPhase, FocusPreset, FocusRunStatus,
    FocusTimerSection, FocusTimerState, build_completion_notification, format_completed_sessions,
    format_countdown_mm_ss, format_status_caption,
};
use super::super::QuickDeckSurface;
use crate::state::ShellModel;

#[test]
fn focus_timer_presets_expose_exact_durations_and_cycle_order() {
    use std::time::Duration;

    assert_eq!(FocusPreset::Pomodoro.work_duration(), Duration::from_secs(25 * 60));
    assert_eq!(FocusPreset::Pomodoro.break_duration(), Duration::from_secs(5 * 60));
    assert_eq!(FocusPreset::DeepWork.work_duration(), Duration::from_secs(50 * 60));
    assert_eq!(FocusPreset::DeepWork.break_duration(), Duration::from_secs(10 * 60));
    assert_eq!(FocusPreset::EyeBreak.work_duration(), Duration::from_secs(20 * 60));
    assert_eq!(FocusPreset::EyeBreak.break_duration(), Duration::from_secs(20));

    let mut st = FocusTimerState::new();
    assert_eq!(st.preset(), FocusPreset::Pomodoro);
    assert_eq!(st.cycle_preset(), FocusPreset::DeepWork);
    assert_eq!(st.cycle_preset(), FocusPreset::EyeBreak);
    assert_eq!(st.cycle_preset(), FocusPreset::Pomodoro);
}

#[test]
fn focus_timer_countdown_formatting_rounds_up_while_running() {
    use std::time::Duration;

    assert_eq!(format_countdown_mm_ss(Duration::ZERO), "00:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_millis(1)), "00:01");
    assert_eq!(format_countdown_mm_ss(Duration::from_millis(19_001)), "00:20");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(20)), "00:20");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(25 * 60)), "25:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(50 * 60)), "50:00");
    assert_eq!(format_countdown_mm_ss(Duration::from_secs(3661)), "1:01:01");
}

#[test]
fn focus_timer_pause_resume_accumulates_exact_elapsed_without_drift() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    assert_eq!(st.status(), FocusRunStatus::Idle);

    st.start_at(t0);
    assert_eq!(st.status(), FocusRunStatus::Running);
    // Double-start must not reset `running_since`.
    st.start_at(t0 + Duration::from_secs(30));
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(120)), Duration::from_secs(120));

    // Pause after 2m, wait 5m paused, resume, run 3m => total elapsed 5m.
    st.pause_at(t0 + Duration::from_secs(120));
    assert_eq!(st.status(), FocusRunStatus::Paused);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(420)), Duration::from_secs(120));
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(420)), Duration::from_secs(18 * 60));

    st.start_at(t0 + Duration::from_secs(420));
    let t_end = t0 + Duration::from_secs(600);
    assert_eq!(st.elapsed_at(t_end), Duration::from_secs(300));
    assert_eq!(st.remaining_at(t_end), Duration::from_secs(15 * 60));
    assert!((st.progress_at(t_end) - 0.25).abs() < 1e-6);
}

#[test]
fn focus_timer_work_break_transitions_and_completion_counter() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::EyeBreak);
    st.start_at(t0);

    // 1ms before 20m: not yet due.
    assert_eq!(
        st.advance_if_due_at(t0 + Duration::from_secs(20 * 60) - Duration::from_millis(1)),
        None
    );

    // At 20m: completes Work -> transitions to Break, pauses at Idle, increments counter.
    let done_work = st
        .advance_if_due_at(t0 + Duration::from_secs(20 * 60))
        .expect("work phase completion expected");
    assert_eq!(done_work.preset, FocusPreset::EyeBreak);
    assert_eq!(done_work.completed_phase, FocusPhase::Work);
    assert_eq!(done_work.next_phase, FocusPhase::Break);
    assert_eq!(done_work.completed_sessions, 1);
    assert_eq!(st.phase(), FocusPhase::Break);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert!(!st.is_running());
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(20 * 60)), Duration::from_secs(20));

    // Start 20s eye rest -> completes Break -> back to Work, counter stays 1.
    let t1 = t0 + Duration::from_secs(20 * 60 + 2);
    st.start_at(t1);
    let done_break = st
        .advance_if_due_at(t1 + Duration::from_secs(20))
        .expect("break phase completion expected");
    assert_eq!(done_break.completed_phase, FocusPhase::Break);
    assert_eq!(done_break.next_phase, FocusPhase::Work);
    assert_eq!(done_break.completed_sessions, 1);
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
}

#[test]
fn focus_timer_skip_and_reset_edge_cases() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.start_at(t0);

    // Skip while running preserves running state and does not increment completed_sessions.
    assert_eq!(st.skip_phase_at(t0 + Duration::from_secs(60)), FocusPhase::Break);
    assert!(st.is_running());
    assert_eq!(st.completed_sessions(), 0);
    assert_eq!(st.remaining_at(t0 + Duration::from_secs(60)), Duration::from_secs(5 * 60));

    // Pause then skip keeps paused/idle at zero elapsed.
    st.pause_at(t0 + Duration::from_secs(90));
    assert_eq!(st.skip_phase_at(t0 + Duration::from_secs(95)), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.elapsed_at(t0 + Duration::from_secs(95)), Duration::ZERO);

    // Complete one session, then reset preserves completed_sessions while returning to Work/Idle.
    st.start_at(t0 + Duration::from_secs(100));
    assert!(st.advance_if_due_at(t0 + Duration::from_secs(100 + 25 * 60)).is_some());
    assert_eq!(st.completed_sessions(), 1);
    st.reset();
    assert_eq!(st.phase(), FocusPhase::Work);
    assert_eq!(st.status(), FocusRunStatus::Idle);
    assert_eq!(st.completed_sessions(), 1);
}

#[test]
fn focus_timer_overshoot_clamps_progress_and_handles_extra_time_gracefully() {
    use std::time::{Duration, Instant};

    let t0 = Instant::now();
    let mut st = FocusTimerState::new();
    st.set_preset(FocusPreset::DeepWork);
    st.start_at(t0);

    let way_past = t0 + Duration::from_secs(120 * 60);
    assert_eq!(st.elapsed_at(way_past), Duration::from_secs(50 * 60));
    assert_eq!(st.remaining_at(way_past), Duration::ZERO);
    assert_eq!(st.progress_at(way_past), 1.0);

    // Advance after system suspend / overshoot triggers exactly once and resets cleanly.
    let done = st.advance_if_due_at(way_past).unwrap();
    assert_eq!(done.completed_phase, FocusPhase::Work);
    assert_eq!(done.next_phase, FocusPhase::Break);
    assert_eq!(st.advance_if_due_at(way_past), None);
}

#[test]
fn focus_timer_completion_notifications_obey_single_language_copy() {
    for preset in FocusPreset::ALL {
        for completed_phase in [FocusPhase::Work, FocusPhase::Break] {
            let completion = FocusCompletion {
                preset,
                completed_phase,
                next_phase: completed_phase.toggle(),
                completed_sessions: 2,
            };
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let n = build_completion_notification(completion, loc);
                assert_eq!(n.sync_tag.as_deref(), Some("niridesk-focus-timer"));
                assert_eq!(
                    validate_single_language_copy(loc, &n.summary),
                    Ok(()),
                    "invalid {loc:?} summary for {preset:?}/{completed_phase:?}: {:?}",
                    n.summary
                );
                assert_eq!(
                    validate_single_language_copy(loc, &n.body),
                    Ok(()),
                    "invalid {loc:?} body for {preset:?}/{completed_phase:?}: {:?}",
                    n.body
                );
            }
        }
    }
    const { assert!(FOCUS_TIMER_NOTIF_EXT_ID > 1_000_000) };
}

#[test]
fn focus_timer_all_helpers_obey_strict_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for preset in FocusPreset::ALL {
            for s in [
                preset.label(loc),
                preset.short_label(loc),
                preset.spec_tooltip(loc),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "invalid {loc:?} preset copy: {s:?}"
                );
            }
            for phase in [FocusPhase::Work, FocusPhase::Break] {
                for status in [
                    FocusRunStatus::Idle,
                    FocusRunStatus::Running,
                    FocusRunStatus::Paused,
                ] {
                    let cap = format_status_caption(preset, phase, status, loc);
                    assert_eq!(
                        validate_single_language_copy(loc, cap),
                        Ok(()),
                        "invalid {loc:?} status copy: {cap:?}"
                    );
                }
            }
        }
        let done = format_completed_sessions(3, loc);
        assert_eq!(validate_single_language_copy(loc, &done), Ok(()));
    }
}

#[test]
fn focus_timer_widget_zero_timers_when_idle_or_paused_and_swaps_on_unmap() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let section = FocusTimerSection::build(&model, &ui_tx);

        // Idle: ZERO timers
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());
        assert_eq!(section.countdown_text(), "25:00");

        // Mapped + Running => 1 Hz UI tick ONLY, no bg one-shot
        section.set_mapped_for_test(true);
        section.play_pause_btn.emit_clicked();
        assert!(section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Unmapped/Unrealized + Running => stops UI tick, schedules single bg one-shot
        section.set_mapped_for_test(false);
        assert!(!section.has_ui_tick());
        assert!(section.has_bg_oneshot());

        // Re-mapped + Running => cancels bg one-shot, resumes 1 Hz UI tick
        section.set_mapped_for_test(true);
        assert!(section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Paused => ZERO timers
        section.play_pause_btn.emit_clicked();
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());

        // Start in background, then Reset => ZERO timers
        section.set_mapped_for_test(false);
        section.play_pause_btn.emit_clicked();
        assert!(section.has_bg_oneshot());
        section.reset_btn.emit_clicked();
        assert!(!section.has_ui_tick());
        assert!(!section.has_bg_oneshot());
    });
}

#[test]
fn focus_timer_survives_unrealize_rebuild_with_exact_remaining_time() {
    use std::time::{Duration, Instant};

    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();

        let first = FocusTimerSection::build(&model, &ui_tx);
        let shared_state = first.state_handle();
        let started_ago = Instant::now() - Duration::from_secs(90);
        {
            let mut st = shared_state.borrow_mut();
            st.set_preset(FocusPreset::Pomodoro);
            st.start_at(started_ago);
        }
        drop(first);

        // Rebuild a fresh section reusing the Instant-based state (simulating full unrealize rebuild).
        let rebuilt = FocusTimerSection::build_with_state(&model, shared_state, &ui_tx);
        let text = rebuilt.countdown_text();
        assert!(
            text == "23:30" || text == "23:29",
            "expected ~23:30 remaining after rebuild, got {text}"
        );
        assert!(rebuilt.status_text().contains("专注") || rebuilt.status_text().contains("Focus"));
        assert_eq!(rebuilt.sessions_text(), format_completed_sessions(0, model.locale()));
    });
}

#[test]
fn focus_timer_quick_deck_accordion_and_strict_copy_in_both_locales() {
    crate::run_on_gtk_test_thread(move || {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.QuickDeckFocusUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, ui_tx);

        // Collapsible drawer starts closed and participates in Quick Deck accordion
        assert!(!deck.focus_timer.controls_revealer.reveals_child());
        deck.focus_timer.expand_btn.emit_clicked();
        assert!(deck.focus_timer.controls_revealer.reveals_child());
        assert!(!deck.audio_brightness.sink_revealer.reveals_child());

        deck.audio_brightness.sink_expand_btn.emit_clicked();
        assert!(!deck.focus_timer.controls_revealer.reveals_child());
        assert!(deck.audio_brightness.sink_revealer.reveals_child());

        // Switching presets via drawer updates countdown and stays strictly single-language
        deck.focus_timer.expand_btn.emit_clicked();
        deck.focus_timer.preset_btns[1].emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "50:00");
        deck.focus_timer.preset_btns[2].emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "20:00");
        deck.focus_timer.skip_btn.emit_clicked();
        assert_eq!(deck.focus_timer.countdown_text(), "00:20");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            model.snapshot.locale = loc;
            deck.sync_from_model(&model);
            let pairs = crate::surfaces::collect_widget_copy_strings(&deck.focus_timer.card);
            assert!(!pairs.is_empty());
            for (ctx, txt) in pairs {
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "invalid {loc:?} focus timer copy at {ctx}: {txt:?}"
                );
            }
        }
    });
}
