//! Unit tests for `niridesk_ctl::wayland_input`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::driver::{now_ms, sanitize_scroll_dy};
use super::keymap::{
    EVDEV_KEY_A, EVDEV_KEY_END, EVDEV_KEY_ENTER, EVDEV_KEY_ESC, EVDEV_KEY_HOME,
    EVDEV_KEY_LEFTBRACE, EVDEV_KEY_PAGEDOWN, EVDEV_KEY_PAGEUP, EVDEV_KEY_RIGHTBRACE,
    EVDEV_KEY_SPACE, EVDEV_KEY_TAB, MINIMAL_XKB_KEYMAP, create_keymap_memfd, gdk_keyval_to_evdev,
};
use super::safety_gate::{
    MAX_NIRI_OUTPUTS_RESPONSE_BYTES, SocketProbeResult, check_socket_candidates,
    find_niri_sockets_for_wayland_display, is_probe_authorized_with, probe_niri_outputs_on_socket,
    verify_nested_niri_outputs_json, verify_nested_niri_outputs_on_socket,
};

static NEXT_TEMP_DIR_ID: AtomicU64 = AtomicU64::new(0);

/// Unique private temp directory with RAII cleanup on drop (including test panics).
struct TempSockDir {
    path: PathBuf,
}

impl TempSockDir {
    fn new(label: &str) -> Self {
        let pid = std::process::id();
        let base = std::env::temp_dir();
        loop {
            let seq = NEXT_TEMP_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("niridesk-ctl-wli-{label}-{pid}-{seq}"));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self { path },
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create temp sock dir {}: {err}", path.display()),
            }
        }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempSockDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Bind and immediately shut down a Unix listener without unlinking, leaving a genuine stale
/// socket file on disk.
///
/// Calling `shutdown(SHUT_RDWR)` before dropping transitions the listening socket out of
/// `TCP_LISTEN` immediately so a concurrent `Command::spawn()` (`vfork`/`clone` inheriting
/// `SOCK_CLOEXEC` FDs until `execve`) in another test thread cannot keep the listener alive
/// after `drop(listener)`.
fn bind_stale_socket(path: &Path) -> UnixListener {
    let listener = UnixListener::bind(path).expect("bind temporary stale socket");
    let raw_fd = listener.as_raw_fd();
    // SAFETY: `raw_fd` is borrowed from the live `UnixListener` `listener`; `shutdown` operates
    // on a valid socket FD with `SHUT_RDWR` and retains no references after return.
    let rc = unsafe { libc::shutdown(raw_fd, libc::SHUT_RDWR) };
    assert_eq!(
        rc,
        0,
        "shutdown temporary stale socket {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    listener
}

fn spawn_nested_reply_server(sock_path: &Path) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind(sock_path).unwrap();
    std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
            let mut w = &stream;
            let _ = w.write_all(b"{\"Ok\":{\"Outputs\":{\"headless-0\":{}}}}\n");
        }
    })
}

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
    let sock_dir = TempSockDir::new("auth");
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
}

#[test]
fn safety_gate_skips_stale_socket_and_caps_oversized_response() {
    let sock_dir = TempSockDir::new("stale");

    // Create a stale socket path (shut down and dropped without unlinking).
    let stale_sock = sock_dir.join("niri.wl-test.stale.sock");
    drop(bind_stale_socket(&stale_sock));
    assert!(
        fs::symlink_metadata(&stale_sock)
            .unwrap()
            .file_type()
            .is_socket(),
        "stale socket file must remain on disk for probe verification"
    );

    let live_sock = sock_dir.join("niri.wl-test.live.sock");
    let live_srv = spawn_nested_reply_server(&live_sock);

    assert_eq!(
        probe_niri_outputs_on_socket(&stale_sock),
        SocketProbeResult::Unreachable
    );
    assert!(check_socket_candidates(&[stale_sock.clone(), live_sock.clone()]));
    let _ = live_srv.join();

    // Simulate a concurrent `fork`/`vfork` child still holding a duplicated FD to the shut-down
    // listener before `execve` closes `SOCK_CLOEXEC` FDs: the stale socket must stay unreachable.
    let dup_stale_sock = sock_dir.join("niri.wl-test.dup-stale.sock");
    let dup_fd = {
        let listener = bind_stale_socket(&dup_stale_sock);
        // SAFETY: `listener.as_raw_fd()` is a live socket FD; `dup` returns either a new owned FD
        // or `-1` on error.
        let fd = unsafe { libc::dup(listener.as_raw_fd()) };
        assert!(fd >= 0, "dup listener fd: {}", std::io::Error::last_os_error());
        // SAFETY: `fd` was just freshly returned by `libc::dup` with unique ownership.
        unsafe { OwnedFd::from_raw_fd(fd) }
    };
    assert_eq!(
        probe_niri_outputs_on_socket(&dup_stale_sock),
        SocketProbeResult::Unreachable
    );
    drop(dup_fd);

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
}

#[test]
fn safety_gate_fails_closed_on_live_eof_and_reset_without_skipping_to_nested() {
    let sock_dir = TempSockDir::new("failclosed");

    // Live server reads request and immediately closes with EOF.
    let eof_sock = sock_dir.join("niri.wl-test.eof.sock");
    let eof_listener = UnixListener::bind(&eof_sock).unwrap();
    let eof_srv = std::thread::spawn(move || {
        if let Ok((stream, _)) = eof_listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
        }
    });
    assert_eq!(
        probe_niri_outputs_on_socket(&eof_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = eof_srv.join();

    // Live server accepts and drops without reading (triggers ECONNRESET / EPIPE on client).
    let rst_sock = sock_dir.join("niri.wl-test.rst.sock");
    let rst_listener = UnixListener::bind(&rst_sock).unwrap();
    let rst_srv = std::thread::spawn(move || {
        let _ = rst_listener.accept();
    });
    assert_eq!(
        probe_niri_outputs_on_socket(&rst_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = rst_srv.join();

    // Fail-closed candidate must block fallback to a subsequent nested socket.
    let eof_sock2 = sock_dir.join("niri.wl-test.eof2.sock");
    let eof_listener2 = UnixListener::bind(&eof_sock2).unwrap();
    let eof_srv2 = std::thread::spawn(move || {
        if let Ok((stream, _)) = eof_listener2.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
        }
    });
    let nested_sock = sock_dir.join("niri.wl-test.nested.sock");
    let nested_listener = UnixListener::bind(&nested_sock).unwrap();
    nested_listener
        .set_nonblocking(true)
        .expect("set nested listener nonblocking");
    assert!(!check_socket_candidates(&[eof_sock2, nested_sock]));
    assert!(
        matches!(nested_listener.accept(), Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock),
        "fallback nested socket must never be contacted after a fail-closed candidate"
    );
    let _ = eof_srv2.join();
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
    assert_eq!(gdk_keyval_to_evdev(0xff09), EVDEV_KEY_TAB);
    assert_eq!(gdk_keyval_to_evdev(0xfe20), EVDEV_KEY_TAB);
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
fn iso_left_tab_maps_to_tab_while_cjk_keyvals_stay_unmapped() {
    assert_eq!(gdk_keyval_to_evdev(0xff09), EVDEV_KEY_TAB);
    assert_eq!(gdk_keyval_to_evdev(0xfe20), EVDEV_KEY_TAB);
    // Non-QWERTY CJK Unicode keyvals intentionally stay unmapped (fallback to `EVDEV_KEY_A`).
    assert_eq!(gdk_keyval_to_evdev(0x591c), EVDEV_KEY_A); // '夜'
    assert_eq!(gdk_keyval_to_evdev(0x5e8f), EVDEV_KEY_A); // '序'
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

const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_NON_CTRL: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn c0_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn spawn_raw_reply_server(sock_path: &Path, reply: Vec<u8>) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind(sock_path).unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(&stream);
            let mut req = String::new();
            let _ = reader.read_line(&mut req);
            let _ = stream.write_all(&reply);
            let _ = stream.flush();
        }
    })
}

#[test]
fn safety_gate_short_circuits_and_rejects_malformed_auth_values_and_json() {
    // Explicit "1" must short-circuit without invoking the nested-output probe closure.
    let mut called = false;
    assert!(is_probe_authorized_with(Some("1"), None, || {
        called = true;
        false
    }));
    assert!(!called);
    assert!(is_probe_authorized_with(None, Some("1"), || {
        called = true;
        false
    }));
    assert!(!called);

    // Non-exact strings (whitespace, Bidi, numeric != 1, truthy words) must fall through.
    for non_exact in ["", "0", "2", "true", " 1", "1 ", "1\n", "1\u{200B}", "1\u{00A0}"] {
        let mut fell_through = false;
        assert!(!is_probe_authorized_with(
            Some(non_exact),
            Some(non_exact),
            || {
                fell_through = true;
                false
            }
        ));
        assert!(fell_through, "expected fallthrough for {non_exact:?}");
    }

    // Case-insensitive virtual output prefixes are accepted; malformed JSON & mixed outputs fail closed.
    assert!(verify_nested_niri_outputs_json(
        r#"{"Ok":{"Outputs":{"WINIT-0":{},"Headless-2":{}}}}"#
    ));
    for bad_json in [
        "",
        "not-json",
        "null",
        "[]",
        r#"{"Ok":null}"#,
        r#"{"Ok":{}}"#,
        r#"{"Ok":{"Outputs":null}}"#,
        r#"{"Ok":{"Outputs":[]}}"#,
        r#"{"Ok":{"Outputs":{}}}"#,
        r#"{"Ok":{"Outputs":{"headless-0":{},"eDP-1":{}}}}"#,
        r#"{"Ok":{"Outputs":{"winit-0":{},"DP-2":{}}}}"#,
        r#"{"Ok":{"Outputs":{"headless-0":{}}}} trailing"#,
        r#"{"Ok":{"Outputs":{"DP-1\u202Ewinit":{}}}}"#,
        r#"{"Ok":{"Outputs":{"\u200Bheadless-0":{}}}}"#,
    ] {
        assert!(
            !verify_nested_niri_outputs_json(bad_json),
            "expected rejection for malformed/physical JSON {bad_json:?}"
        );
    }

    // Virtual-prefix keys carrying any C0/C1 control or canonical 17 Bidi char must fail closed.
    assert!(!verify_nested_niri_outputs_json(
        "{\"Ok\":{\"Outputs\":{\"winit-0\\u202EDP-1\":{}}}}"
    ));
    for ch in c0_c1_controls().into_iter().chain(BIDI_CONTROLS) {
        let key = format!("winit-0{ch}tail");
        let payload = serde_json::json!({ "Ok": { "Outputs": { key: {} } } }).to_string();
        assert!(
            !verify_nested_niri_outputs_json(&payload),
            "expected rejection for control/Bidi char U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn safety_gate_socket_size_cap_exact_boundary_invalid_utf8_and_candidates() {
    let sock_dir = TempSockDir::new("bounds");
    let cap = MAX_NIRI_OUTPUTS_RESPONSE_BYTES as usize;

    // Regular file (not a socket) and missing path are unreachable.
    let reg_file = sock_dir.join("not-a-socket.sock");
    fs::write(&reg_file, b"plain").unwrap();
    assert_eq!(
        probe_niri_outputs_on_socket(&reg_file),
        SocketProbeResult::Unreachable
    );
    assert_eq!(
        probe_niri_outputs_on_socket(&sock_dir.join("absent.sock")),
        SocketProbeResult::Unreachable
    );

    // Exact 64 KiB valid nested JSON response (including trailing newline) is accepted.
    let prefix = br#"{"Ok":{"Outputs":{"headless-0":{}}}}"#;
    let mut exact_ok = Vec::with_capacity(cap);
    exact_ok.extend_from_slice(prefix);
    exact_ok.resize(cap - 1, b' ');
    exact_ok.push(b'\n');
    let exact_sock = sock_dir.join("niri.exact.sock");
    let exact_srv = spawn_raw_reply_server(&exact_sock, exact_ok);
    assert_eq!(
        probe_niri_outputs_on_socket(&exact_sock),
        SocketProbeResult::NestedOnly
    );
    let _ = exact_srv.join();

    // 64 KiB + 1 byte valid nested JSON response must fail closed.
    let mut over_ok = Vec::with_capacity(cap + 1);
    over_ok.extend_from_slice(prefix);
    over_ok.resize(cap, b' ');
    over_ok.push(b'\n');
    let over_sock = sock_dir.join("niri.over.sock");
    let over_srv = spawn_raw_reply_server(&over_sock, over_ok);
    assert_eq!(
        probe_niri_outputs_on_socket(&over_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = over_srv.join();

    // Invalid UTF-8 and empty-line responses fail closed without panicking.
    let utf8_sock = sock_dir.join("niri.badutf8.sock");
    let utf8_srv = spawn_raw_reply_server(&utf8_sock, vec![0xFF, 0xFE, 0x80, b'\n']);
    assert_eq!(
        probe_niri_outputs_on_socket(&utf8_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = utf8_srv.join();

    let empty_sock = sock_dir.join("niri.empty.sock");
    let empty_srv = spawn_raw_reply_server(&empty_sock, b"\n".to_vec());
    assert_eq!(
        probe_niri_outputs_on_socket(&empty_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = empty_srv.join();

    // Silent server triggers read timeout and fails closed.
    let hang_sock = sock_dir.join("niri.hang.sock");
    let hang_listener = UnixListener::bind(&hang_sock).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let hang_srv = std::thread::spawn(move || {
        if let Ok((_stream, _)) = hang_listener.accept() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        }
    });
    assert_eq!(
        probe_niri_outputs_on_socket(&hang_sock),
        SocketProbeResult::HasPhysicalOrInvalid
    );
    let _ = tx.send(());
    let _ = hang_srv.join();

    // Candidate list edge cases: empty, all-unreachable, and short-circuit on first nested socket.
    assert!(!check_socket_candidates(&[]));
    assert!(!check_socket_candidates(std::slice::from_ref(&reg_file)));
    let first_nested = sock_dir.join("niri.first.sock");
    let first_srv = spawn_nested_reply_server(&first_nested);
    let second_sock = sock_dir.join("niri.second.sock");
    let second_listener = UnixListener::bind(&second_sock).unwrap();
    second_listener.set_nonblocking(true).unwrap();
    assert!(check_socket_candidates(&[reg_file, first_nested, second_sock]));
    assert!(
        matches!(second_listener.accept(), Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock),
        "subsequent candidate must not be contacted after a verified nested socket"
    );
    let _ = first_srv.join();
}

#[test]
fn unicode_controls_bidi_and_ws_never_panic_display_validation_or_keymap() {
    let controls = c0_c1_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_CONTROLS.len(), 17);
    assert_eq!(UNICODE_WS_NON_CTRL.len(), 18);

    for ch in controls
        .iter()
        .chain(BIDI_CONTROLS.iter())
        .chain(UNICODE_WS_NON_CTRL.iter())
    {
        let display = format!("wayland-probe-{ch}x");
        let _ = find_niri_sockets_for_wayland_display(&display);
        assert_eq!(gdk_keyval_to_evdev(*ch as u32), EVDEV_KEY_A);
    }

    // Path separators (`/` / `\`), NUL, and `..` must be rejected directly instead of taking basename.
    for bad in [
        "sub/wayland-1",
        "/wayland-1",
        "sub\\wayland-1",
        "wayland-1\0evil",
        "a..b",
        "..wayland-1",
        "wayland-1..",
    ] {
        assert!(
            find_niri_sockets_for_wayland_display(bad).is_empty(),
            "expected rejection for path-like display {bad:?}"
        );
    }
}

#[test]
fn keymap_covers_all_26_letters_uniquely_and_seals_fd_against_writes() {
    let mut seen = std::collections::HashSet::new();
    for lower in b'a'..=b'z' {
        let upper = lower.to_ascii_uppercase();
        let ev_lo = gdk_keyval_to_evdev(u32::from(lower));
        let ev_hi = gdk_keyval_to_evdev(u32::from(upper));
        assert_eq!(ev_lo, ev_hi, "case mismatch for ASCII letter {}", lower as char);
        assert!(
            seen.insert(ev_lo),
            "duplicate evdev keycode {ev_lo} for letter {}",
            lower as char
        );
    }
    assert_eq!(seen.len(), 26);

    // Bracket shift pairs & extreme keyval boundaries.
    assert_eq!(gdk_keyval_to_evdev(b'{' as u32), EVDEV_KEY_LEFTBRACE);
    assert_eq!(gdk_keyval_to_evdev(b'}' as u32), EVDEV_KEY_RIGHTBRACE);
    assert_eq!(gdk_keyval_to_evdev(0), EVDEV_KEY_A);
    assert_eq!(gdk_keyval_to_evdev(u32::MAX), EVDEV_KEY_A);

    // Every exported keycode must have `evdev + 8` declared inside `MINIMAL_XKB_KEYMAP`.
    for key in [
        EVDEV_KEY_ESC,
        EVDEV_KEY_ENTER,
        EVDEV_KEY_TAB,
        EVDEV_KEY_SPACE,
        EVDEV_KEY_HOME,
        EVDEV_KEY_PAGEUP,
        EVDEV_KEY_PAGEDOWN,
        EVDEV_KEY_END,
        EVDEV_KEY_LEFTBRACE,
        EVDEV_KEY_RIGHTBRACE,
        EVDEV_KEY_A,
    ] {
        let xkb = key + 8;
        assert!(
            MINIMAL_XKB_KEYMAP.contains(&format!("= {xkb};")),
            "MINIMAL_XKB_KEYMAP missing xkb keycode {xkb} (evdev {key})"
        );
    }

    // Attempting to write to the sealed memfd must fail (F_SEAL_WRITE).
    let (fd, _) = create_keymap_memfd().expect("create keymap memfd");
    let mut file = fs::File::from(fd);
    let err = file.write(b"mutated").expect_err("sealed memfd must reject writes");
    assert_eq!(err.raw_os_error(), Some(libc::EPERM));
}

#[test]
fn scroll_dy_saturation_boundaries_and_monotonic_clock_ordering() {
    assert_eq!(sanitize_scroll_dy(0.0), Some(0.0));
    assert_eq!(sanitize_scroll_dy(-0.0), Some(-0.0));
    assert_eq!(sanitize_scroll_dy(-f64::NAN), None);
    assert_eq!(sanitize_scroll_dy(10_000.0), Some(10_000.0));
    assert_eq!(sanitize_scroll_dy(-10_000.0), Some(-10_000.0));
    assert_eq!(sanitize_scroll_dy(10_000.001), Some(10_000.0));
    assert_eq!(sanitize_scroll_dy(-10_000.001), Some(-10_000.0));
    assert_eq!(sanitize_scroll_dy(f64::MAX), Some(10_000.0));
    assert_eq!(sanitize_scroll_dy(f64::MIN), Some(-10_000.0));
    assert_eq!(sanitize_scroll_dy(f64::MIN_POSITIVE), Some(f64::MIN_POSITIVE));
    assert_eq!(sanitize_scroll_dy(f64::EPSILON), Some(f64::EPSILON));

    let mut prev = now_ms();
    for _ in 0..32 {
        let cur = now_ms();
        assert!(cur.wrapping_sub(prev) < 10_000);
        prev = cur;
    }
}
