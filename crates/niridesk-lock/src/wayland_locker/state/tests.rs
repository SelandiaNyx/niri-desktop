//! Focused unit tests for `wayland_locker::state` hardening invariants:
//! PAM result/spawn-recovery state transitions, visual animation state derivation,
//! finite pointer guards, pending-output deduplication/bounds/overflow,
//! hot-unplug hover redraw, keyboard event handling, and `u32::MAX` attempt saturation.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, default_preset, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;

use super::input_and_globals::is_finite_pointer_point;
use super::render_outputs::should_accept_pending_output;
use super::{LockerState, MAX_LOCK_OUTPUTS};
use crate::media_status::{LockStatusSnapshot, MediaControlAction, NowPlayingSnapshot};
use crate::renderer::AuthVisualState;
use crate::security::{LockAuthError, SecretPasswordBuffer};
use crate::wayland_locker::shm_surface::{ERROR_BANNER_DURATION, PamResultMsg, SHAKE_DURATION};
use crate::xkb::XkbKeyboardState;

const EVDEV_ESC: u32 = 1;
const EVDEV_BACKSPACE: u32 = 14;
const EVDEV_ENTER: u32 = 28;
const EVDEV_A: u32 = 30;

fn make_state() -> LockerState {
    make_state_with_options(UiLocale::EnUs, false)
}

fn make_state_with_options(locale: UiLocale, reduced_motion: bool) -> LockerState {
    let (pam_tx, _pam_rx) = mpsc::channel();
    let (_r, w) = create_nonblocking_pipe().unwrap();
    let mut xkb = XkbKeyboardState::new().unwrap();
    assert!(xkb.load_default_rmlvo());
    LockerState {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, reduced_motion),
        wallpaper_path: None,
        decoded_wallpaper: None,
        username: "tester".to_string(),
        locale,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: None,
        keyboard: None,
        pointer: None,
        pointer_output: None,
        pointer_logical_pos: (0.0, 0.0),
        hovered_media_btn: None,
        lock_manager: None,
        fractional_manager: None,
        viewporter: None,
        session_lock: None,
        pending_outputs: Vec::new(),
        outputs: HashMap::new(),
        xkb,
        password: SecretPasswordBuffer::new(),
        caps_lock_active: false,
        active_layout_short: None,
        repeat_rate_hz: 35,
        repeat_delay_ms: 250,
        held_backspace_key: None,
        held_backspace_since: None,
        last_backspace_repeat: None,
        is_locked: false,
        lock_finished: false,
        unlocked_cleanly: false,
        verifying: false,
        verifying_started: None,
        verifying_char_count: 0,
        failed_attempts: 0,
        error_started: None,
        last_error_message: None,
        start_instant: Instant::now(),
        needs_redraw: false,
        hide_media: false,
        status_snapshot: LockStatusSnapshot::default(),
        status_worker: None,
        pam_tx,
        pam_wakeup_write: Arc::new(w),
    }
}

fn sample_media() -> NowPlayingSnapshot {
    NowPlayingSnapshot {
        bus_name: "org.mpris.MediaPlayer2.mpv".into(),
        player_identity: "mpv".into(),
        title: "Track".into(),
        artist: "Artist".into(),
        playing: true,
    }
}

#[test]
fn pam_result_and_spawn_recovery_reset_verifying_and_track_attempts() {
    let mut state = make_state();
    let base = Instant::now();
    state.start_instant = base;

    // Verifying state drives animation and visual state until reset.
    state.verifying = true;
    state.verifying_started = Some(base);
    state.verifying_char_count = 5;
    assert!(state.is_animating(base + Duration::from_millis(50)));
    assert!(matches!(
        state.current_auth_visual_state(base + Duration::from_millis(100)),
        AuthVisualState::Verifying { char_count: 5, .. }
    ));

    // Spawn failure resets verifying without incrementing failed_attempts.
    let spawn_err = io::Error::new(io::ErrorKind::WouldBlock, "EAGAIN");
    state.recover_from_pam_spawn_failure(&spawn_err);
    assert!(!state.verifying);
    assert!(state.verifying_started.is_none());
    assert_eq!(state.verifying_char_count, 0);
    assert_eq!(state.failed_attempts, 0);
    assert!(state.last_error_message.is_some());
    assert!(state.needs_redraw);

    // PAM rejection increments failed_attempts and activates shake/error visual state.
    state.needs_redraw = false;
    state.verifying = true;
    state.verifying_started = Some(base);
    state.verifying_char_count = 4;
    let authed = state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
        message: "Account locked".to_string(),
    }));
    assert!(!authed);
    assert!(!state.verifying);
    assert!(state.verifying_started.is_none());
    assert_eq!(state.verifying_char_count, 0);
    assert_eq!(state.failed_attempts, 1);
    assert!(state.needs_redraw);
    let err_t = state.error_started.unwrap();
    assert!(state.is_animating(err_t + Duration::from_millis(50)));
    assert!(matches!(
        state.current_auth_visual_state(err_t + Duration::from_millis(50)),
        AuthVisualState::Error { failed_attempts: 1, .. }
    ));

    // Authenticated result clears password, error_started, and error message and returns Idle.
    state.password.push_utf8("secret");
    assert!(state.apply_pam_result(PamResultMsg::Authenticated));
    assert!(state.password.is_empty());
    assert!(state.error_started.is_none());
    assert_eq!(state.last_error_message, None);
    assert!(!state.is_animating(err_t + Duration::from_millis(50)));
    assert!(matches!(
        state.current_auth_visual_state(err_t + Duration::from_millis(50)),
        AuthVisualState::Idle { .. }
    ));
}

#[test]
fn authenticated_pam_result_clears_error_started_and_shake_animation() {
    let mut state = make_state();
    let err_t = Instant::now();
    state.start_instant = err_t;
    state.verifying = true;
    state.verifying_started = Some(err_t);
    state.verifying_char_count = 6;
    state.failed_attempts = 2;
    state.error_started = Some(err_t);
    state.last_error_message = Some("Authentication failed".to_string());
    state.password.push_utf8("correct-horse");

    assert!(state.apply_pam_result(PamResultMsg::Authenticated));
    assert!(!state.verifying);
    assert!(state.verifying_started.is_none());
    assert_eq!(state.verifying_char_count, 0);
    assert!(state.password.is_empty());
    assert!(state.error_started.is_none());
    assert!(state.last_error_message.is_none());
    assert!(!state.is_animating(err_t + Duration::from_millis(10)));
    assert!(matches!(
        state.current_auth_visual_state(err_t + Duration::from_millis(10)),
        AuthVisualState::Idle { .. }
    ));
}

#[test]
fn pam_spawn_recovery_and_rejection_emit_single_language_copy_both_locales() {
    for locale in UiLocale::ALL {
        let mut state = make_state_with_options(locale, false);
        let spawn_err = io::Error::new(io::ErrorKind::WouldBlock, "EAGAIN");
        state.recover_from_pam_spawn_failure(&spawn_err);
        let spawn_msg = state.last_error_message.as_deref().unwrap();
        assert_eq!(validate_single_language_copy(locale, spawn_msg), Ok(()));

        for raw in [
            "Account locked by faillock\u{202E}\x07\n",
            "Password expired; must change",
            "maxtries exceeded",
            "unable to resolve current posix username",
            "PAM service module is unknown",
        ] {
            state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
                message: raw.to_string(),
            }));
            let msg = state.last_error_message.as_deref().unwrap();
            assert_eq!(validate_single_language_copy(locale, msg), Ok(()));
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\x07'));
            assert!(!msg.contains('\n'));
        }
    }
}

#[test]
fn pam_rejection_saturates_failed_attempts_and_sanitizes_unknown_errors() {
    let mut state = make_state();
    state.failed_attempts = u32::MAX;
    let authed = state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
        message: "secret_token_never_echo\u{202E}\x1b[31m".to_string(),
    }));
    assert!(!authed);
    assert_eq!(state.failed_attempts, u32::MAX);
    assert_eq!(state.last_error_message, None);
    assert!(state.error_started.is_some());
    assert!(state.needs_redraw);
}

#[test]
fn submit_password_ignores_empty_buffer_and_active_verification() {
    let mut state = make_state();
    // Empty password must never spawn a worker or enter verifying state.
    state.submit_password();
    assert!(!state.verifying);
    assert!(state.verifying_started.is_none());
    assert_eq!(state.verifying_char_count, 0);

    // Already verifying must preserve existing password and verifying metadata.
    state.password.push_utf8("hunter2");
    state.verifying = true;
    state.verifying_char_count = 3;
    let started = Instant::now();
    state.verifying_started = Some(started);
    state.submit_password();
    assert!(state.verifying);
    assert_eq!(state.verifying_char_count, 3);
    assert_eq!(state.verifying_started, Some(started));
    assert_eq!(state.password.char_count(), 7);
}

#[test]
fn auth_visual_state_and_animation_boundaries_with_reduced_motion_and_clock_skew() {
    let base = Instant::now();

    // Normal motion: verifying pulse, shake vs banner expiration, typing, idle breath.
    let mut state = make_state_with_options(UiLocale::EnUs, false);
    state.start_instant = base;

    // Missing verifying_started falls back to spinner_phase 0.0.
    state.verifying = true;
    state.verifying_started = None;
    state.verifying_char_count = 2;
    assert_eq!(
        state.current_auth_visual_state(base),
        AuthVisualState::Verifying {
            char_count: 2,
            spinner_phase: 0.0,
        }
    );
    assert!(state.is_animating(base));

    // Clock skew (now < verifying_started) saturates cleanly to 0.0.
    state.verifying_started = Some(base + Duration::from_secs(10));
    match state.current_auth_visual_state(base) {
        AuthVisualState::Verifying { spinner_phase, .. } => {
            assert_eq!(spinner_phase, 0.0);
        }
        other => panic!("expected Verifying, got {other:?}"),
    }

    // Error state: animating strictly before SHAKE_DURATION, still Error before ERROR_BANNER_DURATION.
    state.verifying = false;
    state.error_started = Some(base);
    state.failed_attempts = 2;
    assert!(state.is_animating(base));
    assert!(state.is_animating(base + SHAKE_DURATION - Duration::from_millis(1)));
    assert!(!state.is_animating(base + SHAKE_DURATION));
    assert!(matches!(
        state.current_auth_visual_state(base + SHAKE_DURATION),
        AuthVisualState::Error {
            failed_attempts: 2,
            shake_offset_px,
        } if shake_offset_px == 0.0
    ));
    assert!(matches!(
        state.current_auth_visual_state(base + ERROR_BANNER_DURATION - Duration::from_millis(1)),
        AuthVisualState::Error { failed_attempts: 2, .. }
    ));

    // Past ERROR_BANNER_DURATION, falls back to Typing when password non-empty or Idle otherwise.
    state.password.push_utf8("ab");
    assert_eq!(
        state.current_auth_visual_state(base + ERROR_BANNER_DURATION),
        AuthVisualState::Typing { char_count: 2 }
    );
    state.password.clear();
    assert!(matches!(
        state.current_auth_visual_state(base + ERROR_BANNER_DURATION),
        AuthVisualState::Idle { breath_phase } if (0.0..1.0).contains(&breath_phase)
    ));

    // Reduced motion: never animates, pins spinner_phase=0.5, shake=0.0, breath=0.25.
    let mut rm = make_state_with_options(UiLocale::EnUs, true);
    rm.start_instant = base;
    rm.verifying = true;
    rm.verifying_started = Some(base);
    rm.verifying_char_count = 4;
    assert!(!rm.is_animating(base + Duration::from_millis(50)));
    assert_eq!(
        rm.current_auth_visual_state(base + Duration::from_millis(50)),
        AuthVisualState::Verifying {
            char_count: 4,
            spinner_phase: 0.5,
        }
    );

    rm.verifying = false;
    rm.error_started = Some(base);
    rm.failed_attempts = 1;
    assert!(!rm.is_animating(base + Duration::from_millis(10)));
    assert_eq!(
        rm.current_auth_visual_state(base + Duration::from_millis(10)),
        AuthVisualState::Error {
            failed_attempts: 1,
            shake_offset_px: 0.0,
        }
    );

    rm.error_started = None;
    assert_eq!(
        rm.current_auth_visual_state(base + Duration::from_secs(2)),
        AuthVisualState::Idle { breath_phase: 0.25 }
    );
}

#[test]
fn pointer_finite_guard_and_pending_output_dedup_bounds() {
    assert!(is_finite_pointer_point(0.0, 0.0));
    assert!(is_finite_pointer_point(-0.0, f64::MIN_POSITIVE));
    assert!(is_finite_pointer_point(1920.5, -42.25));
    assert!(is_finite_pointer_point(f64::MAX, f64::MIN));
    assert!(!is_finite_pointer_point(f64::NAN, 10.0));
    assert!(!is_finite_pointer_point(10.0, f64::NAN));
    assert!(!is_finite_pointer_point(10.0, f64::INFINITY));
    assert!(!is_finite_pointer_point(f64::NEG_INFINITY, 0.0));

    // Pending output deduplication, hard MAX_LOCK_OUTPUTS cap, and saturating_add overflow safety.
    assert!(should_accept_pending_output(0, [10, 20], 30));
    assert!(!should_accept_pending_output(0, [10, 20], 10));
    assert!(!should_accept_pending_output(0, [10, 20], 20));
    assert!(should_accept_pending_output(MAX_LOCK_OUTPUTS - 2, [10], 20));
    assert!(!should_accept_pending_output(MAX_LOCK_OUTPUTS - 1, [10], 20));
    assert!(!should_accept_pending_output(MAX_LOCK_OUTPUTS, [], 99));
    assert!(!should_accept_pending_output(usize::MAX, [1, 2], 3));

    let mut state = make_state();
    state.status_snapshot.media = Some(sample_media());
    state.pointer_output = Some(7);
    state.pointer_logical_pos = (f64::NAN, 100.0);
    assert_eq!(state.hit_test_pointer_media_button(), None);

    // Non-matching global removal leaves pointer/seat/hover/redraw untouched.
    state.hovered_media_btn = Some(MediaControlAction::PlayPause);
    state.seat_global_name = Some(9);
    state.needs_redraw = false;
    state.handle_global_remove(42);
    assert_eq!(state.pointer_output, Some(7));
    assert_eq!(state.seat_global_name, Some(9));
    assert_eq!(state.hovered_media_btn, Some(MediaControlAction::PlayPause));
    assert!(!state.needs_redraw);

    // Hot-unplugging hovered output schedules redraw when clearing hovered_media_btn.
    state.handle_global_remove(7);
    assert_eq!(state.pointer_output, None);
    assert_eq!(state.hovered_media_btn, None);
    assert!(state.needs_redraw);

    // Hot-unplugging non-hovered output does NOT trigger spurious redraw.
    state.pointer_output = Some(8);
    state.needs_redraw = false;
    state.handle_global_remove(8);
    assert_eq!(state.pointer_output, None);
    assert!(!state.needs_redraw);

    // Hot-unplugging seat clears hover and backspace repeat state and schedules redraw.
    state.hovered_media_btn = Some(MediaControlAction::Next);
    state.held_backspace_key = Some(EVDEV_BACKSPACE);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.pointer_output = Some(11);
    state.needs_redraw = false;
    state.handle_global_remove(9);
    assert_eq!(state.seat_global_name, None);
    assert_eq!(state.pointer_output, None);
    assert_eq!(state.hovered_media_btn, None);
    assert_eq!(state.held_backspace_key, None);
    assert_eq!(state.held_backspace_since, None);
    assert_eq!(state.last_backspace_repeat, None);
    assert!(state.needs_redraw);
}

#[test]
fn hit_test_hover_sync_and_media_dispatch_guards() {
    let mut state = make_state();
    state.status_snapshot.media = Some(sample_media());
    state.pointer_output = Some(1);
    state.pointer_logical_pos = (100.0, 100.0);

    // Missing output in map yields None.
    assert_eq!(state.hit_test_pointer_media_button(), None);

    // hide_media suppresses hit-testing even with media present.
    state.hide_media = true;
    assert_eq!(state.hit_test_pointer_media_button(), None);
    state.hide_media = false;

    // Media cleared -> None.
    state.status_snapshot.media = None;
    assert_eq!(state.hit_test_pointer_media_button(), None);

    // update_pointer_hover flips Some -> None and sets needs_redraw; second call is a no-op.
    state.hovered_media_btn = Some(MediaControlAction::Previous);
    state.needs_redraw = false;
    state.update_pointer_hover();
    assert_eq!(state.hovered_media_btn, None);
    assert!(state.needs_redraw);

    state.needs_redraw = false;
    state.update_pointer_hover();
    assert!(!state.needs_redraw);

    // Missing status_worker makes sync/dispatch safe no-ops.
    state.sync_status_snapshot();
    assert!(!state.needs_redraw);
    state.dispatch_media_action(MediaControlAction::PlayPause);
    state.verifying = true;
    state.dispatch_media_action(MediaControlAction::Next);
    state.hide_media = true;
    state.dispatch_media_action(MediaControlAction::Previous);
}

#[test]
fn keyboard_events_manage_password_errors_backspace_repeat_and_verifying_guard() {
    let mut state = make_state();
    state.error_started = Some(Instant::now());
    state.last_error_message = Some("old error".to_string());

    // Inserting 'a' clears error banner, appends char, and schedules redraw.
    state.handle_key_event(EVDEV_A, true);
    assert_eq!(state.password.char_count(), 1);
    assert!(state.error_started.is_none());
    assert!(state.last_error_message.is_none());
    assert!(state.needs_redraw);

    // While verifying, key presses are completely ignored.
    state.verifying = true;
    state.needs_redraw = false;
    state.handle_key_event(EVDEV_A, true);
    state.handle_key_event(EVDEV_BACKSPACE, true);
    state.handle_key_event(EVDEV_ESC, true);
    assert_eq!(state.password.char_count(), 1);
    assert!(!state.needs_redraw);
    state.verifying = false;

    // Backspace press records repeat tracking and pops char.
    state.needs_redraw = false;
    state.handle_key_event(EVDEV_BACKSPACE, true);
    assert_eq!(state.password.char_count(), 0);
    assert_eq!(state.held_backspace_key, Some(EVDEV_BACKSPACE));
    assert!(state.held_backspace_since.is_some());
    assert_eq!(state.last_backspace_repeat, None);
    assert!(state.needs_redraw);

    // Releasing an unrelated key keeps backspace repeat state intact.
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(EVDEV_A, false);
    assert_eq!(state.held_backspace_key, Some(EVDEV_BACKSPACE));
    assert!(state.last_backspace_repeat.is_some());

    // Releasing backspace clears repeat state.
    state.handle_key_event(EVDEV_BACKSPACE, false);
    assert_eq!(state.held_backspace_key, None);
    assert_eq!(state.held_backspace_since, None);
    assert_eq!(state.last_backspace_repeat, None);

    // Clear (Esc) clears password and stale backspace repeat state.
    state.password.push_utf8("xy");
    state.held_backspace_key = Some(EVDEV_BACKSPACE);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(EVDEV_ESC, true);
    assert!(state.password.is_empty());
    assert_eq!(state.held_backspace_key, None);
    assert_eq!(state.last_backspace_repeat, None);

    // Submit (Enter) with empty password clears stale backspace repeat without entering verifying.
    state.held_backspace_key = Some(EVDEV_BACKSPACE);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(EVDEV_ENTER, true);
    assert!(!state.verifying);
    assert_eq!(state.held_backspace_key, None);
    assert_eq!(state.last_backspace_repeat, None);
}
