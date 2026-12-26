//! Unit tests for `niridesk_ctl::wayland_input`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::os::unix::net::UnixListener;

use super::driver::{now_ms, sanitize_scroll_dy};
use super::keymap::{
    EVDEV_KEY_A, EVDEV_KEY_END, EVDEV_KEY_ENTER, EVDEV_KEY_ESC, EVDEV_KEY_HOME,
    EVDEV_KEY_LEFTBRACE, EVDEV_KEY_PAGEDOWN, EVDEV_KEY_PAGEUP, EVDEV_KEY_RIGHTBRACE,
    EVDEV_KEY_SPACE, MINIMAL_XKB_KEYMAP, create_keymap_memfd, gdk_keyval_to_evdev,
};
use super::safety_gate::{
    MAX_NIRI_OUTPUTS_RESPONSE_BYTES, SocketProbeResult, check_socket_candidates,
    find_niri_sockets_for_wayland_display, is_probe_authorized_with, probe_niri_outputs_on_socket,
    verify_nested_niri_outputs_json, verify_nested_niri_outputs_on_socket,
};

#[test]
fn safety_gate_authorizes_explicit_env_and_nested_outputs_but_blocks_physical_outputs() {
    assert!(is_probe_authorized_with(Some("1"), None, || false));
    assert!(is_probe_authorized_with(None, Some("1"), || false));
    assert!(is_probe_authorized_with(None, None, || true));
    assert!(!is_probe_authorized_with(Some("0"), Some("false"), || false));

    // Direct JSON output validation
    assert!(verify_nested_niri_outputs_json(
        r#"{"Ok":{"Outputs":{"winit-1":{},"headless-0":{}}}}"#
    ));
    assert!(!verify_nested_niri_outputs_json(
        r#"{"Ok":{"Outputs":{"DP-1":{}}}}"#
    ));
    assert!(!verify_nested_niri_outputs_json(
        r#"{"Ok":{"Outputs":{"winit-1":{},"HDMI-A-1":{}}}}"#
    ));
    assert!(!verify_nested_niri_outputs_json(r#"{"Ok":{"Outputs":{}}}"#));
    assert!(!verify_nested_niri_outputs_json(r#"{"Err":"nope"}"#));

    // Live Unix socket handshake verification
    let sock_dir = std::env::temp_dir().join(format!(
        "niridesk-ctl-wli-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::remove_dir_all(&sock_dir);
    fs::create_dir_all(&sock_dir).unwrap();
    let sock_path = sock_dir.join("niri-mock.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();

    let srv = std::thread::spawn(move || {
        for reply in [
            "{\"Ok\":{\"Outputs\":{\"headless-1\":{}}}}\n",
            "{\"Ok\":{\"Outputs\":{\"DP-1\":{}}}}\n",
        ] {
            if let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(&stream);
                let mut req = String::new();
                let _ = reader.read_line(&mut req);
                assert_eq!(req.trim(), "\"Outputs\"");
                let mut w = &stream;
                let _ = w.write_all(reply.as_bytes());
            }
        }
    });

    assert!(verify_nested_niri_outputs_on_socket(&sock_path));
    assert!(!verify_nested_niri_outputs_on_socket(&sock_path));
    let _ = srv.join();
    assert!(!verify_nested_niri_outputs_on_socket(
        &sock_dir.join("missing.sock")
    ));
    let _ = fs::remove_dir_all(&sock_dir);
}

#[test]
fn safety_gate_skips_stale_socket_and_caps_oversized_response() {
    let sock_dir = std::env::temp_dir().join(format!(
        "niridesk-ctl-wli-stale-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = fs::remove_dir_all(&sock_dir);
    fs::create_dir_all(&sock_dir).unwrap();

    // Create a stale socket path (never listening)
    let stale_sock = sock_dir.join("niri.wl-test.stale.sock");
    {
        let _tmp_listener = UnixListener::bind(&stale_sock).unwrap();
    }
    // Note: UnixListener drops without unlinking the socket file, leaving a genuine stale socket.
    let live_sock = sock_dir.join("niri.wl-test.live.sock");
    let live_listener = UnixListener::bind(&live_sock).unwrap();
    let live_srv = std::thread::spawn(move || {
        if let Ok((stream, _)) = live_listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
            let mut w = &stream;
            let _ = w.write_all(b"{\"Ok\":{\"Outputs\":{\"headless-0\":{}}}}\n");
        }
    });

    assert_eq!(
        probe_niri_outputs_on_socket(&stale_sock),
        SocketProbeResult::Unreachable
    );
    assert!(check_socket_candidates(&[stale_sock.clone(), live_sock.clone()]));
    let _ = live_srv.join();

    // Oversized response without newline must be bounded and rejected fail-closed.
    let big_sock = sock_dir.join("niri.wl-test.big.sock");
    let big_listener = UnixListener::bind(&big_sock).unwrap();
    let big_srv = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = big_listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
            let payload = vec![b'x'; (MAX_NIRI_OUTPUTS_RESPONSE_BYTES as usize) + 4096];
            let _ = stream.write_all(&payload);
        }
    });
    assert_eq!(
        probe_niri_outputs_on_socket(&big_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = big_srv.join();
    let _ = fs::remove_dir_all(&sock_dir);
}

#[test]
fn keymap_memfd_and_evdev_table_cover_control_and_fallback_keys() {
    let (fd, size) = create_keymap_memfd().expect("create keymap memfd");
    assert_eq!(size as usize, MINIMAL_XKB_KEYMAP.len() + 1);
    let mut file = fs::File::from(fd);
    file.rewind().unwrap();
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).unwrap();
    assert_eq!(
        buf.last(),
        Some(&0),
        "Wayland keymap memfd must end with NUL byte"
    );
    assert_eq!(&buf[..buf.len() - 1], MINIMAL_XKB_KEYMAP.as_bytes());

    assert_eq!(gdk_keyval_to_evdev(0xff1b), EVDEV_KEY_ESC);
    assert_eq!(gdk_keyval_to_evdev(0xff0d), EVDEV_KEY_ENTER);
    assert_eq!(gdk_keyval_to_evdev(0x0020), EVDEV_KEY_SPACE);
    assert_eq!(gdk_keyval_to_evdev(0x9999_9999), EVDEV_KEY_A);

    // Verify all immutability seals were applied before exposing the keymap FD.
    let (sealed_fd, _) = create_keymap_memfd().expect("create sealed keymap memfd");
    let raw_fd = std::os::fd::AsRawFd::as_raw_fd(&sealed_fd);
    // SAFETY: `raw_fd` is borrowed from the live `OwnedFd` `sealed_fd`; `F_GET_SEALS` takes no
    // extra argument.
    let seals = unsafe { libc::fcntl(raw_fd, libc::F_GET_SEALS) };
    let expected =
        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
    assert_eq!(seals & expected, expected);
}

#[test]
fn gdk_keyval_table_covers_full_alphanumeric_navigation_and_monotonic_clock() {
    // Digits 1..=9, 0
    for d in 1_u32..=9 {
        assert_eq!(gdk_keyval_to_evdev(0x0030 + d), d + 1);
    }
    assert_eq!(gdk_keyval_to_evdev(0x0030), 11);

    // Previously unmapped letters & brackets & navigation keys
    assert_eq!(gdk_keyval_to_evdev(b'r' as u32), 19);
    assert_eq!(gdk_keyval_to_evdev(b'R' as u32), 19);
    assert_eq!(gdk_keyval_to_evdev(b's' as u32), 31);
    assert_eq!(gdk_keyval_to_evdev(b'b' as u32), 48);
    assert_eq!(gdk_keyval_to_evdev(b'z' as u32), 44);
    assert_eq!(gdk_keyval_to_evdev(0x005b), EVDEV_KEY_LEFTBRACE);
    assert_eq!(gdk_keyval_to_evdev(0x005d), EVDEV_KEY_RIGHTBRACE);
    assert_eq!(gdk_keyval_to_evdev(0xff50), EVDEV_KEY_HOME);
    assert_eq!(gdk_keyval_to_evdev(0xff55), EVDEV_KEY_PAGEUP);
    assert_eq!(gdk_keyval_to_evdev(0xff56), EVDEV_KEY_PAGEDOWN);
    assert_eq!(gdk_keyval_to_evdev(0xff57), EVDEV_KEY_END);

    // Monotonic timestamp never goes backwards over a short sleep
    let t0 = now_ms();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let t1 = now_ms();
    assert!(t1.wrapping_sub(t0) >= 1);
}

#[test]
fn scroll_dy_guard_and_display_name_validation_fail_closed() {
    assert_eq!(sanitize_scroll_dy(f64::NAN), None);
    assert_eq!(sanitize_scroll_dy(f64::INFINITY), None);
    assert_eq!(sanitize_scroll_dy(f64::NEG_INFINITY), None);
    assert_eq!(sanitize_scroll_dy(12.5), Some(12.5));
    assert_eq!(sanitize_scroll_dy(1_000_000.0), Some(10_000.0));
    assert_eq!(sanitize_scroll_dy(-1_000_000.0), Some(-10_000.0));

    for bad in ["", ".", "..", "wayland-0\0evil", "/"] {
        assert!(
            find_niri_sockets_for_wayland_display(bad).is_empty(),
            "expected empty candidates for invalid display {bad:?}"
        );
    }
}
