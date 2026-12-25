//! Focused unit tests for `wayland_greeter::input_actions` submodules.
//!
//! - **Owns**: Offline state-machine tests covering `auth_flow`, `keyboard`, `pointer_hotplug`,
//!   and `visual_state` without requiring a live Wayland compositor or `greetd` socket.
//! - **Does NOT own**: Integration smoke tests (`wayland_greeter::tests`).
//! - **Safety & isolation**: Zero-GTK; verifies credential clearing on submission/cancel, input
//!   length caps and control filtering, hotplug cleanup, and `reduced_motion` visual determinism.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_lock::security::SecretPasswordBuffer;
use niridesk_lock::xkb::XkbKeyboardState;

use super::super::shm_surface::{ActivePamChallenge, ERROR_BANNER_DURATION, WorkerCmd, WorkerEvent};
use super::super::state::GreeterState;
use super::{compute_auth_visual_state, compute_pam_banner};
use crate::ipc::AuthMessageType;
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HoveredTarget};
use crate::session::{DesktopSession, LoginUser};

fn make_state(users: Vec<LoginUser>) -> (GreeterState, mpsc::Receiver<WorkerCmd>) {
    let Some(mut xkb) = XkbKeyboardState::new() else {
        panic!("XkbKeyboardState::new failed");
    };
    assert!(xkb.load_default_rmlvo());
    let username_text = users
        .first()
        .map(|u| u.username.clone())
        .unwrap_or_default();
    let (worker_tx, worker_rx) = mpsc::channel();
    let state = GreeterState {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        wallpaper_path: None,
        decoded_wallpaper: None,
        locale: UiLocale::EnUs,
        users,
        active_user_idx: 0,
        username_text,
        sessions: vec![DesktopSession::default_niri()],
        active_session_idx: 0,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: Some(42),
        keyboard: None,
        pointer: None,
        cursor_shape_mgr: None,
        cursor_shape_dev: None,
        layer_shell: None,
        xdg_wm_base: None,
        fractional_manager: None,
        viewporter: None,
        pending_outputs: Vec::new(),
        startup_bound: false,
        outputs: HashMap::new(),
        xkb,
        password: SecretPasswordBuffer::new(),
        focus: GreeterFocus::Password,
        active_challenge: None,
        caps_lock_active: false,
        active_layout_short: None,
        battery_status: None,
        last_battery_poll: Instant::now(),
        repeat_rate_hz: 35,
        repeat_delay_ms: 250,
        held_backspace_key: None,
        held_backspace_since: None,
        last_backspace_repeat: None,
        pointer_output: Some(7),
        pointer_logical_pos: (0.0, 0.0),
        pointer_enter_serial: 0,
        hovered: Some(HoveredTarget::SubmitButton),
        last_cursor_shape: None,
        verifying: false,
        starting_session: false,
        verifying_started: None,
        verifying_char_count: 0,
        failed_attempts: 0,
        error_started: None,
        error_detail: None,
        pending_power_confirm: None,
        session_started_cleanly: false,
        closed_by_compositor: false,
        start_instant: Instant::now(),
        needs_redraw: false,
        worker_tx,
    };
    (state, worker_rx)
}

fn two_users() -> Vec<LoginUser> {
    vec![
        LoginUser {
            username: "alice".to_string(),
            display_name: None,
            uid: Some(1000),
        },
        LoginUser {
            username: "bob".to_string(),
            display_name: None,
            uid: Some(1001),
        },
    ]
}

#[test]
fn single_user_cycle_toggles_focus_and_multi_user_cancels_challenge() {
    let single = vec![LoginUser {
        username: "solo".to_string(),
        display_name: None,
        uid: Some(1000),
    }];
    let (mut state, _rx) = make_state(single);
    assert_eq!(state.focus, GreeterFocus::Password);
    state.cycle_user(1);
    assert_eq!(state.focus, GreeterFocus::Username);
    state.cycle_user(-1);
    assert_eq!(state.focus, GreeterFocus::Password);

    let (mut multi, rx) = make_state(two_users());
    multi.password.push_utf8("secret");
    multi.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    multi.cycle_user(-1);
    assert_eq!(multi.username_text, "bob");
    assert!(multi.password.is_empty());
    assert!(multi.active_challenge.is_none());
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Cancel)));
}

#[test]
fn submit_visible_challenge_and_empty_username_handling() {
    let (mut state, rx) = make_state(two_users());

    // Empty username redirects focus back to username instead of submitting.
    state.username_text = "   ".to_string();
    state.submit_credentials();
    assert_eq!(state.focus, GreeterFocus::Username);
    assert!(!state.verifying);
    assert!(rx.try_recv().is_err());

    // Visible PAM challenge submits text bytes and clears active_challenge.
    state.focus = GreeterFocus::Password;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: "123456".to_string(),
    });
    state.submit_credentials();
    assert!(state.verifying);
    assert_eq!(state.verifying_char_count, 6);
    assert!(state.active_challenge.is_none());
    match rx.try_recv() {
        Ok(WorkerCmd::AnswerChallenge { secret, .. }) => assert_eq!(secret.0, b"123456"),
        _ => panic!("expected WorkerCmd::AnswerChallenge"),
    }
}

#[test]
fn worker_event_transitions_cover_prompt_blank_failure_and_session_started() {
    let (mut state, _rx) = make_state(two_users());
    state.verifying = true;
    state.apply_worker_event(WorkerEvent::NeedsPrompt {
        prompt_type: AuthMessageType::Visible,
        prompt: "Token".to_string(),
        banner: Some("Enter token".to_string()),
    });
    assert!(!state.verifying);
    assert_eq!(state.focus, GreeterFocus::Password);
    assert!(state.active_challenge.is_some());

    state.failed_attempts = u32::MAX;
    state.apply_worker_event(WorkerEvent::Failed {
        description: "   ".to_string(),
    });
    assert_eq!(state.failed_attempts, u32::MAX);
    assert!(state.error_detail.is_none());
    assert!(state.active_challenge.is_none());

    state.password.push_utf8("pw");
    state.apply_worker_event(WorkerEvent::SessionStarted);
    assert!(state.starting_session);
    assert!(state.session_started_cleanly);
    assert!(state.password.is_empty());
}

#[test]
fn keyboard_enforces_username_and_visible_challenge_caps_and_backspace_target() {
    let (mut state, _rx) = make_state(two_users());
    state.focus = GreeterFocus::Username;
    state.username_text = "a".repeat(63);
    state.handle_key_event(30, true); // 'a' -> hits 64
    state.handle_key_event(30, true); // dropped at cap
    assert_eq!(state.username_text.len(), 64);
    assert!(state.pop_active_input_char());
    assert_eq!(state.username_text.len(), 63);

    // Visible PAM challenge caps at 256 bytes and pops cleanly.
    state.focus = GreeterFocus::Password;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: "x".repeat(255),
    });
    state.handle_key_event(30, true); // 'a' -> hits 256
    state.handle_key_event(30, true); // dropped at cap
    let len_after_insert = state
        .active_challenge
        .as_ref()
        .map(|c| c.visible_text.len());
    assert_eq!(len_after_insert, Some(256));
    assert!(state.pop_active_input_char());
    let len_after_pop = state
        .active_challenge
        .as_ref()
        .map(|c| c.visible_text.len());
    assert_eq!(len_after_pop, Some(255));

    // Releasing held backspace clears repeat tracking even while verifying.
    state.verifying = true;
    state.held_backspace_key = Some(14);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());
    state.handle_key_event(14, false);
    assert!(state.held_backspace_key.is_none());
    assert!(state.held_backspace_since.is_none());
    assert!(state.last_backspace_repeat.is_none());
}

#[test]
fn global_remove_clears_matching_pointer_output_and_seat_state_only() {
    let (mut state, _rx) = make_state(two_users());
    state.held_backspace_key = Some(14);
    state.held_backspace_since = Some(Instant::now());
    state.last_backspace_repeat = Some(Instant::now());

    // Unrelated global leaves state intact.
    state.handle_global_remove(999);
    assert_eq!(state.pointer_output, Some(7));
    assert_eq!(state.seat_global_name, Some(42));
    assert_eq!(state.hovered, Some(HoveredTarget::SubmitButton));

    // Removing pointer output clears hover only.
    state.handle_global_remove(7);
    assert!(state.pointer_output.is_none());
    assert!(state.hovered.is_none());
    assert_eq!(state.seat_global_name, Some(42));

    // Removing seat clears seat name and held backspace tracking.
    state.handle_global_remove(42);
    assert!(state.seat_global_name.is_none());
    assert!(state.held_backspace_key.is_none());
    assert!(state.held_backspace_since.is_none());
    assert!(state.last_backspace_repeat.is_none());
}

#[test]
fn visual_state_and_pam_banner_respect_precedence_and_reduced_motion() {
    let now = Instant::now();
    let t0 = now - Duration::from_millis(500);
    let reduced = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, true);
    let mut pw = SecretPasswordBuffer::new();
    pw.push_utf8("pw");

    assert!(matches!(
        compute_auth_visual_state(
            now, &reduced, true, true, Some(t0), 2, None, Some(t0), 3, Some("e"), &pw, t0,
        ),
        GreeterAuthVisualState::StartingSession { spinner_phase } if (spinner_phase - 0.5).abs() < f64::EPSILON
    ));

    let err = compute_auth_visual_state(
        now, &reduced, false, false, None, 0, None, Some(t0), 2, Some("bad"), &pw, t0,
    );
    assert!(matches!(
        err,
        GreeterAuthVisualState::Error { failed_attempts: 2, shake_offset_px, detail: Some("bad") } if shake_offset_px == 0.0
    ));

    // Expired error falls back to TypingSecret; empty password falls back to reduced Idle phase.
    let expired = now - (ERROR_BANNER_DURATION + Duration::from_millis(10));
    assert!(matches!(
        compute_auth_visual_state(
            now, &reduced, false, false, None, 0, None, Some(expired), 2, Some("bad"), &pw, t0,
        ),
        GreeterAuthVisualState::TypingSecret { char_count: 2 }
    ));
    pw.clear();
    assert!(matches!(
        compute_auth_visual_state(
            now, &reduced, false, false, None, 0, None, None, 0, None, &pw, t0,
        ),
        GreeterAuthVisualState::Idle { breath_phase } if (breath_phase - 0.25).abs() < f64::EPSILON
    ));

    // Banner takes precedence over prompt as Info; whitespace-only returns None.
    let with_banner = ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: Some("Notice".to_string()),
        visible_text: String::new(),
    };
    let banner = compute_pam_banner(Some(&with_banner));
    assert_eq!(banner.map(|b| (b.kind, b.message)), Some((AuthMessageType::Info, "Notice")));

    let blank = ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "  ".to_string(),
        banner: Some("\t".to_string()),
        visible_text: String::new(),
    };
    assert!(compute_pam_banner(Some(&blank)).is_none());
}
