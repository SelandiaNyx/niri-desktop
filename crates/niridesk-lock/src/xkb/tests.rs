//! Unit tests for `XkbKeyboardState`, Compose dead keys, media keys, and `fstat` pre-`mmap` guard.
//!
//! - **Owns**: Offline unit tests for `xkb::{state, compose_and_layout}`.
//! - **Does NOT own**: Live Wayland seat input.

use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsFd;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_wayland::virtual_input::MINIMAL_US_EVDEV_XKB_KEYMAP;

use super::ffi::xkb_compose_state_unref;
use super::*;

#[test]
fn xkb_parses_embedded_vkbd_keymap_and_handles_typing_shortcuts_and_capslock() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");

    // Verify `niridesk-wayland`'s embedded virtual keyboard keymap compiles cleanly in libxkbcommon!
    assert!(xkb.load_keymap_from_bytes(MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes()));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );

    // Now load full system US RMLVO keymap to test Shift, CapsLock, Ctrl+U, Backspace, Escape, Return.
    assert!(xkb.load_default_rmlvo());

    // 'a' (evdev 30) -> "a"
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("a".to_string())
    );

    // Toggle CapsLock (evdev 58) -> CapsLock indicator ON, 'a' -> "A"
    assert!(!xkb.is_caps_lock_active());
    xkb.update_key_direction(58, true);
    xkb.update_key_direction(58, false);
    assert!(xkb.is_caps_lock_active());
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("A".to_string())
    );

    // Toggle CapsLock off
    xkb.update_key_direction(58, true);
    xkb.update_key_direction(58, false);
    assert!(!xkb.is_caps_lock_active());

    // Hold Left Ctrl (evdev 29) + 'u' (evdev 22) -> Clear!
    xkb.update_key_direction(29, true);
    assert!(xkb.is_ctrl_active());
    assert_eq!(xkb.translate_key_press(22), KeyPressAction::Clear);
    xkb.update_key_direction(29, false);

    // Escape (evdev 1), Backspace (evdev 14), Return (evdev 28)
    assert_eq!(xkb.translate_key_press(1), KeyPressAction::Clear);
    assert!(xkb.is_backspace_key(14));
    assert!(!xkb.is_backspace_key(30));
    assert_eq!(xkb.translate_key_press(14), KeyPressAction::Backspace);
    assert_eq!(xkb.translate_key_press(28), KeyPressAction::Submit);

    // Hold Left Alt (evdev 56, Mod1) + 'a' -> NoOp (never leak chord chars into password)
    xkb.update_key_direction(56, true);
    assert!(xkb.is_alt_or_super_active());
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(28), KeyPressAction::NoOp);
    xkb.update_key_direction(56, false);

    // Hold Left Super (evdev 125, Mod4) + 'l' (evdev 38) -> NoOp
    xkb.update_key_direction(125, true);
    assert!(xkb.is_alt_or_super_active());
    assert_eq!(xkb.translate_key_press(38), KeyPressAction::NoOp);
    xkb.update_key_direction(125, false);
    assert!(!xkb.is_alt_or_super_active());
}

#[test]
fn xkb_compose_dead_keys_and_missing_table_fallback() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(!xkb.load_compose_from_buffer(b"", "en_US.UTF-8"));

    // Install a deterministic dead-key Compose rule (`<dead_acute> <a> : "á"`).
    assert!(xkb.load_compose_from_buffer(
        b"<dead_acute> <a> : \"\xc3\xa1\" aacute\n",
        "en_US.UTF-8",
    ));
    assert!(xkb.has_compose_state());

    const XKB_KEY_DEAD_ACUTE: u32 = 0xfe51;
    // Dead key alone stays composing (`NoOp`), then 'a' emits `"á"`.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(
        xkb.feed_compose_keysym(u32::from(b'a')),
        Some(KeyPressAction::InsertText("á".to_string()))
    );

    // Unmatched key cancels cleanly and `reset_compose` clears state.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(xkb.feed_compose_keysym(u32::from(b'z')), Some(KeyPressAction::NoOp));

    // Simulate missing compose state gracefully falling back to plain XKB translation.
    if let Some(cs) = xkb.compose_state.take() {
        // SAFETY: `cs` was taken from `xkb.compose_state` and is unref'd once.
        unsafe { xkb_compose_state_unref(cs.as_ptr()) };
    }
    assert!(!xkb.has_compose_state());
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("a".to_string())
    );
}

#[test]
fn xkb_maps_hardware_media_keys_without_emitting_text() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());
    // Linux evdev codes: KEY_NEXTSONG=163, KEY_PLAYPAUSE=164, KEY_PREVIOUSSONG=165
    assert_eq!(
        xkb.media_key_command(164),
        Some(niridesk_ipc::MediaCommand::PlayPause)
    );
    assert_eq!(
        xkb.media_key_command(163),
        Some(niridesk_ipc::MediaCommand::Next)
    );
    assert_eq!(
        xkb.media_key_command(165),
        Some(niridesk_ipc::MediaCommand::Previous)
    );
    assert_eq!(xkb.media_key_command(30), None);
    // Hardware media keys must remain `NoOp` in password translation.
    assert_eq!(xkb.translate_key_press(164), KeyPressAction::NoOp);
}

#[test]
fn load_keymap_from_fd_rejects_oversized_truncated_fd_without_sigbus() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "niridesk-lock-xkb-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");

    // 16-byte file paired with claimed size=4096 must be rejected before mmap (zero SIGBUS).
    let short_path = dir.join("short.xkb");
    {
        let mut f = File::create(&short_path).unwrap();
        f.write_all(b"0123456789abcdef").unwrap();
    }
    let short_file = File::open(&short_path).unwrap();
    assert!(!xkb.load_keymap_from_fd(short_file.as_fd(), 4096));

    // Valid full keymap file loads cleanly.
    let valid_path = dir.join("valid.xkb");
    fs::write(&valid_path, MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes()).unwrap();
    let valid_file = File::open(&valid_path).unwrap();
    let valid_len = u32::try_from(MINIMAL_US_EVDEV_XKB_KEYMAP.len()).unwrap();
    assert!(xkb.load_keymap_from_fd(valid_file.as_fd(), valid_len));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );

    let _ = fs::remove_dir_all(&dir);
}
