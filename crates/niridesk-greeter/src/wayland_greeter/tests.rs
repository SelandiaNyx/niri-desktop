//! Unit tests for `niridesk-greeter::wayland_greeter`.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use niridesk_ipc::UiLocale;
use niridesk_lock::security::SecretPasswordBuffer;
use niridesk_lock::xkb::XkbKeyboardState;

use super::shm_surface::{
    BATTERY_POLL_INTERVAL, EVDEV_KEY_F2, EVDEV_KEY_F3, EVDEV_KEY_F11, EVDEV_KEY_TAB,
    WorkerCmd, WorkerEvent,
};
use super::state::GreeterState;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::renderer::GreeterFocus;
use crate::session::{DesktopSession, LoginUser};

    use niridesk_design::{ColorMode, EyeCareMode, default_preset};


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
        state.handle_key_event(28, true); // Enter
        assert_eq!(state.focus, GreeterFocus::Password);

        // F11 arms reboot confirmation; Escape dismisses without executing
        state.handle_key_event(EVDEV_KEY_F11, true);
        assert_eq!(
            state.active_power_confirm(Instant::now()),
            Some(PowerAction::Reboot)
        );
        state.handle_key_event(1, true); // Esc
        assert_eq!(state.active_power_confirm(Instant::now()), None);

        // Type 'a' + Return -> dispatches BeginLogin command to worker!
        state.handle_key_event(30, true);
        assert_eq!(state.password.char_count(), 1);
        state.handle_key_event(28, true);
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

        // Before 30s elapsed: must NOT probe or schedule redraw.
        let mut called = false;
        assert!(!state.refresh_battery_with(t0 + Duration::from_secs(10), || {
            called = true;
            Some(BatteryStatus::from_percent(50, false))
        }));
        assert!(!called);
        assert!(!state.needs_redraw);

        // At 30s elapsed with a new battery value: updates state & requests redraw.
        let b1 = Some(BatteryStatus::from_percent(85, true));
        assert!(state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL, || b1));
        assert_eq!(state.battery_status, b1);
        assert!(state.needs_redraw);

        // Another 30s later with identical reading: polls cleanly but skips redundant redraw.
        state.needs_redraw = false;
        assert!(!state.refresh_battery_with(t0 + BATTERY_POLL_INTERVAL * 2, || b1));
        assert!(!state.needs_redraw);
    }

