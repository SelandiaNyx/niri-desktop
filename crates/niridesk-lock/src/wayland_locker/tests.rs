//! Unit tests for `niridesk-lock::wayland_locker`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;

use niridesk_design::{ColorMode, EyeCareMode, default_preset, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use niridesk_wayland::official::ext_session_lock_v1::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer};
use wayland_client::{Connection, Dispatch, EventQueue};

use super::shm_surface::{
    PamResultMsg, checked_shm_layout, compute_physical_dimensions, select_free_slot_from_flags,
};
use super::state::LockerState;
use crate::media_status::{
    LockStatusSnapshot, MediaControlAction, MediaHitTargets,
};
use crate::security::{LockAuthError, MAX_PASSWORD_BYTES, SecretPasswordBuffer};
use crate::state_loader::ClockSnapshot;
use crate::xkb::XkbKeyboardState;

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode `White_Space` code points (excluding ASCII WS and U+0085).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend((0x00u8..=0x1Fu8).map(char::from));
    out.push('\u{007F}');
    out.extend((0x80u8..=0x9Fu8).map(char::from));
    out
}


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

    #[test]
    fn pam_rejection_and_password_buffer_handle_bidi_controls_and_unicode_ws() {
        const { assert!(CANONICAL_17_BIDI.len() == 17 && NON_CONTROL_NON_ASCII_WS_18.len() == 18 && C0_DEL_C1_COUNT == 65); }
        let controls = c0_del_c1_chars();
        assert_eq!(controls.len(), 65);
        let reject = |st: &mut LockerState, m: String| assert!(!st.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected { message: m })));

        for locale in [UiLocale::EnUs, UiLocale::ZhCn] {
            let (mut st, _rx) = make_test_locker_state(XkbKeyboardState::new().unwrap());
            st.locale = locale;
            // All 65 C0/DEL/C1 controls are stripped by `sanitize_pam_error_message` before matching.
            for &ch in &controls {
                reject(&mut st, format!("fail{ch}lock"));
                let msg = st.last_error_message.as_deref().expect("control-injected faillock must match");
                assert_eq!(validate_single_language_copy(locale, msg), Ok(()));
            }
            // All 18 non-control non-ASCII Unicode WS chars trim to empty solo and preserve wrapping.
            for ws in NON_CONTROL_NON_ASCII_WS_18 {
                assert!(ws.is_whitespace() && !ws.is_control());
                reject(&mut st, ws.to_string());
                assert_eq!(st.last_error_message, None, "solo ws U+{:04X}", ws as u32);
                reject(&mut st, format!("{ws}Account locked{ws}"));
                assert_eq!(validate_single_language_copy(locale, st.last_error_message.as_deref().unwrap()), Ok(()));
            }
            // `renderer/types_copy.rs::sanitize_pam_error_message` strips all canonical 17
            // Bidi/invisible format chars alongside `c.is_control()`, so solo Bidi returns `None`
            // and embedded Bidi cannot mask the `faillock` keyword.
            for bidi in CANONICAL_17_BIDI {
                reject(&mut st, bidi.to_string());
                assert_eq!(st.last_error_message, None);
                reject(&mut st, format!("fail{bidi}lock"));
                let msg = st.last_error_message.as_deref().unwrap_or_else(|| {
                    panic!("bidi-injected faillock U+{:04X} must match", bidi as u32)
                });
                assert_eq!(validate_single_language_copy(locale, msg), Ok(()));
            }
            // `.take(240)` runs after control stripping and `"authentication failed: "` (23 chars):
            // 23 + 209 + 8 = 240 fits; 23 + 210 + 8 = 241 truncates `faillock`.
            reject(&mut st, format!("{}faillock", "a".repeat(209)));
            assert!(st.last_error_message.is_some());
            reject(&mut st, format!("{}\x07\x1bfaillock", "a".repeat(209)));
            assert!(st.last_error_message.is_some());
            reject(&mut st, format!("{}faillock", "a".repeat(210)));
            assert_eq!(st.last_error_message, None);
        }

        // `SecretPasswordBuffer::push_utf8` skips all 65 C0/DEL/C1 controls, keeps Bidi/WS scalars,
        // pops across multi-byte UTF-8 boundaries, and refuses partial writes past `MAX_PASSWORD_BYTES`.
        let mut pw = SecretPasswordBuffer::new();
        for ch in controls {
            assert!(!pw.push_utf8(&ch.to_string()), "ctrl U+{:04X} ignored", ch as u32);
        }
        assert!(pw.is_empty() && pw.byte_len() == 0 && pw.char_count() == 0);
        for ch in CANONICAL_17_BIDI.into_iter().chain(NON_CONTROL_NON_ASCII_WS_18) {
            assert!(pw.push_utf8(&ch.to_string()) && pw.char_count() == 1 && pw.pop_char() && pw.is_empty());
            assert!(pw.raw_storage_bytes().iter().all(|&b| b == 0));
        }
        assert!(pw.push_utf8(&"x".repeat(MAX_PASSWORD_BYTES - 2)));
        assert!(!pw.push_utf8("中") && pw.byte_len() == MAX_PASSWORD_BYTES - 2);
    }

    #[test]
    fn checked_shm_layout_physical_dims_and_slot_selection_cover_exact_boundaries() {
        let max_w = i32::MAX / 4;
        assert_eq!(checked_shm_layout(1, 1).ok(), Some((4, 4, 4)));
        assert!(checked_shm_layout(i32::MIN, 1).is_err() && checked_shm_layout(1, i32::MIN).is_err());
        assert!(checked_shm_layout(max_w, 1).is_ok() && checked_shm_layout(max_w + 1, 1).is_err());
        assert!(checked_shm_layout(1, max_w).is_ok() && checked_shm_layout(1, max_w + 1).is_err());
        assert!(checked_shm_layout(32_768, 16_383).is_ok() && checked_shm_layout(32_768, 16_384).is_err());
        assert_eq!(checked_shm_layout(3840, 2160).ok(), Some((15_360, 3840 * 2160 * 4, 3840 * 2160 * 4)));
        assert_eq!(checked_shm_layout(7680, 4320).ok(), Some((30_720, 7680 * 4320 * 4, 7680 * 4320 * 4)));

        assert_eq!(compute_physical_dimensions(0, 0, 1, None, false), (1, 1, 1.0));
        assert_eq!(compute_physical_dimensions(1920, 1080, 2, Some(0), true), (3840, 2160, 2.0));
        assert_eq!(compute_physical_dimensions(1920, 1080, 2, Some(150), false), (3840, 2160, 2.0));
        assert_eq!(compute_physical_dimensions(100, 100, i32::MIN, None, false), (100, 100, 1.0));
        assert_eq!(compute_physical_dimensions(100, 100, 0, None, false), (100, 100, 1.0));
        assert_eq!(compute_physical_dimensions(100, 100, i32::MAX, None, false), (400, 400, 4.0));
        assert_eq!(compute_physical_dimensions(1, 1, 1, Some(180), true), (2, 2, 1.5));
        assert_eq!(compute_physical_dimensions(1, 1, 1, Some(120), true), (1, 1, 1.0));

        assert_eq!(select_free_slot_from_flags(&[]), None);
        for s0 in [false, true] {
            for s1 in [false, true] {
                for s2 in [false, true] {
                    let flags = [s0, s1, s2];
                    assert_eq!(select_free_slot_from_flags(&flags), flags.iter().position(|&b| !b));
                }
            }
        }
    }

    #[test]
    fn dispatch_guards_handle_scale_release_repeat_info_and_state_edges() {
        let (sock_client, _sock_server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(sock_client).unwrap();
        let eq: EventQueue<LockerState> = conn.new_event_queue();
        let qh = eq.handle();
        let reg = conn.display().get_registry(&qh, ());
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut st, _rx) = make_test_locker_state(xkb);
        st.compositor = Some(reg.bind::<wl_compositor::WlCompositor, _, _>(1, 6, &qh, ()));
        let lock = reg.bind::<ExtSessionLockManagerV1, _, _>(2, 1, &qh, ()).lock(&qh, ());
        st.session_lock = Some(lock.clone());

        let (out_a, out_b, out_c) = (
            reg.bind::<wl_output::WlOutput, _, _>(10, 4, &qh, 10),
            reg.bind::<wl_output::WlOutput, _, _>(20, 4, &qh, 20),
            reg.bind::<wl_output::WlOutput, _, _>(30, 4, &qh, 30),
        );
        st.pending_outputs.extend([(20, out_b), (30, out_c)]);
        st.bind_lock_surface_for_output(10, out_a.clone(), &qh);
        st.handle_global_remove(20);
        assert_eq!(st.pending_outputs.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![30]);

        {
            let s = st.outputs.get_mut(&10).unwrap();
            assert_eq!(s.logical_to_physical_point(10.0, 20.0), (10.0, 20.0));
            (s.logical_width, s.logical_height, s.configured, s.deferred_redraw) = (800, 600, true, true);
        }
        <LockerState as Dispatch<wl_output::WlOutput, u32>>::event(&mut st, &out_a, wl_output::Event::Scale { factor: -5 }, &10, &conn, &qh);
        assert_eq!(st.outputs.get(&10).unwrap().buffer_scale_int, 1);

        // `dispatch.rs` ignores `PreferredScale { scale: 0 }` without storing `Some(0)` or setting `needs_redraw`.
        st.needs_redraw = false;
        let fs = reg.bind::<WpFractionalScaleV1, _, _>(4, 1, &qh, 10);
        <LockerState as Dispatch<WpFractionalScaleV1, u32>>::event(&mut st, &fs, wp_fractional_scale_v1::Event::PreferredScale { scale: 0 }, &10, &conn, &qh);
        assert_eq!(st.outputs.get(&10).unwrap().preferred_scale_120, None);
        assert!(!st.needs_redraw);
        <LockerState as Dispatch<WpFractionalScaleV1, u32>>::event(&mut st, &fs, wp_fractional_scale_v1::Event::PreferredScale { scale: 150 }, &10, &conn, &qh);
        assert_eq!(st.outputs.get(&10).unwrap().preferred_scale_120, Some(150));
        assert!(st.needs_redraw);
        st.needs_redraw = false;
        <LockerState as Dispatch<WpFractionalScaleV1, u32>>::event(&mut st, &fs, wp_fractional_scale_v1::Event::PreferredScale { scale: 0 }, &10, &conn, &qh);
        assert_eq!(st.outputs.get(&10).unwrap().preferred_scale_120, Some(150));
        assert!(!st.needs_redraw);

        // `wl_buffer::Release` tolerates unknown output / OOB slot and clears `deferred_redraw`.
        st.needs_redraw = false;
        let buf = reg.bind::<wl_buffer::WlBuffer, _, _>(5, 1, &qh, (10, 99));
        <LockerState as Dispatch<wl_buffer::WlBuffer, (u32, usize)>>::event(&mut st, &buf, wl_buffer::Event::Release, &(999, 0), &conn, &qh);
        assert!(!st.needs_redraw);
        <LockerState as Dispatch<wl_buffer::WlBuffer, (u32, usize)>>::event(&mut st, &buf, wl_buffer::Event::Release, &(10, 99), &conn, &qh);
        assert!(!st.outputs.get(&10).unwrap().deferred_redraw && st.needs_redraw);

        // NOTE: `dispatch.rs` clamps `RepeatInfo` delay to `100..=2000`, while `event_loop.rs` floors at 120ms.
        let kbd = reg.bind::<wl_keyboard::WlKeyboard, _, _>(6, 8, &qh, ());
        <LockerState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(&mut st, &kbd, wl_keyboard::Event::RepeatInfo { rate: -10, delay: -5 }, &(), &conn, &qh);
        assert_eq!((st.repeat_rate_hz, st.repeat_delay_ms), (0, 100));
        <LockerState as Dispatch<wl_keyboard::WlKeyboard, ()>>::event(&mut st, &kbd, wl_keyboard::Event::RepeatInfo { rate: 999, delay: 9999 }, &(), &conn, &qh);
        assert_eq!((st.repeat_rate_hz, st.repeat_delay_ms), (100, 2000));

        <LockerState as Dispatch<ExtSessionLockV1, ()>>::event(&mut st, &lock, ext_session_lock_v1::Event::Locked, &(), &conn, &qh);
        <LockerState as Dispatch<ExtSessionLockV1, ()>>::event(&mut st, &lock, ext_session_lock_v1::Event::Finished, &(), &conn, &qh);
        assert!(st.is_locked && st.lock_finished);

        // Pointer NaN motion and Leave clear hover and request redraw.
        let ptr = reg.bind::<wl_pointer::WlPointer, _, _>(7, 8, &qh, ());
        st.pointer_output = Some(10);
        st.hovered_media_btn = Some(MediaControlAction::Next);
        st.needs_redraw = false;
        <LockerState as Dispatch<wl_pointer::WlPointer, ()>>::event(&mut st, &ptr, wl_pointer::Event::Motion { time: 1, surface_x: f64::NAN, surface_y: 12.0 }, &(), &conn, &qh);
        assert!(st.hovered_media_btn.is_none() && st.needs_redraw);
        st.hovered_media_btn = Some(MediaControlAction::Previous);
        st.needs_redraw = false;
        let surf = st.outputs.get(&10).unwrap().wl_surface.clone();
        <LockerState as Dispatch<wl_pointer::WlPointer, ()>>::event(&mut st, &ptr, wl_pointer::Event::Leave { serial: 2, surface: surf }, &(), &conn, &qh);
        assert!(st.pointer_output.is_none() && st.hovered_media_btn.is_none() && st.needs_redraw);

        // Unrelated key release keeps Backspace armed; verifying ignores presses; `failed_attempts` saturates.
        st.held_backspace_key = Some(14);
        st.held_backspace_since = Some(Instant::now());
        st.handle_key_event(30, false);
        assert_eq!(st.held_backspace_key, Some(14));
        st.verifying = true;
        st.handle_key_event(30, true);
        assert!(st.password.is_empty());
        st.failed_attempts = u32::MAX;
        assert!(!st.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected { message: "denied".into() })));
        assert_eq!(st.failed_attempts, u32::MAX);
        drop(st);
    }

