//! Unit tests for `virtual_input` terminal `app_id` routing, XKB keymap integrity, evdev/modifier
//! constants, `wl_fixed_t` sanitization, sealed `memfd` allocation, and default state types.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

use super::devices::sanitize_wl_fixed;
use super::memfd_and_globals::{InputGlobalsState, monotonic_ms};
use super::{
    MINIMAL_US_EVDEV_XKB_KEYMAP, PasteChord, ScrollAxis, TERMINAL_APP_IDS, VirtualInputError,
    WL_KEY_PRESSED, WL_KEY_RELEASED, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, create_memfd_with_bytes,
    evdev_buttons, evdev_keys, is_terminal_app_id, paste_chord_for_app, xkb_mods,
};

type KeycodeEntry = (&'static str, u32);

const EVDEV_TO_XKB: &[KeycodeEntry] = &[
    ("<ESC>", evdev_keys::KEY_ESC),
    ("<AE01>", evdev_keys::KEY_1),
    ("<AE02>", evdev_keys::KEY_2),
    ("<AE03>", evdev_keys::KEY_3),
    ("<AE04>", evdev_keys::KEY_4),
    ("<AE05>", evdev_keys::KEY_5),
    ("<AE06>", evdev_keys::KEY_6),
    ("<AE07>", evdev_keys::KEY_7),
    ("<AE08>", evdev_keys::KEY_8),
    ("<AE09>", evdev_keys::KEY_9),
    ("<AE10>", evdev_keys::KEY_0),
    ("<AE11>", evdev_keys::KEY_MINUS),
    ("<AE12>", evdev_keys::KEY_EQUAL),
    ("<BKSP>", evdev_keys::KEY_BACKSPACE),
    ("<TAB>", evdev_keys::KEY_TAB),
    ("<AD01>", evdev_keys::KEY_Q),
    ("<AD02>", evdev_keys::KEY_W),
    ("<AD03>", evdev_keys::KEY_E),
    ("<AD04>", evdev_keys::KEY_R),
    ("<AD05>", evdev_keys::KEY_T),
    ("<AD06>", evdev_keys::KEY_Y),
    ("<AD07>", evdev_keys::KEY_U),
    ("<AD08>", evdev_keys::KEY_I),
    ("<AD09>", evdev_keys::KEY_O),
    ("<AD10>", evdev_keys::KEY_P),
    ("<AD11>", evdev_keys::KEY_LEFTBRACE),
    ("<AD12>", evdev_keys::KEY_RIGHTBRACE),
    ("<RTRN>", evdev_keys::KEY_ENTER),
    ("<LCTL>", evdev_keys::KEY_LEFTCTRL),
    ("<AC01>", evdev_keys::KEY_A),
    ("<AC02>", evdev_keys::KEY_S),
    ("<AC03>", evdev_keys::KEY_D),
    ("<AC04>", evdev_keys::KEY_F),
    ("<AC05>", evdev_keys::KEY_G),
    ("<AC06>", evdev_keys::KEY_H),
    ("<AC07>", evdev_keys::KEY_J),
    ("<AC08>", evdev_keys::KEY_K),
    ("<AC09>", evdev_keys::KEY_L),
    ("<AC10>", evdev_keys::KEY_SEMICOLON),
    ("<AC11>", evdev_keys::KEY_APOSTROPHE),
    ("<TLDE>", evdev_keys::KEY_GRAVE),
    ("<LFSH>", evdev_keys::KEY_LEFTSHIFT),
    ("<BKSL>", evdev_keys::KEY_BACKSLASH),
    ("<AB01>", evdev_keys::KEY_Z),
    ("<AB02>", evdev_keys::KEY_X),
    ("<AB03>", evdev_keys::KEY_C),
    ("<AB04>", evdev_keys::KEY_V),
    ("<AB05>", evdev_keys::KEY_B),
    ("<AB06>", evdev_keys::KEY_N),
    ("<AB07>", evdev_keys::KEY_M),
    ("<AB08>", evdev_keys::KEY_COMMA),
    ("<AB09>", evdev_keys::KEY_DOT),
    ("<AB10>", evdev_keys::KEY_SLASH),
    ("<RTSH>", evdev_keys::KEY_RIGHTSHIFT),
    ("<LALT>", evdev_keys::KEY_LEFTALT),
    ("<SPCE>", evdev_keys::KEY_SPACE),
    ("<CAPS>", evdev_keys::KEY_CAPSLOCK),
    ("<FK01>", evdev_keys::KEY_F1),
    ("<FK02>", evdev_keys::KEY_F2),
    ("<FK03>", evdev_keys::KEY_F3),
    ("<FK04>", evdev_keys::KEY_F4),
    ("<FK05>", evdev_keys::KEY_F5),
    ("<FK06>", evdev_keys::KEY_F6),
    ("<FK07>", evdev_keys::KEY_F7),
    ("<FK08>", evdev_keys::KEY_F8),
    ("<FK09>", evdev_keys::KEY_F9),
    ("<FK10>", evdev_keys::KEY_F10),
    ("<FK11>", evdev_keys::KEY_F11),
    ("<FK12>", evdev_keys::KEY_F12),
    ("<RCTL>", evdev_keys::KEY_RIGHTCTRL),
    ("<RALT>", evdev_keys::KEY_RIGHTALT),
    ("<HOME>", evdev_keys::KEY_HOME),
    ("<UP>", evdev_keys::KEY_UP),
    ("<PGUP>", evdev_keys::KEY_PAGEUP),
    ("<LEFT>", evdev_keys::KEY_LEFT),
    ("<RGHT>", evdev_keys::KEY_RIGHT),
    ("<END>", evdev_keys::KEY_END),
    ("<DOWN>", evdev_keys::KEY_DOWN),
    ("<PGDN>", evdev_keys::KEY_PAGEDOWN),
    ("<INS>", evdev_keys::KEY_INSERT),
    ("<DELE>", evdev_keys::KEY_DELETE),
    ("<LWIN>", evdev_keys::KEY_LEFTMETA),
    ("<RWIN>", evdev_keys::KEY_RIGHTMETA),
];

fn parse_xkb_keycodes(keymap: &str) -> BTreeMap<&str, u32> {
    let mut map = BTreeMap::new();
    let mut in_section = false;
    for line in keymap.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("xkb_keycodes ") {
            in_section = true;
            continue;
        }
        if in_section && trimmed == "};" {
            break;
        }
        if !in_section || !trimmed.starts_with('<') {
            continue;
        }
        let (name, rest) = trimmed.split_once('=').expect("expected '=' in keycode line");
        let name = name.trim();
        let code = rest
            .trim()
            .trim_end_matches(';')
            .parse::<u32>()
            .expect("expected numeric xkb keycode");
        assert!(
            map.insert(name, code).is_none(),
            "duplicate keycode declaration for {name}"
        );
    }
    map
}

fn parse_xkb_symbols_and_modmaps(keymap: &str) -> (BTreeSet<&str>, Vec<&str>) {
    let mut symbol_keys = BTreeSet::new();
    let mut modmap_keys = Vec::new();
    let mut in_section = false;
    for line in keymap.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("xkb_symbols ") {
            in_section = true;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("key ") {
            let name = rest.split_whitespace().next().expect("key name");
            assert!(symbol_keys.insert(name), "duplicate symbol key {name}");
        } else if trimmed.starts_with("modifier_map ")
            && let Some((_, body)) = trimmed.split_once('{')
            && let Some((list, _)) = body.split_once('}')
        {
            for item in list.split(',') {
                let name = item.trim();
                if !name.is_empty() {
                    modmap_keys.push(name);
                }
            }
        }
    }
    (symbol_keys, modmap_keys)
}

#[test]
fn terminal_app_ids_route_to_ctrl_shift_v_and_gui_apps_to_ctrl_v() {
    for term in [
        "Alacritty",
        "alacritty",
        "kitty",
        "foot",
        "com.mitchellh.ghostty",
        "org.wezfurlong.wezterm",
    ] {
        assert!(is_terminal_app_id(Some(term)), "expected terminal for {term}");
        assert_eq!(paste_chord_for_app(Some(term)), PasteChord::CtrlShiftV);
    }

    for gui in [
        Some("firefox"),
        Some("org.niridesk.Studio"),
        Some("chromium"),
        Some("code"),
        Some(""),
        None,
    ] {
        assert!(!is_terminal_app_id(gui), "expected GUI for {gui:?}");
        assert_eq!(paste_chord_for_app(gui), PasteChord::CtrlV);
    }
}

#[test]
fn memfd_keymap_is_sealed_and_contains_nul_terminated_xkb_v1_payload() {
    let mut bytes = MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes().to_vec();
    bytes.push(0);
    let fd = create_memfd_with_bytes(c"test-vkbd-keymap", &bytes).unwrap();

    // SAFETY: `fd` is a valid open memfd owned by this test frame.
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    assert!(seals >= 0);
    assert_ne!(seals & libc::F_SEAL_SHRINK, 0);
    assert_ne!(seals & libc::F_SEAL_GROW, 0);
    assert_ne!(seals & libc::F_SEAL_WRITE, 0);
    assert_ne!(seals & libc::F_SEAL_SEAL, 0);

    let mut read_back = vec![0_u8; bytes.len()];
    // SAFETY: `fd` is valid and `read_back` is a live writable buffer of `bytes.len()` bytes.
    let n = unsafe {
        libc::read(
            fd.as_raw_fd(),
            read_back.as_mut_ptr().cast::<libc::c_void>(),
            read_back.len(),
        )
    };
    assert_eq!(n as usize, bytes.len());
    assert_eq!(read_back.last().copied(), Some(0));
    let text = std::str::from_utf8(&read_back[..read_back.len() - 1]).unwrap();
    assert!(text.contains("xkb_keymap"));
    assert!(text.contains("<AD01> = 24;") && text.contains("<FK12> = 96;"));
    assert!(text.contains("key <AC01> { [ a, A ] };"));
}

#[test]
fn terminal_detection_covers_extra_terminals_without_short_suffix_false_positives() {
    for term in ["xterm", "org.kde.konsole", "gnome-terminal", "tilix", "rio", "st"] {
        assert!(is_terminal_app_id(Some(term)), "expected terminal for {term}");
    }
    assert!(!is_terminal_app_id(Some("com.example.st")));
    assert!(!is_terminal_app_id(Some("org.example.rio")));
}

#[test]
fn sanitize_wl_fixed_rejects_non_finite_and_clamps_range() {
    assert!(sanitize_wl_fixed(f64::NAN, "dx").is_err());
    assert!(sanitize_wl_fixed(f64::INFINITY, "dx").is_err());
    assert!(sanitize_wl_fixed(f64::NEG_INFINITY, "axis value").is_err());
    assert_eq!(sanitize_wl_fixed(12.5, "dx").unwrap(), 12.5);
    assert_eq!(sanitize_wl_fixed(1e20, "dx").unwrap(), 8_388_607.0);
    assert_eq!(sanitize_wl_fixed(-1e20, "dy").unwrap(), -8_388_608.0);
}

#[test]
fn protocol_button_and_modifier_constants_are_distinct_and_well_formed() {
    const {
        assert!(WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 == 1);
        assert!(WL_KEY_RELEASED == 0);
        assert!(WL_KEY_PRESSED == 1);

        assert!(evdev_buttons::BTN_LEFT == 0x110);
        assert!(evdev_buttons::BTN_RIGHT == 0x111);
        assert!(evdev_buttons::BTN_MIDDLE == 0x112);

        let all_mods = [
            xkb_mods::SHIFT,
            xkb_mods::LOCK,
            xkb_mods::CTRL,
            xkb_mods::MOD1_ALT,
            xkb_mods::MOD4_SUPER,
        ];
        let mut combined = 0_u32;
        let mut i = 0;
        while i < all_mods.len() {
            assert!(all_mods[i].is_power_of_two());
            assert!((combined & all_mods[i]) == 0);
            combined |= all_mods[i];
            i += 1;
        }
    }
}

#[test]
fn terminal_app_id_table_is_clean_unique_and_case_insensitive() {
    let mut seen = BTreeSet::new();
    for &id in TERMINAL_APP_IDS {
        assert!(!id.is_empty());
        assert_eq!(id.trim(), id, "whitespace-padded entry: {id:?}");
        assert!(id.is_ascii(), "non-ASCII entry: {id:?}");
        assert!(
            seen.insert(id.to_ascii_lowercase()),
            "duplicate terminal app_id: {id}"
        );

        let upper = id.to_ascii_uppercase();
        let lower = id.to_ascii_lowercase();
        let padded = format!("  {id}\t\n");
        for variant in [id, upper.as_str(), lower.as_str(), padded.as_str()] {
            assert!(is_terminal_app_id(Some(variant)), "failed for {variant:?}");
            assert_eq!(paste_chord_for_app(Some(variant)), PasteChord::CtrlShiftV);
        }

        let rdns = format!("io.example.custom.{id}");
        let tail_matches_bare = id.rsplit('.').next().is_some_and(|tail| {
            TERMINAL_APP_IDS
                .iter()
                .any(|c| !c.contains('.') && c.len() >= 4 && tail.eq_ignore_ascii_case(c))
        });
        assert_eq!(
            is_terminal_app_id(Some(&rdns)),
            tail_matches_bare,
            "reverse-DNS tail check failed for {rdns}"
        );
    }
}

#[test]
fn terminal_detection_rejects_substrings_trailing_dots_and_bidi_wrappers() {
    for non_term in [
        "   ",
        "\t\r\n",
        ".",
        "..",
        "kitty-notes",
        "football",
        "alacritty.helper",
        "xterm.wrapper",
        "org.gnome.Terminal.",
        "com.example.ST",
        "org.example.RIO",
        "\u{202E}kitty",
        "kitty\u{200B}",
        "st-extra",
    ] {
        assert!(!is_terminal_app_id(Some(non_term)), "false positive: {non_term:?}");
        assert_eq!(paste_chord_for_app(Some(non_term)), PasteChord::CtrlV);
    }

    assert!(is_terminal_app_id(Some("st-256color")));
    assert!(is_terminal_app_id(Some("com.example.st-256color")));
    assert!(is_terminal_app_id(Some("my.custom.foot")));
    assert!(is_terminal_app_id(Some("my.custom.rxvt")));
}

#[test]
fn xkb_keymap_is_pure_ascii_balanced_and_has_required_sections() {
    assert!(MINIMAL_US_EVDEV_XKB_KEYMAP.is_ascii());
    assert!(!MINIMAL_US_EVDEV_XKB_KEYMAP.contains('\0'));
    assert!(MINIMAL_US_EVDEV_XKB_KEYMAP.ends_with('\n'));
    assert!(u32::try_from(MINIMAL_US_EVDEV_XKB_KEYMAP.len() + 1).is_ok());

    let mut depth = 0_i32;
    for ch in MINIMAL_US_EVDEV_XKB_KEYMAP.chars() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                assert!(depth >= 0, "unbalanced closing brace");
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "unbalanced opening brace");

    for required in [
        "xkb_keycodes \"niridesk_evdev\"",
        "minimum = 8;",
        "maximum = 255;",
        "xkb_types \"minimal\"",
        "type \"ONE_LEVEL\"",
        "type \"TWO_LEVEL\"",
        "type \"ALPHABETIC\"",
        "xkb_compatibility \"minimal\"",
        "xkb_symbols \"us\"",
        "modifier_map Shift",
        "modifier_map Lock",
        "modifier_map Control",
        "modifier_map Mod1",
        "modifier_map Mod4",
    ] {
        assert!(
            MINIMAL_US_EVDEV_XKB_KEYMAP.contains(required),
            "missing XKB section/directive: {required}"
        );
    }
}

#[test]
fn xkb_keymap_keycodes_are_unique_in_range_and_cross_referenced() {
    let keycodes = parse_xkb_keycodes(MINIMAL_US_EVDEV_XKB_KEYMAP);
    assert!(!keycodes.is_empty());

    let mut used_codes = BTreeSet::new();
    for (&name, &code) in &keycodes {
        assert!(
            (8..=255).contains(&code),
            "keycode {name} = {code} out of XKB [8, 255] bounds"
        );
        assert!(
            used_codes.insert(code),
            "duplicate numeric xkb keycode {code} for {name}"
        );
    }

    let (symbol_keys, modmap_keys) = parse_xkb_symbols_and_modmaps(MINIMAL_US_EVDEV_XKB_KEYMAP);
    let declared_keys: BTreeSet<&str> = keycodes.keys().copied().collect();
    assert_eq!(
        declared_keys, symbol_keys,
        "declared xkb_keycodes and xkb_symbols keys diverged"
    );
    for mod_key in modmap_keys {
        assert!(
            declared_keys.contains(mod_key),
            "modifier_map references undeclared key {mod_key}"
        );
    }
}

#[test]
fn all_evdev_key_constants_match_xkb_keycode_plus_eight() {
    let keycodes = parse_xkb_keycodes(MINIMAL_US_EVDEV_XKB_KEYMAP);
    assert_eq!(keycodes.len(), EVDEV_TO_XKB.len());
    for &(xkb_name, evdev) in EVDEV_TO_XKB {
        let got = keycodes
            .get(xkb_name)
            .copied()
            .unwrap_or_else(|| panic!("missing XKB keycode {xkb_name}"));
        assert_eq!(
            got,
            evdev + 8,
            "{xkb_name} mismatch: expected evdev({evdev}) + 8"
        );
    }
}

#[test]
fn memfd_handles_empty_binary_and_large_payloads_with_cloexec_and_immutable_seals() {
    let cases: &[(&[u8], usize)] = &[(&[], 0), (&[0x00, 0x7F, 0x80, 0xFF, 0x00], 5)];
    for &(payload, expected_len) in cases {
        let fd = create_memfd_with_bytes(c"test-vkbd-edge", payload).unwrap();
        // SAFETY: `fd` is a valid owned memfd descriptor.
        let fd_flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
        assert_ne!(fd_flags & libc::FD_CLOEXEC, 0, "FD_CLOEXEC must be set");
        // SAFETY: `fd` is valid; querying current offset does not mutate state.
        assert_eq!(unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_CUR) }, 0);

        let mut buf = vec![0xAA_u8; expected_len.max(1)];
        // SAFETY: `fd` is valid and `buf` is a live writable buffer.
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                buf.as_mut_ptr().cast::<libc::c_void>(),
                buf.len(),
            )
        };
        assert_eq!(n, expected_len as isize);
        assert_eq!(&buf[..expected_len], payload);

        let byte = [0x42_u8];
        // SAFETY: `fd` is valid and `byte` is a 1-byte readable buffer.
        let write_rc = unsafe { libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
        assert_eq!(write_rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        // SAFETY: `fd` is valid; sealed memfd must reject ftruncate.
        assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 16) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        // SAFETY: `fd` is valid; F_SEAL_SEAL must prevent adding further seals.
        let reseal_rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_WRITE) };
        assert_eq!(reseal_rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
    }

    let large: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
    let fd = create_memfd_with_bytes(c"test-vkbd-large", &large).unwrap();
    let mut read_back = Vec::with_capacity(large.len());
    let mut chunk = [0_u8; 8192];
    loop {
        // SAFETY: `fd` is valid and `chunk` is a live writable buffer.
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                chunk.as_mut_ptr().cast::<libc::c_void>(),
                chunk.len(),
            )
        };
        assert!(n >= 0);
        if n == 0 {
            break;
        }
        read_back.extend_from_slice(&chunk[..n as usize]);
    }
    assert_eq!(read_back, large);
}

#[test]
fn memfd_rejects_oversized_name_cleanly() {
    // Linux MFD_NAME_MAX is 249 bytes (excluding the trailing NUL).
    let too_long = CString::new("a".repeat(250)).unwrap();
    let err = create_memfd_with_bytes(&too_long, b"x").expect_err("expected EINVAL");
    assert_eq!(err.raw_os_error(), Some(libc::EINVAL));
}

#[test]
fn sanitize_wl_fixed_preserves_boundaries_and_labels_errors() {
    assert_eq!(sanitize_wl_fixed(0.0, "dx").unwrap(), 0.0);
    assert_eq!(sanitize_wl_fixed(-0.0, "dy").unwrap(), 0.0);
    assert_eq!(sanitize_wl_fixed(1.0 / 256.0, "dx").unwrap(), 1.0 / 256.0);
    assert_eq!(sanitize_wl_fixed(-0.5, "axis").unwrap(), -0.5);
    assert_eq!(
        sanitize_wl_fixed(f64::MIN_POSITIVE, "axis").unwrap(),
        f64::MIN_POSITIVE
    );
    assert_eq!(sanitize_wl_fixed(8_388_607.0, "dx").unwrap(), 8_388_607.0);
    assert_eq!(sanitize_wl_fixed(-8_388_608.0, "dy").unwrap(), -8_388_608.0);
    assert_eq!(sanitize_wl_fixed(8_388_607.5, "dx").unwrap(), 8_388_607.0);
    assert_eq!(sanitize_wl_fixed(-8_388_608.5, "dy").unwrap(), -8_388_608.0);
    assert_eq!(sanitize_wl_fixed(f64::MAX, "dx").unwrap(), 8_388_607.0);
    assert_eq!(sanitize_wl_fixed(f64::MIN, "dy").unwrap(), -8_388_608.0);

    for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let err = sanitize_wl_fixed(bad, "wheel_delta").expect_err("non-finite must fail");
        match err {
            VirtualInputError::Io(io_err) => {
                assert_eq!(io_err.kind(), ErrorKind::InvalidInput);
                assert!(io_err.to_string().contains("wheel_delta"));
            }
            other => panic!("expected VirtualInputError::Io, got {other:?}"),
        }
    }
}

#[test]
fn monotonic_ms_is_non_decreasing_and_state_types_have_clean_defaults() {
    let t1 = monotonic_ms();
    let t2 = monotonic_ms();
    assert!(
        t2.wrapping_sub(t1) < 10_000,
        "monotonic_ms went backwards or jumped wildly: {t1} -> {t2}"
    );

    let state = InputGlobalsState::new();
    assert!(state.seat.is_none());
    assert!(state.outputs.is_empty());
    assert!(state.vkbd_manager.is_none());
    assert!(state.vptr_manager.is_none());

    assert_ne!(PasteChord::CtrlV, PasteChord::CtrlShiftV);
    assert_ne!(ScrollAxis::Vertical, ScrollAxis::Horizontal);

    let missing = VirtualInputError::MissingGlobal("wl_seat");
    assert!(missing.to_string().contains("wl_seat"));
    let io_err = VirtualInputError::from(io::Error::new(ErrorKind::BrokenPipe, "pipe"));
    assert!(io_err.to_string().contains("pipe"));
}
