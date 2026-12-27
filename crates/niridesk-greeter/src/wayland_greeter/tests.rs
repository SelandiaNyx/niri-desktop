//! Unit tests for `niridesk-greeter::wayland_greeter`.
//!
//! Responsibilities:
//! - Exercises keyboard hotkeys, modifier-chord guards, field editing/reset semantics,
//!   `active_session` clamping, `is_animating` / `active_power_confirm` clock boundaries and
//!   clock-skew resilience, battery polling cadence, pointer click routing, `Drop` cleanup,
//!   and `shm_surface` constants/errors/zeroize wrappers.
//! - Documents observed production edge-case invariants with `NOTE:` comments (zero prod edits).
//!
//! Explicit non-responsibilities / isolation:
//! - Complementary to `wayland_greeter::input_actions::tests`.
//! - Zero GTK display, zero `env::set_var`, zero hardcoded host paths, and zero Wayland socket.

use std::collections::HashMap;
use std::io;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_lock::security::SecretPasswordBuffer;
use niridesk_lock::xkb::XkbKeyboardState;

use super::shm_surface::{
    ActivePamChallenge, BATTERY_POLL_INTERVAL, BTN_LEFT, ERROR_BANNER_DURATION, EVDEV_KEY_DOWN,
    EVDEV_KEY_F2, EVDEV_KEY_F3, EVDEV_KEY_F11, EVDEV_KEY_F12, EVDEV_KEY_TAB, EVDEV_KEY_UP,
    POWER_CONFIRM_TIMEOUT, SHAKE_DURATION, WaylandGreeterError, WorkerCmd, WorkerEvent,
    ZeroizeVecOnDrop, select_free_buffer_slot,
};
use super::state::GreeterState;
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::renderer::{GreeterFocus, HoveredTarget};
use crate::session::{DesktopSession, LoginUser};

const EVDEV_KEY_ESC: u32 = 1;
const EVDEV_KEY_BACKSPACE: u32 = 14;
const EVDEV_KEY_ENTER: u32 = 28;
const EVDEV_KEY_LEFTCTRL: u32 = 29;
const EVDEV_KEY_A: u32 = 30;
const EVDEV_KEY_SPACE: u32 = 57;

/// All 17 Bidi override/isolate/mark and invisible format codepoints checked in security audits.
const BIDI_AND_FORMAT_CHARS: [char; 17] = [
    '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}', '\u{FEFF}', '\u{200B}', '\u{200C}', '\u{200D}',
    '\u{2060}',
];

/// All 18 Unicode whitespace codepoints used in boundary audits (excluding none of the std set).
const UNICODE_WHITESPACE_CHARS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}',
];

fn make_test_state() -> (GreeterState, mpsc::Receiver<WorkerCmd>) {
    let mut xkb = XkbKeyboardState::new().unwrap();
    assert!(xkb.load_default_rmlvo());
    let (worker_tx, worker_rx) = mpsc::channel();
    let state = GreeterState {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        wallpaper_path: None,
        decoded_wallpaper: None,
        locale: UiLocale::ZhCn,
        users: vec![
            LoginUser {
                username: "alice".to_string(),
                display_name: None,
                uid: Some(1000),
            },
            LoginUser {
                username: "guest".to_string(),
                display_name: None,
                uid: Some(1001),
            },
        ],
        active_user_idx: 0,
        username_text: "alice".to_string(),
        sessions: vec![
            DesktopSession::default_niri(),
            DesktopSession {
                id: "sway".to_string(),
                name: "Sway".to_string(),
                exec_raw: "sway".to_string(),
                command: vec!["sway".to_string()],
                desktop_names: vec!["sway".to_string()],
                kind: crate::session::SessionKind::Wayland,
                source_path: None,
            },
        ],
        active_session_idx: 0,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: None,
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
        pointer_output: None,
        pointer_logical_pos: (0.0, 0.0),
        pointer_enter_serial: 0,
        hovered: None,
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

#[test]
fn keyboard_f2_session_switch_f3_user_switch_tab_edit_and_power_confirm_work() {
    let (mut state, worker_rx) = make_test_state();

    // F2 switches Niri -> Sway -> Niri
    assert_eq!(state.active_session().name, "Niri");
    state.handle_key_event(EVDEV_KEY_F2, true);
    assert_eq!(state.active_session().name, "Sway");
    state.handle_key_event(EVDEV_KEY_F2, true);
    assert_eq!(state.active_session().name, "Niri");

    // F3 cycles users alice -> guest -> alice
    state.handle_key_event(EVDEV_KEY_F3, true);
    assert_eq!(state.username_text, "guest");
    state.handle_key_event(EVDEV_KEY_F3, true);
    assert_eq!(state.username_text, "alice");

    // Tab enters username edit mode, Enter confirms back to password
    state.handle_key_event(EVDEV_KEY_TAB, true);
    assert_eq!(state.focus, GreeterFocus::Username);
    state.handle_key_event(EVDEV_KEY_ENTER, true);
    assert_eq!(state.focus, GreeterFocus::Password);

    // F11 arms reboot confirmation; Escape dismisses without executing
    state.handle_key_event(EVDEV_KEY_F11, true);
    assert_eq!(
        state.active_power_confirm(Instant::now()),
        Some(PowerAction::Reboot)
    );
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert_eq!(state.active_power_confirm(Instant::now()), None);

    // Type 'a' + Return -> dispatches BeginLogin command to worker
    state.handle_key_event(EVDEV_KEY_A, true);
    assert_eq!(state.password.char_count(), 1);
    state.handle_key_event(EVDEV_KEY_ENTER, true);
    assert!(state.verifying);
    assert!(state.password.is_empty());

    match worker_rx.try_recv().expect("BeginLogin must be sent") {
        WorkerCmd::BeginLogin {
            username,
            secret,
            cmd,
            ..
        } => {
            assert_eq!(username, "alice");
            assert_eq!(secret.0, b"a");
            assert_eq!(cmd, vec!["niri-session"]);
        }
        _ => panic!("expected BeginLogin"),
    }

    // Simulate auth failure -> resets verifying & increments failed_attempts
    state.apply_worker_event(WorkerEvent::Failed {
        description: "Authentication failure".to_string(),
    });
    assert!(!state.verifying);
    assert_eq!(state.failed_attempts, 1);
    assert!(state.error_started.is_some());
}

#[test]
fn battery_refresh_respects_30s_interval_and_marks_redraw_only_on_change() {
    let (mut state, _worker_rx) = make_test_state();
    let t0 = state.last_battery_poll;
    state.needs_redraw = false;

    // 1ms before 30s elapsed: must NOT probe or schedule redraw.
    let mut called = false;
    assert!(!state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL - Duration::from_millis(1), || {
        called = true;
        Some(BatteryStatus::from_percent(50, false))
    }));
    assert!(!called);
    assert!(!state.needs_redraw);
    assert_eq!(state.last_battery_poll, t0);

    // Clock skew (now earlier than last_battery_poll): saturating_duration_since yields 0, no panic.
    assert!(!state.refresh_battery_with(t0.checked_sub(Duration::from_secs(60)).unwrap_or(t0), || {
        called = true;
        Some(BatteryStatus::from_percent(99, true))
    }));
    assert!(!called);

    // At 30s elapsed with None -> None: polls cleanly without redraw.
    assert!(!state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL, || None));
    assert!(!state.needs_redraw);
    assert_eq!(state.last_battery_poll, t0 + BATTERY_POLL_INTERVAL);

    // Another 30s later with a new battery value: updates state & requests redraw.
    let b1 = Some(BatteryStatus::from_percent(85, true));
    let t2 = t0 + BATTERY_POLL_INTERVAL * 2;
    assert!(state.refresh_battery_with(t2, || b1));
    assert_eq!(state.battery_status, b1);
    assert!(state.needs_redraw);

    // Another 30s later with identical reading: polls cleanly but skips redundant redraw.
    state.needs_redraw = false;
    let t3 = t0 + BATTERY_POLL_INTERVAL * 3;
    assert!(!state.refresh_battery_with(t3, || b1));
    assert!(!state.needs_redraw);

    // Transition Some(...) -> None updates state and requests redraw.
    let t4 = t0 + BATTERY_POLL_INTERVAL * 4;
    assert!(state.refresh_battery_with(t4, || None));
    assert_eq!(state.battery_status, None);
    assert!(state.needs_redraw);
}

#[test]
fn shm_surface_constants_errors_zeroize_and_free_slot_selection() {
    assert_eq!(SHAKE_DURATION, Duration::from_millis(380));
    assert_eq!(ERROR_BANNER_DURATION, Duration::from_millis(4200));
    assert_eq!(POWER_CONFIRM_TIMEOUT, Duration::from_secs(6));
    assert_eq!(BATTERY_POLL_INTERVAL, Duration::from_secs(30));

    assert_eq!(EVDEV_KEY_TAB, 15);
    assert_eq!(EVDEV_KEY_F2, 60);
    assert_eq!(EVDEV_KEY_F3, 61);
    assert_eq!(EVDEV_KEY_F11, 87);
    assert_eq!(EVDEV_KEY_F12, 88);
    assert_eq!(EVDEV_KEY_UP, 103);
    assert_eq!(EVDEV_KEY_DOWN, 108);
    assert_eq!(BTN_LEFT, 0x110);

    // All empty triple-buffer slots select slot 0 immediately.
    assert_eq!(select_free_buffer_slot(&[None, None, None]), Some(0));

    // ZeroizeVecOnDrop & ActivePamChallenge volatile-zeroize cleanly without panicking.
    drop(ZeroizeVecOnDrop(Vec::new()));
    let secret = ZeroizeVecOnDrop("p@ss-密码".as_bytes().to_vec());
    assert_eq!(secret.0.len(), 11);
    drop(secret);
    let mut ch = ActivePamChallenge { prompt_type: AuthMessageType::Visible, prompt: String::new(), banner: None, visible_text: "otp-42-秘密".into() };
    let (ch_ptr, ch_len) = (ch.visible_text.as_ptr(), ch.visible_text.len());
    ch.wipe_visible_text();
    // SAFETY: `ch.visible_text` retains its live heap buffer after `clear()` with `capacity >= ch_len`.
    assert!(ch.visible_text.is_empty() && (0..ch_len).all(|i| unsafe { ch_ptr.add(i).read_volatile() } == 0));
    drop(ch);

    assert!(
        WaylandGreeterError::MissingGlobal("wl_shm")
            .to_string()
            .contains("wl_shm")
    );
    assert!(
        WaylandGreeterError::MissingShellProtocol
            .to_string()
            .contains("xdg_wm_base")
    );
    assert!(
        WaylandGreeterError::XkbInitFailed
            .to_string()
            .contains("libxkbcommon")
    );
    assert!(
        WaylandGreeterError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe"))
            .to_string()
            .contains("pipe")
    );
}

#[test]
fn active_session_clamps_out_of_bounds_and_cycle_respects_guards() {
    let (mut state, _rx) = make_test_state();

    // Out-of-bounds indices clamp cleanly to the last session.
    state.active_session_idx = 0;
    assert_eq!(state.active_session().id, "niri");
    state.active_session_idx = 1;
    assert_eq!(state.active_session().id, "sway");
    state.active_session_idx = 99;
    assert_eq!(state.active_session().id, "sway");
    state.active_session_idx = usize::MAX;
    assert_eq!(state.active_session().id, "sway");

    // `cycle_session` is ignored while verifying or starting_session.
    state.active_session_idx = 0;
    state.verifying = true;
    state.needs_redraw = false;
    state.cycle_session();
    assert_eq!(state.active_session_idx, 0);
    assert!(!state.needs_redraw);

    state.verifying = false;
    state.starting_session = true;
    state.cycle_session();
    assert_eq!(state.active_session_idx, 0);

    // When active, cycling clears any pending power confirmation.
    state.starting_session = false;
    state.pending_power_confirm = Some((PowerAction::PowerOff, Instant::now()));
    state.cycle_session();
    assert_eq!(state.active_session_idx, 1);
    assert!(state.pending_power_confirm.is_none());
    assert!(state.needs_redraw);

    // Single session is a no-op.
    state.sessions.truncate(1);
    state.active_session_idx = 0;
    state.needs_redraw = false;
    state.cycle_session();
    assert_eq!(state.active_session_idx, 0);
    assert!(!state.needs_redraw);

    // Empty sessions fall back to the built-in Niri session without panicking.
    state.sessions.clear();
    for idx in [0, 1, usize::MAX] {
        state.active_session_idx = idx;
        assert_eq!(state.active_session(), &DesktopSession::default_niri());
    }
    state.needs_redraw = false;
    state.cycle_session();
    assert!(!state.needs_redraw);
}

#[test]
fn is_animating_and_power_confirm_boundaries_and_clock_skew() {
    let (mut state, _rx) = make_test_state();
    let now = Instant::now();

    assert!(!state.is_animating(now));
    assert_eq!(state.active_power_confirm(now), None);

    state.verifying = true;
    assert!(state.is_animating(now));
    state.theme.reduced_motion = true;
    assert!(!state.is_animating(now));
    state.verifying = false;
    state.theme.reduced_motion = false;

    state.starting_session = true;
    assert!(state.is_animating(now));
    state.theme.reduced_motion = true;
    assert!(!state.is_animating(now));
    state.starting_session = false;
    state.theme.reduced_motion = false;

    // Error shake strictly `< SHAKE_DURATION`.
    state.error_started = Some(now - (SHAKE_DURATION - Duration::from_millis(1)));
    assert!(state.is_animating(now));
    state.theme.reduced_motion = true;
    assert!(!state.is_animating(now));
    state.theme.reduced_motion = false;
    state.error_started = Some(now - SHAKE_DURATION);
    assert!(!state.is_animating(now));
    // Future timestamp (clock skew): saturating_duration_since yields 0 -> no panic.
    state.error_started = Some(now + Duration::from_secs(5));
    assert!(state.is_animating(now));

    // Power confirmation strictly `< POWER_CONFIRM_TIMEOUT`.
    state.pending_power_confirm = Some((PowerAction::Reboot, now));
    assert_eq!(state.active_power_confirm(now), Some(PowerAction::Reboot));
    assert_eq!(
        state.active_power_confirm(now + POWER_CONFIRM_TIMEOUT - Duration::from_millis(1)),
        Some(PowerAction::Reboot)
    );
    assert_eq!(state.active_power_confirm(now + POWER_CONFIRM_TIMEOUT), None);
    // Future `armed_at` timestamp (clock skew) does not panic.
    state.pending_power_confirm = Some((PowerAction::PowerOff, now + Duration::from_secs(10)));
    assert_eq!(state.active_power_confirm(now), Some(PowerAction::PowerOff));
}

#[test]
fn keyboard_modifier_chords_escape_paths_and_whitespace_rules() {
    let (mut state, rx) = make_test_state();

    // Ctrl held blocks F2 / F3 / Tab / F11 / F12 greeter hotkeys.
    state.xkb.update_key_direction(EVDEV_KEY_LEFTCTRL, true);
    state.handle_key_event(EVDEV_KEY_F2, true);
    state.handle_key_event(EVDEV_KEY_F3, true);
    state.handle_key_event(EVDEV_KEY_TAB, true);
    state.handle_key_event(EVDEV_KEY_F11, true);
    state.handle_key_event(EVDEV_KEY_F12, true);
    assert_eq!(state.active_session_idx, 0);
    assert_eq!(state.active_user_idx, 0);
    assert_eq!(state.focus, GreeterFocus::Password);
    assert!(state.pending_power_confirm.is_none());
    state.xkb.update_key_direction(EVDEV_KEY_LEFTCTRL, false);

    // F12 arms PowerOff; Esc clears confirmation WITHOUT wiping typed password.
    state.handle_key_event(EVDEV_KEY_A, true);
    state.handle_key_event(EVDEV_KEY_F12, true);
    assert_eq!(
        state.active_power_confirm(Instant::now()),
        Some(PowerAction::PowerOff)
    );
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert!(state.pending_power_confirm.is_none());
    assert_eq!(state.password.char_count(), 1);

    // Username focus: Up/Down cycle users, Space is rejected, Esc restores active username.
    state.handle_key_event(EVDEV_KEY_TAB, true);
    assert_eq!(state.focus, GreeterFocus::Username);
    state.handle_key_event(EVDEV_KEY_UP, true);
    assert_eq!(state.username_text, "guest");
    state.handle_key_event(EVDEV_KEY_DOWN, true);
    assert_eq!(state.username_text, "alice");
    state.handle_key_event(EVDEV_KEY_SPACE, true);
    assert_eq!(state.username_text, "alice");
    state.handle_key_event(EVDEV_KEY_A, true);
    assert_eq!(state.username_text, "alicea");
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert_eq!(state.username_text, "alice");
    assert_eq!(state.focus, GreeterFocus::Password);

    // Enter on whitespace-only username restores active user and returns to Password focus.
    state.focus = GreeterFocus::Username;
    state.username_text = "   ".to_string();
    state.handle_key_event(EVDEV_KEY_ENTER, true);
    assert_eq!(state.username_text, "alice");
    assert_eq!(state.focus, GreeterFocus::Password);

    // Tab is ignored while an active PAM challenge is open; Esc cancels challenge.
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    state.handle_key_event(EVDEV_KEY_TAB, true);
    assert_eq!(state.focus, GreeterFocus::Password);
    state.handle_key_event(EVDEV_KEY_ESC, true);
    assert!(state.active_challenge.is_none());
    assert!(state.password.is_empty());
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Cancel)));

    // Backspace on empty buffers returns false without requesting redraw.
    state.needs_redraw = false;
    assert!(!state.pop_active_input_char());
    assert!(!state.needs_redraw);
    state.focus = GreeterFocus::Username;
    state.username_text.clear();
    assert!(!state.pop_active_input_char());
    assert!(!state.needs_redraw);
    state.handle_key_event(EVDEV_KEY_BACKSPACE, true);
    assert_eq!(state.held_backspace_key, Some(EVDEV_KEY_BACKSPACE));
}

#[test]
fn pointer_click_clears_stale_hover_and_secret_challenge_and_drop_work() {
    let (mut state, rx) = make_test_state();

    // `handle_pointer_click` recomputes hover via `update_pointer_hover`; without a matching
    // `pointer_output`, any stale `hovered` target is cleared safely with no action triggered.
    state.hovered = Some(HoveredTarget::SubmitButton);
    state.needs_redraw = false;
    state.handle_pointer_click();
    assert_eq!(state.hovered, None);
    assert!(state.needs_redraw);
    assert!(!state.verifying);
    assert!(rx.try_recv().is_err());

    // Direct action helpers: user/session cycling, power arming, and secret PAM challenge submit.
    state.cycle_user(1);
    assert_eq!(state.username_text, "guest");
    state.cycle_session();
    assert_eq!(state.active_session().id, "sway");
    state.arm_or_execute_power(PowerAction::Reboot);
    assert_eq!(
        state.active_power_confirm(Instant::now()),
        Some(PowerAction::Reboot)
    );
    state.arm_or_execute_power(PowerAction::PowerOff);
    assert_eq!(
        state.active_power_confirm(Instant::now()),
        Some(PowerAction::PowerOff)
    );

    // Secret PAM challenge sends password bytes (NOT visible_text).
    state.pending_power_confirm = None;
    state.password.push_utf8("otp-99");
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Secret,
        prompt: "OTP:".to_string(),
        banner: None,
        visible_text: "ignored".to_string(),
    });
    state.submit_credentials();
    assert!(state.verifying);
    assert!(state.password.is_empty());
    assert_eq!(state.verifying_char_count, 6);
    match rx.try_recv() {
        Ok(WorkerCmd::AnswerChallenge { secret, cmd, .. }) => {
            assert_eq!(secret.0, b"otp-99");
            assert_eq!(cmd, vec!["sway"]);
        }
        _ => panic!("expected WorkerCmd::AnswerChallenge"),
    }

    // Re-submitting while verifying sends nothing.
    state.submit_credentials();
    assert!(rx.try_recv().is_err());

    // Dropping GreeterState clears password and sends WorkerCmd::Stop.
    state.password.push_utf8("leftover");
    drop(state);
    assert!(matches!(rx.try_recv(), Ok(WorkerCmd::Stop)));
}

#[test]
fn keyboard_insert_text_filters_bidi_controls_and_enforces_utf8_byte_caps() {
    let (mut state, _rx) = make_test_state();

    // Verify our test fixtures match the 65 C0/C1/DEL control chars and 18 Unicode whitespace chars.
    let controls: String = ('\u{0000}'..='\u{009F}')
        .filter(|c| c.is_control())
        .collect();
    assert_eq!(controls.chars().count(), 65);
    assert!(UNICODE_WHITESPACE_CHARS.iter().all(|c| c.is_whitespace()));

    let bidi_all: String = BIDI_AND_FORMAT_CHARS.iter().copied().collect();
    let ws_all: String = UNICODE_WHITESPACE_CHARS.iter().copied().collect();

    // Username focus rejects controls, all 17 Bidi/invisible scalars, and all Unicode whitespace.
    state.focus = GreeterFocus::Username;
    state.username_text.clear();
    state.needs_redraw = false;
    state.pending_power_confirm = Some((PowerAction::Reboot, Instant::now()));
    state.error_started = Some(Instant::now());
    assert!(!state.apply_insert_text(&bidi_all));
    assert!(!state.apply_insert_text(&controls));
    assert!(!state.apply_insert_text(&ws_all));
    assert!(state.username_text.is_empty());
    assert!(!state.needs_redraw);
    assert!(state.pending_power_confirm.is_none());
    assert!(state.error_started.is_none());

    assert!(state.apply_insert_text(&format!("a{bidi_all} {controls}b{ws_all}c")));
    assert_eq!(state.username_text, "abc");
    assert!(state.needs_redraw);

    // Username byte cap (64): multi-byte chars that would overshoot are rejected BEFORE pushing.
    state.username_text = "x".repeat(63);
    state.needs_redraw = false;
    assert!(!state.apply_insert_text("😀")); // 4 bytes -> 67 > 64
    assert!(!state.apply_insert_text("中")); // 3 bytes -> 66 > 64
    assert!(!state.apply_insert_text("é")); // 2 bytes -> 65 > 64
    assert_eq!(state.username_text.len(), 63);
    assert!(!state.needs_redraw);
    assert!(state.apply_insert_text("y")); // 1 byte -> 64 == 64
    assert_eq!(state.username_text.len(), 64);
    assert!(state.needs_redraw);
    assert!(!state.apply_insert_text("z"));
    assert_eq!(state.username_text.len(), 64);

    // Exact multi-byte fit (60 + 4 == 64) succeeds without overshooting.
    state.username_text = "x".repeat(60);
    assert!(state.apply_insert_text("😀z"));
    assert_eq!(state.username_text.len(), 64);
    assert!(state.username_text.ends_with('😀'));

    // Visible PAM challenge rejects controls and all 17 Bidi/invisible scalars, keeps spaces.
    state.focus = GreeterFocus::Password;
    state.active_challenge = Some(ActivePamChallenge {
        prompt_type: AuthMessageType::Visible,
        prompt: "Challenge:".to_string(),
        banner: None,
        visible_text: String::new(),
    });
    state.needs_redraw = false;
    assert!(!state.apply_insert_text(&bidi_all));
    assert!(!state.apply_insert_text(&controls));
    assert!(
        state
            .active_challenge
            .as_ref()
            .unwrap()
            .visible_text
            .is_empty()
    );
    assert!(!state.needs_redraw);

    assert!(state.apply_insert_text(&format!("ok{bidi_all} {controls}go")));
    assert_eq!(
        state.active_challenge.as_ref().unwrap().visible_text,
        "ok go"
    );

    // Visible challenge byte cap (256): multi-byte chars that would overshoot are rejected.
    let ch = state.active_challenge.as_mut().unwrap();
    ch.visible_text = "v".repeat(255);
    state.needs_redraw = false;
    assert!(!state.apply_insert_text("😀")); // 4 bytes -> 259 > 256
    assert!(!state.apply_insert_text("中")); // 3 bytes -> 258 > 256
    assert!(!state.apply_insert_text("é")); // 2 bytes -> 257 > 256
    assert_eq!(state.active_challenge.as_ref().unwrap().visible_text.len(), 255);
    assert!(!state.needs_redraw);
    assert!(state.apply_insert_text("!")); // 1 byte -> 256 == 256
    assert_eq!(state.active_challenge.as_ref().unwrap().visible_text.len(), 256);
    assert!(state.needs_redraw);
    assert!(!state.apply_insert_text("x"));
    assert_eq!(state.active_challenge.as_ref().unwrap().visible_text.len(), 256);

    // Exact multi-byte fit (252 + 4 == 256) succeeds without overshooting.
    state.active_challenge.as_mut().unwrap().visible_text = "v".repeat(252);
    assert!(state.apply_insert_text("😀x"));
    let vis = &state.active_challenge.as_ref().unwrap().visible_text;
    assert_eq!(vis.len(), 256);
    assert!(vis.ends_with('😀'));
}
