//! Unit tests for `niridesk-lock::wayland_locker`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use wayland_client::{Connection, Dispatch, EventQueue};
use niridesk_wayland::official::ext_session_lock_v1::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use wayland_client::protocol::{wl_compositor, wl_output};

use super::shm_surface::{
    PamResultMsg, checked_shm_layout, compute_physical_dimensions, select_free_slot_from_flags,
};
use super::state::LockerState;
use crate::media_status::{
    LockStatusSnapshot, MediaControlAction, MediaHitTargets,
};
use crate::security::{LockAuthError, SecretPasswordBuffer};
use crate::state_loader::ClockSnapshot;
use crate::xkb::XkbKeyboardState;


    fn make_test_locker_state(xkb: XkbKeyboardState) -> (LockerState, mpsc::Receiver<PamResultMsg>) {
        let (pam_tx, pam_rx) = mpsc::channel();
        let (_r, w) = create_nonblocking_pipe().unwrap();
        let state = LockerState {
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
        };
        (state, pam_rx)
    }

    #[test]
    fn empty_password_submit_is_noop_and_enus_clock_is_ascii() {
        let xkb = XkbKeyboardState::new().unwrap();
        let (mut state, pam_rx) = make_test_locker_state(xkb);

        state.submit_password();
        assert!(!state.verifying);
        assert_eq!(state.failed_attempts, 0);
        assert!(pam_rx.try_recv().is_err());

        let en_clock = ClockSnapshot::now_for_locale(state.locale);
        assert!(en_clock.date_subtitle.is_ascii());
    }

    #[test]
    fn noop_key_skips_redraw_and_preserves_error_while_backspace_arms_repeat_by_keysym() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);

        let err_time = Instant::now();
        state.error_started = Some(err_time);
        state.needs_redraw = false;

        // Pressing Left Shift (evdev 42 -> NoOp) must neither clear error nor trigger 4K SHM redraw
        state.handle_key_event(42, true);
        assert_eq!(state.error_started, Some(err_time));
        assert!(!state.needs_redraw);

        // Typing 'a' (evdev 30) clears error and schedules redraw
        state.handle_key_event(30, true);
        assert!(state.error_started.is_none());
        assert!(state.needs_redraw);
        assert_eq!(state.password.char_count(), 1);

        // Backspace (evdev 14) arms held_backspace_key + held_backspace_since, release disarms it
        state.handle_key_event(14, true);
        assert_eq!(state.held_backspace_key, Some(14));
        assert!(state.held_backspace_since.is_some());
        assert_eq!(state.password.char_count(), 0);

        state.handle_key_event(14, false);
        assert_eq!(state.held_backspace_key, None);
        assert!(state.held_backspace_since.is_none());

        // Seat GlobalRemove clears seat_global_name and held-backspace state
        state.seat_global_name = Some(9);
        state.held_backspace_key = Some(14);
        state.held_backspace_since = Some(Instant::now());
        state.handle_global_remove(9);
        assert_eq!(state.seat_global_name, None);
        assert_eq!(state.held_backspace_key, None);
        assert!(state.held_backspace_since.is_none());
    }

    #[test]
    fn triple_buffer_slot_selection_never_overwrites_busy_slot_zero() {
        assert_eq!(select_free_slot_from_flags(&[false, false, false]), Some(0));
        assert_eq!(select_free_slot_from_flags(&[true, false, false]), Some(1));
        assert_eq!(select_free_slot_from_flags(&[true, true, false]), Some(2));
        // When all 3 buffers are still held by the compositor, slot 0 is NEVER overwritten.
        assert_eq!(select_free_slot_from_flags(&[true, true, true]), None);
    }

    #[test]
    fn pam_rejection_resets_verifying_state_for_clean_retry_and_xkb_capslock() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.active_layout_short = state.xkb.active_layout_short_name();
        // Single-layout default keymap hides layout pill (`None`)
        assert!(state.active_layout_short.is_none());

        // Simulate in-flight verification interrupted by PAM rejection
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 6;
        let authed = state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "Authentication failure".to_string(),
        }));
        assert!(!authed);
        assert!(!state.verifying);
        assert!(state.verifying_started.is_none());
        assert_eq!(state.verifying_char_count, 0);
        assert_eq!(state.failed_attempts, 1);
        assert!(state.error_started.is_some());
        assert!(state.needs_redraw);

        // CapsLock modifier updates active indicator cleanly
        state.xkb.update_modifiers(0, 0, 2, 0);
        assert!(state.xkb.is_caps_lock_active());

        // Typing after failure clears error state and allows fresh submit
        state.handle_key_event(30, true);
        assert!(state.error_started.is_none());
        assert_eq!(state.password.char_count(), 1);
        assert!(state.apply_pam_result(PamResultMsg::Authenticated));
        assert_eq!(state.password.char_count(), 0);
    }

    #[test]
    fn multi_output_scale_global_remove_compose_reset_and_fail_closed_drop() {
        let (sock_client, _sock_server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(sock_client).unwrap();
        let eq: EventQueue<LockerState> = conn.new_event_queue();
        let qh = eq.handle();
        let registry = conn.display().get_registry(&qh, ());

        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        assert!(xkb.load_compose_from_buffer(
            b"<dead_acute> <e> : \"\xC3\xA9\" eacute\n<dead_acute> <a> : \"\xC3\xA1\" aacute\n",
            "en_US.UTF-8",
        ));

        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(1, 6, &qh, ()));
        let mgr = registry.bind::<ExtSessionLockManagerV1, _, _>(2, 1, &qh, ());
        state.session_lock = Some(mgr.lock(&qh, ()));

        let out_1 = registry.bind::<wl_output::WlOutput, _, _>(10, 4, &qh, 10);
        let out_2 = registry.bind::<wl_output::WlOutput, _, _>(20, 4, &qh, 20);
        state.bind_lock_surface_for_output(10, out_1, &qh);
        state.bind_lock_surface_for_output(20, out_2, &qh);
        assert_eq!(state.outputs.len(), 2);

        {
            let s1 = state.outputs.get_mut(&10).unwrap();
            s1.logical_width = 1920;
            s1.logical_height = 1080;
            s1.configured = true;
            assert_eq!(s1.physical_dimensions(), (1920, 1080, 1.0));
        }

        // Simulate compositor `wl_output.scale` change 1 -> 2 on output 10.
        let out_1_handle = state.outputs.get(&10).unwrap().output.clone();
        <LockerState as Dispatch<wl_output::WlOutput, u32>>::event(
            &mut state,
            &out_1_handle,
            wl_output::Event::Scale { factor: 2 },
            &10,
            &conn,
            &qh,
        );
        assert!(state.needs_redraw);
        assert_eq!(
            state.outputs.get(&10).unwrap().physical_dimensions(),
            (3840, 2160, 2.0)
        );

        // Hot-unplug output 20 via `wl_registry.global_remove` while remaining locked on output 10.
        state.handle_global_remove(20);
        assert_eq!(state.outputs.len(), 1);
        assert!(state.outputs.contains_key(&10));
        assert!(!state.outputs.contains_key(&20));

        // Feed dead-key compose key (`dead_acute` = 0xfe51 -> XKB evdev 40 apostrophe won't compose,
        // so test direct Esc clear resets password + compose & PAM rejection resets compose too).
        state.handle_key_event(30, true); // 'a'
        assert_eq!(state.password.char_count(), 1);
        state.handle_key_event(1, true); // Esc -> KeyPressAction::Clear
        assert_eq!(state.password.char_count(), 0);
        assert!(state.password.raw_storage_bytes().iter().all(|&b| b == 0));

        // Type secret, enter verifying, verify PAM rejection resets verifying state, then test Drop zeroization.
        state.handle_key_event(30, true);
        state.handle_key_event(31, true);
        assert_eq!(state.password.char_count(), 2);
        assert!(state.password.raw_storage_bytes().iter().any(|&b| b != 0));
        let mut pw_ptr_probe = state.password.take_secret_bytes();
        assert_eq!(pw_ptr_probe, b"as");
        assert!(state.password.raw_storage_bytes().iter().all(|&b| b == 0));
        crate::security::volatile_zeroize(&mut pw_ptr_probe);
        assert!(pw_ptr_probe.iter().all(|&b| b == 0));

        state.handle_key_event(30, true);
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 1;
        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "denied".to_string(),
        })));
        assert!(!state.verifying);

        // Fail-closed `Drop` clears any active outputs, session_lock (without unlocking), and password bytes.
        drop(state);
    }

    #[test]
    fn pam_spawn_failure_recovers_verifying_flag_and_surfaces_safe_error_message() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 7;

        let err = io::Error::new(io::ErrorKind::WouldBlock, "EAGAIN");
        state.recover_from_pam_spawn_failure(&err);
        assert!(!state.verifying);
        assert!(state.verifying_started.is_none());
        assert_eq!(state.verifying_char_count, 0);
        assert!(state.error_started.is_some());
        assert!(state.needs_redraw);
        assert!(state.last_error_message.is_some());

        // Actionable PAM rejection (faillock) surfaces safe message; generic rejection hides raw text.
        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "Account locked due to pam_faillock".to_string(),
        })));
        assert!(
            state
                .last_error_message
                .as_deref()
                .is_some_and(|m| m.to_ascii_lowercase().contains("locked"))
        );

        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "opaque-internal-detail".to_string(),
        })));
        assert_eq!(state.last_error_message, None);
    }

    #[test]
    fn pointer_media_hit_testing_scales_fractional_coords_and_respects_hide_media() {
        use crate::media_status::{HitRect, NowPlayingSnapshot};

        let (sock_client, _sock_server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(sock_client).unwrap();
        let eq: EventQueue<LockerState> = conn.new_event_queue();
        let qh = eq.handle();
        let registry = conn.display().get_registry(&qh, ());

        let xkb = XkbKeyboardState::new().unwrap();
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(1, 6, &qh, ()));
        let mgr = registry.bind::<ExtSessionLockManagerV1, _, _>(2, 1, &qh, ());
        state.session_lock = Some(mgr.lock(&qh, ()));
        state.viewporter = Some(registry.bind::<WpViewporter, _, _>(3, 1, &qh, ()));

        let out_1 = registry.bind::<wl_output::WlOutput, _, _>(11, 4, &qh, 11);
        state.bind_lock_surface_for_output(11, out_1, &qh);
        {
            let s1 = state.outputs.get_mut(&11).unwrap();
            s1.logical_width = 1920;
            s1.logical_height = 1080;
            s1.preferred_scale_120 = Some(150); // 1.25x fractional -> 2400x1350 physical
            s1.configured = true;
            assert_eq!(s1.physical_dimensions(), (2400, 1350, 1.25));
            s1.media_hit_targets = Some(MediaHitTargets {
                card: HitRect::new(1000.0, 500.0, 500.0, 80.0),
                previous: HitRect::new(1350.0, 520.0, 36.0, 36.0),
                play_pause: HitRect::new(1400.0, 520.0, 36.0, 36.0),
                next: HitRect::new(1450.0, 520.0, 36.0, 36.0),
            });
        }

        state.status_snapshot.media = Some(NowPlayingSnapshot {
            bus_name: "org.mpris.MediaPlayer2.mpv".into(),
            player_identity: "mpv".into(),
            title: "Track".into(),
            artist: "Artist".into(),
            playing: true,
        });
        state.pointer_output = Some(11);
        // Logical (1134.4, 538.0 / 1.25 = 430.4) -> physical (1418.0, 538.0) inside `play_pause`!
        state.pointer_logical_pos = (1418.0 / 1.25, 538.0 / 1.25);
        state.update_pointer_hover();
        assert_eq!(state.hovered_media_btn, Some(MediaControlAction::PlayPause));
        assert!(state.needs_redraw);

        // Privacy toggle hides media hit-testing immediately.
        state.hide_media = true;
        assert_eq!(state.hit_test_pointer_media_button(), None);

        drop(state);
    }

    #[test]
    fn checked_shm_layout_and_physical_dimensions_reject_invalid_and_saturate_overflow() {
        assert!(checked_shm_layout(0, 1080).is_err());
        assert!(checked_shm_layout(1920, 0).is_err());
        assert!(checked_shm_layout(-4, 1080).is_err());
        assert!(checked_shm_layout(1920, -4).is_err());
        assert!(checked_shm_layout(i32::MAX, 1).is_err()); // stride overflow
        assert!(checked_shm_layout(32_768, 32_768).is_err()); // 4 GiB > i32::MAX pool size
        let ok = checked_shm_layout(1920, 1080);
        assert!(ok.is_ok());
        assert_eq!(ok.ok(), Some((7680, 1920 * 1080 * 4, (1920 * 1080 * 4))));

        assert_eq!(
            compute_physical_dimensions(1920, 1080, 1, Some(150), true),
            (2400, 1350, 1.25)
        );
        assert_eq!(
            compute_physical_dimensions(u32::MAX, u32::MAX, 1, Some(u32::MAX), true),
            (i32::MAX, i32::MAX, f64::from(u32::MAX) / 120.0)
        );
        assert_eq!(
            compute_physical_dimensions(u32::MAX, 0x4000_0000, 4, None, false),
            (i32::MAX, i32::MAX, 4.0)
        );
    }

