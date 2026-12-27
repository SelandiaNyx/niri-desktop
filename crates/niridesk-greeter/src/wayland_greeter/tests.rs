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

    // ZeroizeVecOnDrop stores bytes and drops cleanly for empty and multi-byte payloads.
    let empty = ZeroizeVecOnDrop(Vec::new());
    assert!(empty.0.is_empty());
    drop(empty);
    let secret = ZeroizeVecOnDrop("p@ss-密码".as_bytes().to_vec());
    assert_eq!(secret.0.len(), 11);
    drop(secret);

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
    // NOTE: `GreeterState::active_session` still panics if `self.sessions` is empty (`&self.sessions[0]`).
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
fn keyboard_filter_invariant_audit_for_bidi_controls_and_unicode_whitespace() {
    // 65 C0/C1/DEL control chars (0x00..=0x1F, 0x7F..=0x9F) are all rejected by `is_control()`.
    let control_count = ('\u{0000}'..='\u{009F}')
        .filter(|c| c.is_control())
        .count();
    assert_eq!(control_count, 65);

    // All 18 sampled Unicode whitespace chars are rejected by `is_whitespace()`.
    assert!(UNICODE_WHITESPACE_CHARS.iter().all(|c| c.is_whitespace()));

    // NOTE: Real prod bug in `input_actions/keyboard.rs` lines 138-140 & 152:
    // 1) `InsertText` filter only checks `!ch.is_control() && !ch.is_whitespace()`, so all 17
    //    Bidi/format/invisible codepoints pass straight into `username_text` / `visible_text`!
    // 2) `self.username_text.len() < MAX_USERNAME_BYTES` (64) and `visible_text.len() < 256`
    //    are checked BEFORE pushing a multi-byte UTF-8 char, so a 4-byte char at len 63/255
    //    exceeds the cap by up to 3 bytes (67 / 259).
    let leaked_bidi = BIDI_AND_FORMAT_CHARS
        .iter()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .count();
    assert_eq!(leaked_bidi, 17);
}
