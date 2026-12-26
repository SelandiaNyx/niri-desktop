//! Unit tests for terminal `app_id` routing and sealed `memfd` XKB keymap allocation.

use std::os::fd::AsRawFd;

use super::{
    MINIMAL_US_EVDEV_XKB_KEYMAP, PasteChord, create_memfd_with_bytes, is_terminal_app_id,
    paste_chord_for_app,
};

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
    use super::devices::sanitize_wl_fixed;

    assert!(sanitize_wl_fixed(f64::NAN, "dx").is_err());
    assert!(sanitize_wl_fixed(f64::INFINITY, "dx").is_err());
    assert!(sanitize_wl_fixed(f64::NEG_INFINITY, "axis value").is_err());
    assert_eq!(sanitize_wl_fixed(12.5, "dx").unwrap(), 12.5);
    assert_eq!(sanitize_wl_fixed(1e20, "dx").unwrap(), 8_388_607.0);
    assert_eq!(sanitize_wl_fixed(-1e20, "dy").unwrap(), -8_388_608.0);
}
