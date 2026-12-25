//! Focused unit tests for `wayland_locker::state` hardening invariants:
//! PAM result/spawn-recovery state transitions, visual animation state derivation,
//! finite pointer guards, pending-output deduplication/bounds, hot-unplug hover redraw,
//! and backspace-repeat state clearing.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;

use super::input_and_globals::is_finite_pointer_point;
use super::render_outputs::should_accept_pending_output;
use super::{LockerState, MAX_LOCK_OUTPUTS};
use crate::media_status::{LockStatusSnapshot, MediaControlAction, NowPlayingSnapshot};
use crate::renderer::AuthVisualState;
use crate::security::{LockAuthError, SecretPasswordBuffer};
use crate::wayland_locker::shm_surface::PamResultMsg;
use crate::xkb::XkbKeyboardState;

fn make_state() -> LockerState {
    let (pam_tx, _pam_rx) = mpsc::channel();
    let (_r, w) = create_nonblocking_pipe().unwrap();
    let mut xkb = XkbKeyboardState::new().unwrap();
    assert!(xkb.load_default_rmlvo());
    LockerState {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        wallpaper_path: None,
        decoded_wallpaper: None,
        username: "tester".to_string(),
        locale: UiLocale::EnUs,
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

    // Authenticated result clears password and error message and returns Idle.
    state.password.push_utf8("secret");
    assert!(state.apply_pam_result(PamResultMsg::Authenticated));
    assert!(state.password.is_empty());
    assert_eq!(state.last_error_message, None);
    state.error_started = None;
    assert!(!state.is_animating(base + Duration::from_secs(5)));
    assert!(matches!(
        state.current_auth_visual_state(base + Duration::from_secs(5)),
        AuthVisualState::Idle { .. }
    ));
}

#[test]
fn pointer_finite_guard_and_pending_output_dedup_bounds() {
    assert!(is_finite_pointer_point(0.0, 0.0));
    assert!(is_finite_pointer_point(1920.5, -42.25));
    assert!(!is_finite_pointer_point(f64::NAN, 10.0));
    assert!(!is_finite_pointer_point(10.0, f64::INFINITY));
    assert!(!is_finite_pointer_point(f64::NEG_INFINITY, 0.0));

    // Pending output deduplication and hard MAX_LOCK_OUTPUTS cap.
    assert!(should_accept_pending_output(0, [10, 20], 30));
    assert!(!should_accept_pending_output(0, [10, 20], 10));
    assert!(should_accept_pending_output(MAX_LOCK_OUTPUTS - 2, [10], 20));
    assert!(!should_accept_pending_output(MAX_LOCK_OUTPUTS - 1, [10], 20));
    assert!(!should_accept_pending_output(MAX_LOCK_OUTPUTS, [], 99));

    let mut state = make_state();
    state.status_snapshot.media = Some(NowPlayingSnapshot {
        bus_name: "org.mpris.MediaPlayer2.mpv".into(),
        player_identity: "mpv".into(),
        title: "Track".into(),
        artist: "Artist".into(),
        playing: true,
    });
    state.pointer_output = Some(7);
    state.pointer_logical_pos = (f64::NAN, 100.0);
    assert_eq!(state.hit_test_pointer_media_button(), None);

    // Hot-unplugging hovered output schedules redraw when clearing hovered_media_btn.
    state.hovered_media_btn = Some(MediaControlAction::PlayPause);
    state.needs_redraw = false;
    state.handle_global_remove(7);
    assert_eq!(state.pointer_output, None);
    assert_eq!(state.hovered_media_btn, None);
    assert!(state.needs_redraw);

    // Hot-unplugging seat also schedules redraw when clearing hovered_media_btn.
    state.seat_global_name = Some(9);
    state.hovered_media_btn = Some(MediaControlAction::Next);
    state.needs_redraw = false;
    state.handle_global_remove(9);
    assert_eq!(state.hovered_media_btn, None);
    assert!(state.needs_redraw);

    // Clear (Esc = 1) and Submit (Enter = 28) both clear stale last_backspace_repeat.
    state.held_backspace_key = Some(14);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(1, true);
    assert_eq!(state.last_backspace_repeat, None);

    state.held_backspace_key = Some(14);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(28, true);
    assert_eq!(state.last_backspace_repeat, None);
}
