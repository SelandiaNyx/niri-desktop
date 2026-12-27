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

use super::super::shm_surface::{
    ActivePamChallenge, ERROR_BANNER_DURATION, EVDEV_KEY_DOWN, EVDEV_KEY_F2, EVDEV_KEY_F3,
    EVDEV_KEY_F11, EVDEV_KEY_F12, EVDEV_KEY_TAB, EVDEV_KEY_UP, WorkerCmd, WorkerEvent,
};
use super::super::state::GreeterState;
use super::{compute_auth_visual_state, compute_pam_banner};
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HoveredTarget};
use crate::session::{DesktopSession, LoginUser};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const EVDEV_KEY_ESC: u32 = 1;
const EVDEV_KEY_ENTER: u32 = 28;
const EVDEV_KEY_BACKSPACE: u32 = 14;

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
    let len_after_insert = state.active_challenge.as_ref().map(|c| c.visible_text.len());
    assert_eq!(len_after_insert, Some(256));
    assert!(state.pop_active_input_char());
    let len_after_pop = state.active_challenge.as_ref().map(|c| c.visible_text.len());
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

#[test]
fn apply_insert_text_filters_17_bidi_65_controls_and_18_unicode_ws() {
    let (mut state, _rx) = make_state(two_users());

    // Username mode rejects all 17 Bidi chars, all 65 C0+C1 controls, and all 25 Unicode WS.
    state.focus = GreeterFocus::Username;
    state.username_text.clear();
    for ch in ALL_17_BIDI {
        assert!(!state.apply_insert_text(&ch.to_string()), "bidi {ch:?}");
    }
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in &controls {
        assert!(!state.apply_insert_text(&ch.to_string()), "ctrl {ch:?}");
    }
    for ws in [' '].into_iter().chain(NON_CONTROL_UNICODE_WS_18) {
        assert!(!state.apply_insert_text(&ws.to_string()), "ws {ws:?}");
    }
    assert!(state.username_text.is_empty());

    // Mixed input keeps only valid printable scalars.
    assert!(state.apply_insert_text("a\u{202E}\x07\u{00A0} b\u{2066}"));
    assert_eq!(state.username_text, "ab");

    // Visible PAM challenge rejects Bidi & C0/C1 controls, but accepts the 19 non-control WS chars.
    state.focus = GreeterFocus::Password;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    for ch in ALL_17_BIDI {
        assert!(!state.apply_insert_text(&ch.to_string()), "vis bidi {ch:?}");
    }
    for ch in &controls {
        assert!(!state.apply_insert_text(&ch.to_string()), "vis ctrl {ch:?}");
    }
    for ws in [' '].into_iter().chain(NON_CONTROL_UNICODE_WS_18) {
        assert!(state.apply_insert_text(&ws.to_string()), "vis ws {ws:?}");
    }
    assert_eq!(state.active_challenge.as_ref().map(|c| c.visible_text.chars().count()), Some(19));
}

#[test]
fn apply_insert_text_respects_utf8_byte_boundaries_without_overshoot() {
    let (mut state, _rx) = make_state(two_users());

    // Username cap: 64 bytes.
    state.focus = GreeterFocus::Username;
    state.username_text = "a".repeat(62);
    assert!(!state.apply_insert_text("🦀")); // 4 bytes would reach 66
    assert_eq!(state.username_text.len(), 62);
    assert!(state.apply_insert_text("é")); // 2 bytes fits exactly at 64
    assert_eq!(state.username_text.len(), 64);
    assert!(state.pop_active_input_char());
    assert_eq!(state.username_text.len(), 62);

    // Visible challenge cap: 256 bytes.
    state.focus = GreeterFocus::Password;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: "x".repeat(253),
    });
    assert!(!state.apply_insert_text("🦀")); // 4 bytes would reach 257
    assert!(state.apply_insert_text("中")); // 3 bytes fits exactly at 256
    assert_eq!(state.active_challenge.as_ref().map(|c| c.visible_text.len()), Some(256));
    assert!(state.pop_active_input_char());
    assert_eq!(state.active_challenge.as_ref().map(|c| c.visible_text.len()), Some(253));

    // Empty insert returns false without mutating needs_redraw, but clears pending power confirm.
    state.needs_redraw = false;
    state.pending_power_confirm = Some((PowerAction::Reboot, Instant::now()));
    assert!(!state.apply_insert_text(""));
    assert!(state.pending_power_confirm.is_none());
    assert!(!state.needs_redraw);
}

#[test]
fn auth_flow_guards_and_session_user_cycling_edges() {
    let (mut state, rx) = make_state(two_users());
    let mut alt = DesktopSession::default_niri(); alt.name = "Alt".to_string(); state.sessions.push(alt);

    // Multi-session cycling wraps and clears pending power confirm.
    state.pending_power_confirm = Some((PowerAction::PowerOff, Instant::now()));
    state.cycle_session();
    assert_eq!(state.active_session_idx, 1);
    assert!(state.pending_power_confirm.is_none());
    state.cycle_session();
    assert_eq!(state.active_session_idx, 0);

    // While verifying, cycle_session / cycle_user / toggle_username_focus / submit are no-ops.
    state.verifying = true;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    state.cycle_session();
    state.cycle_user(1);
    state.toggle_username_focus();
    state.arm_or_execute_power(PowerAction::Reboot);
    state.submit_credentials();
    assert_eq!(state.active_session_idx, 0);
    assert_eq!(state.active_user_idx, 0);
    assert!(state.active_challenge.is_some());
    assert!(state.pending_power_confirm.is_none());
    assert!(rx.try_recv().is_err());

    // NOTE: In auth_flow.rs, `cycle_user` clears `error_started` but leaves `error_detail` set,
    // unlike `submit_credentials` and `KeyPressAction::Clear` which clear both.
    state.verifying = false;
    state.error_started = Some(Instant::now());
    state.error_detail = Some("old error".to_string());
    state.cycle_user(-3); // rem_euclid wraps to index 1
    assert_eq!(state.active_user_idx, 1);
    assert_eq!(state.username_text, "bob");
    assert!(state.error_started.is_none());
    assert_eq!(state.error_detail.as_deref(), Some("old error"));
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Cancel)));

    // toggle_username_focus restores active user if blank when returning to password.
    state.toggle_username_focus();
    assert_eq!(state.focus, GreeterFocus::Username);
    state.username_text = "  ".to_string();
    state.toggle_username_focus();
    assert_eq!(state.focus, GreeterFocus::Password);
    assert_eq!(state.username_text, "bob");

    // Normal login trims username and counts UTF-8 chars (not bytes) for password.
    state.username_text = "  alice  ".to_string();
    state.password.push_utf8("é中");
    state.submit_credentials();
    assert_eq!(state.verifying_char_count, 2);
    assert!(state.password.is_empty());
    match rx.try_recv() {
        Ok(WorkerCmd::BeginLogin { username, secret, .. }) => {
            assert_eq!(username, "alice");
            assert_eq!(secret.0, "é中".as_bytes());
        }
        _ => panic!("expected WorkerCmd::BeginLogin"),
    }

    // NOTE: For Visible PAM challenges, `submit_credentials` stores `secret_bytes.len()` (bytes)
    // in `verifying_char_count`, whereas normal login stores `password.char_count()` (scalars).
    state.verifying = false;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: "é".to_string(),
    });
    state.submit_credentials();
    assert_eq!(state.verifying_char_count, 2);
}

#[test]
fn hotkeys_and_clear_precedence_and_power_arming() {
    let (mut state, rx) = make_state(two_users());
    let mut alt = DesktopSession::default_niri(); alt.name = "Alt".to_string(); state.sessions.push(alt);

    // F2 cycles session, F3 cycles user, Tab toggles username focus.
    state.handle_key_event(EVDEV_KEY_F2, true);
    assert_eq!(state.active_session_idx, 1);
    state.handle_key_event(EVDEV_KEY_F3, true);
    assert_eq!(state.active_user_idx, 1);
    state.handle_key_event(EVDEV_KEY_TAB, true);
    assert_eq!(state.focus, GreeterFocus::Username);

    // Up/Down cycle user while focused on username with multiple users.
    state.handle_key_event(EVDEV_KEY_UP, true);
    assert_eq!(state.active_user_idx, 0);
    state.handle_key_event(EVDEV_KEY_DOWN, true);
    assert_eq!(state.active_user_idx, 1);

    // Enter in Username focus restores blank username and returns focus to Password.
    state.username_text = " ".to_string();
    state.handle_key_event(EVDEV_KEY_ENTER, true);
    assert_eq!(state.focus, GreeterFocus::Password);
    assert_eq!(state.username_text, "bob");
    assert!(rx.try_recv().is_err());

    // F11 arms Reboot; F12 replaces pending action with PowerOff (neither executes on first press).
    state.handle_key_event(EVDEV_KEY_F11, true);
    assert_eq!(state.pending_power_confirm.map(|(a, _)| a), Some(PowerAction::Reboot));
    state.handle_key_event(EVDEV_KEY_F12, true);
    assert_eq!(state.pending_power_confirm.map(|(a, _)| a), Some(PowerAction::PowerOff));

    // Esc clears pending_power_confirm first before clearing challenge or password.
    state.password.push_utf8("pw");
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert!(state.pending_power_confirm.is_none());
    assert!(state.active_challenge.is_some());
    assert!(!state.password.is_empty());

    // Next Esc cancels the active challenge and clears password.
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert!(state.active_challenge.is_none());
    assert!(state.password.is_empty());
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Cancel)));

    // Releasing an unrelated key keeps held_backspace_key intact.
    state.held_backspace_key = Some(EVDEV_KEY_BACKSPACE);
    state.handle_key_event(30, false);
    assert_eq!(state.held_backspace_key, Some(EVDEV_KEY_BACKSPACE));
    state.handle_key_event(EVDEV_KEY_BACKSPACE, false);
    assert!(state.held_backspace_key.is_none());
}

#[test]
fn visual_state_motion_enabled_clock_skew_and_pam_banner_fallbacks() {
    let now = Instant::now();
    let future = now + Duration::from_secs(5);
    let motion = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let mut pw = SecretPasswordBuffer::new();

    // Future start_instant / verifying_started must saturate cleanly to 0.0 (no panic).
    assert!(matches!(
        compute_auth_visual_state(
            now, &motion, true, false, Some(future), 0, None, None, 0, None, &pw, future,
        ),
        GreeterAuthVisualState::StartingSession { spinner_phase } if spinner_phase == 0.0
    ));
    assert!(matches!(
        compute_auth_visual_state(
            now, &motion, false, true, None, 4, None, None, 0, None, &pw, future,
        ),
        GreeterAuthVisualState::Verifying { char_count: 4, spinner_phase } if spinner_phase == 0.0
    ));
    assert!(matches!(
        compute_auth_visual_state(
            now, &motion, false, false, None, 0, None, None, 0, None, &pw, future,
        ),
        GreeterAuthVisualState::Idle { breath_phase } if breath_phase == 0.0
    ));

    // Active Visible challenge outranks unexpired Error banner.
    let visible = ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Code:".to_string(),
        banner: None,
        visible_text: "42".to_string(),
    };
    assert!(matches!(
        compute_auth_visual_state(
            now, &motion, false, false, None, 0, Some(&visible), Some(now), 1, Some("err"), &pw, now,
        ),
        GreeterAuthVisualState::TypingVisible { prompt: "Code:", text: "42" }
    ));

    // Error boundary: exact ERROR_BANNER_DURATION counts as expired and falls back to TypingSecret.
    pw.push_utf8("x");
    assert!(matches!(
        compute_auth_visual_state(
            now, &motion, false, false, None, 0, None, Some(now - ERROR_BANNER_DURATION), 1, Some("e"), &pw, now,
        ),
        GreeterAuthVisualState::TypingSecret { char_count: 1 }
    ));

    // Unexpired Error with motion enabled produces a finite shake offset.
    let err = compute_auth_visual_state(
        now, &motion, false, false, None, 0, None, Some(now - Duration::from_millis(50)), 1, Some("bad"), &pw, now,
    );
    assert!(matches!(
        err,
        GreeterAuthVisualState::Error { failed_attempts: 1, shake_offset_px, detail: Some("bad") } if shake_offset_px.is_finite()
    ));

    // PAM banner fallbacks.
    assert!(compute_pam_banner(None).is_none());
    let prompt_only = ActivePamChallenge {
        prompt_type: AuthMessageType::Error,
        prompt: "Retry:".to_string(),
        banner: Some("  ".to_string()),
        visible_text: String::new(),
    };
    assert_eq!(compute_pam_banner(Some(&prompt_only)).map(|b| (b.kind, b.message)), Some((AuthMessageType::Error, "Retry:")));
    let banner_overrides_error = ActivePamChallenge {
        prompt_type: AuthMessageType::Error,
        prompt: "Retry:".to_string(),
        banner: Some("Locked".to_string()),
        visible_text: String::new(),
    };
    assert_eq!(compute_pam_banner(Some(&banner_overrides_error)).map(|b| (b.kind, b.message)), Some((AuthMessageType::Info, "Locked")));

    // Double global remove and missing pointer output are safe no-ops.
    let (mut state, _rx) = make_state(two_users());
    state.pointer_output = Some(999);
    state.hovered = Some(HoveredTarget::SubmitButton);
    state.needs_redraw = false;
    state.update_pointer_hover();
    assert!(state.hovered.is_none());
    assert!(state.needs_redraw);
    state.handle_global_remove(42);
    state.handle_global_remove(42);
    assert!(state.seat_global_name.is_none());
    state.handle_pointer_click();
}
