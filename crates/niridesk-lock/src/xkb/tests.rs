//! Unit tests for `XkbKeyboardState`, Compose dead keys, media keys, and `fstat` pre-`mmap` guard.
//!
//! - **Owns**: Offline unit tests for `xkb::{state, compose_and_layout}` covering keymap loading,
//!   modifier chords, Compose state transitions, media keys, Bidi/control/Unicode robustness, and
//!   FD/size validation boundaries.
//! - **Does NOT own**: Live Wayland seat input.
//! - **Hygiene**: Zero `env::set_var`, zero GTK display, zero hardcoded host paths.

use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_wayland::virtual_input::MINIMAL_US_EVDEV_XKB_KEYMAP;

use super::ffi::{xkb_compose_state_unref, xkb_keymap_unref, xkb_state_unref};
use super::state::validate_keymap_fd_size;
use super::*;

type MediaKeyCase = (u32, Option<niridesk_ipc::MediaCommand>);

const XKB_KEY_DEAD_ACUTE: u32 = 0xfe51;
const MAX_KEYMAP_BYTES: u32 = 16 * 1024 * 1024;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Canonical 18 non-control, non-ASCII Unicode whitespace codepoints (U+0085 is excluded because
/// it belongs to the C1 control block `0x80..=0x9F`).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00_u32..=0x1F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out.push('\u{007F}');
    for cp in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temp directory keyed by `PID + AtomicU64` so panics never leak files.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-lock-xkb-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn xkb_test_constants_satisfy_compile_time_invariants() {
    const {
        assert!(MAX_KEYMAP_BYTES == 16 * 1024 * 1024);
        assert!(XKB_KEY_DEAD_ACUTE == 0xfe51);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(NON_CONTROL_NON_ASCII_WS_18.len() == 18);
        assert!(!MINIMAL_US_EVDEV_XKB_KEYMAP.is_empty());
    }
    assert_eq!(all_65_c0_del_c1().len(), 65);
    assert!(
        NON_CONTROL_NON_ASCII_WS_18
            .iter()
            .all(|c| !c.is_ascii() && !c.is_control() && c.is_whitespace())
    );
    assert!(all_65_c0_del_c1().into_iter().all(char::is_control));
    assert!(ALL_17_BIDI.iter().all(|c| !c.is_ascii() && !c.is_control()));
}

#[test]
fn xkb_parses_embedded_vkbd_keymap_and_handles_typing_shortcuts_and_capslock() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");

    assert!(xkb.load_keymap_from_bytes(MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes()));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );

    assert!(xkb.load_default_rmlvo());
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("a".to_string())
    );

    // Toggle CapsLock (evdev 58) on then off.
    assert!(!xkb.is_caps_lock_active());
    xkb.update_key_direction(58, true);
    xkb.update_key_direction(58, false);
    assert!(xkb.is_caps_lock_active());
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("A".to_string())
    );
    xkb.update_key_direction(58, true);
    xkb.update_key_direction(58, false);
    assert!(!xkb.is_caps_lock_active());

    // Ctrl+U (evdev 29 + 22) -> Clear; Ctrl+Shift+U -> Clear; Ctrl+A -> NoOp; Ctrl+Backspace -> Clear.
    xkb.update_key_direction(29, true);
    assert!(xkb.is_ctrl_active());
    assert_eq!(xkb.translate_key_press(22), KeyPressAction::Clear);
    xkb.update_key_direction(42, true); // Left Shift
    assert_eq!(xkb.translate_key_press(22), KeyPressAction::Clear);
    xkb.update_key_direction(42, false);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(14), KeyPressAction::Clear);
    xkb.update_key_direction(29, false);
    assert!(!xkb.is_ctrl_active());

    // Escape (1), Backspace (14), Return (28), KP_Enter (96).
    assert_eq!(xkb.translate_key_press(1), KeyPressAction::Clear);
    assert!(xkb.is_backspace_key(14));
    assert!(!xkb.is_backspace_key(30));
    assert_eq!(xkb.translate_key_press(14), KeyPressAction::Backspace);
    assert_eq!(xkb.translate_key_press(28), KeyPressAction::Submit);
    assert_eq!(xkb.translate_key_press(96), KeyPressAction::Submit);

    // Hold Left Alt (56, Mod1) -> NoOp (never leak chord chars into password).
    xkb.update_key_direction(56, true);
    assert!(xkb.is_alt_or_super_active());
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(28), KeyPressAction::NoOp);
    xkb.update_key_direction(56, false);

    // Hold Left Super (125, Mod4) -> NoOp.
    xkb.update_key_direction(125, true);
    assert!(xkb.is_alt_or_super_active());
    assert_eq!(xkb.translate_key_press(38), KeyPressAction::NoOp);
    xkb.update_key_direction(125, false);
    assert!(!xkb.is_alt_or_super_active());
}

#[test]
fn xkb_update_modifiers_mask_and_extreme_evdev_key_do_not_panic() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());

    // Extreme evdev keycode exercises `saturating_add(8)` without overflow panic.
    xkb.update_key_direction(u32::MAX, true);
    xkb.update_key_direction(u32::MAX, false);
    assert!(!xkb.is_backspace_key(u32::MAX));
    assert_eq!(xkb.media_key_command(u32::MAX), None);
    assert_eq!(xkb.translate_key_press(u32::MAX), KeyPressAction::NoOp);

    // Standard XKB mod bits: Shift=1<<0, Lock=1<<1, Control=1<<2, Mod1=1<<3, Mod4=1<<6.
    xkb.update_modifiers(0, 0, 1 << 1, 0);
    assert!(xkb.is_caps_lock_active());
    xkb.update_modifiers(1 << 2, 0, 0, 0);
    assert!(xkb.is_ctrl_active());
    assert!(!xkb.is_caps_lock_active());
    xkb.update_modifiers(1 << 3, 0, 0, 0);
    assert!(xkb.is_alt_or_super_active());
    xkb.update_modifiers(0, 0, 0, 0);
    assert!(!xkb.is_ctrl_active());
    assert!(!xkb.is_alt_or_super_active());

    // Shift pressed via modifier mask uppercases 'a'.
    xkb.update_modifiers(1 << 0, 0, 0, 0);
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("A".to_string())
    );
    xkb.update_modifiers(0, 0, 0, 0);
}

#[test]
fn xkb_load_keymap_from_bytes_rejects_malformed_and_preserves_previous_keymap() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_keymap_from_bytes(MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes()));

    // Empty, leading-NUL, garbage, Bidi, C0/DEL/C1, and Unicode whitespace slices must fail
    // without clobbering the currently installed keymap.
    assert!(!xkb.load_keymap_from_bytes(b""));
    assert!(!xkb.load_keymap_from_bytes(b"\0xkb_keymap {}"));
    assert!(!xkb.load_keymap_from_bytes(b"not a valid xkb keymap"));
    for ch in ALL_17_BIDI {
        let s = ch.to_string();
        assert!(!xkb.load_keymap_from_bytes(s.as_bytes()));
    }
    for ch in all_65_c0_del_c1() {
        let s = ch.to_string();
        assert!(!xkb.load_keymap_from_bytes(s.as_bytes()));
    }
    for ch in NON_CONTROL_NON_ASCII_WS_18 {
        let s = ch.to_string();
        assert!(!xkb.load_keymap_from_bytes(s.as_bytes()));
    }

    // Previously valid keymap remains active.
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );

    // Valid keymap followed by trailing NUL bytes compiles cleanly.
    let mut with_nul = MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes().to_vec();
    with_nul.extend_from_slice(b"\0garbage-after-nul");
    assert!(xkb.load_keymap_from_bytes(&with_nul));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );
}

#[test]
fn xkb_compose_dead_keys_cancel_reset_and_missing_table_fallback() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());
    assert!(!xkb.load_compose_from_buffer(b"", "en_US.UTF-8"));
    assert!(!xkb.load_compose_from_buffer(b"<dead_acute> <a> : \"a\"\n", "en_US\0.UTF-8"));
    // NOTE: `libxkbcommon` logs an error and skips malformed lines while still returning an
    // empty table, so `load_compose_from_buffer` returns `true` for non-empty garbage input.
    assert!(xkb.load_compose_from_buffer(b"<<<INVALID COMPOSE>>>\n", "en_US.UTF-8"));

    // Install deterministic dead-key Compose rule (`<dead_acute> <a> : "á"`).
    assert!(xkb.load_compose_from_buffer(
        b"<dead_acute> <a> : \"\xc3\xa1\" aacute\n",
        "en_US.UTF-8",
    ));
    assert!(xkb.has_compose_state());

    // Dead key alone stays composing (`NoOp`), then 'a' emits `"á"`.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(
        xkb.feed_compose_keysym(u32::from(b'a')),
        Some(KeyPressAction::InsertText("á".to_string()))
    );

    // Unmatched key cancels cleanly.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(xkb.feed_compose_keysym(u32::from(b'z')), Some(KeyPressAction::NoOp));

    // Backspace while composing cancels pending dead key and returns NoOp.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(xkb.translate_key_press(14), KeyPressAction::NoOp);
    // Subsequent 'a' emits plain "a" instead of "á".
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("a".to_string())
    );

    // Explicit `reset_compose` clears composing state.
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    xkb.reset_compose();
    assert_eq!(
        xkb.translate_key_press(30),
        KeyPressAction::InsertText("a".to_string())
    );

    // Missing compose state falls back cleanly to plain XKB translation.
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
fn xkb_compose_rejects_control_output_and_preserves_single_layout_none() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());
    // Single US layout returns `None` from `active_layout_short_name`.
    assert_eq!(xkb.active_layout_short_name(), None);

    // `feed_compose_keysym` filters controls, canonical 17 Bidi/invisible format chars, and
    // non-ASCII whitespace (e.g. U+0007 BEL -> NoOp).
    assert!(xkb.load_compose_from_buffer(
        b"<dead_acute> <x> : \"\x07\" U0007\n",
        "en_US.UTF-8",
    ));
    assert_eq!(
        xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
        Some(KeyPressAction::NoOp)
    );
    assert_eq!(
        xkb.feed_compose_keysym(u32::from(b'x')),
        Some(KeyPressAction::NoOp)
    );
    for ch in ALL_17_BIDI
        .into_iter()
        .chain(NON_CONTROL_NON_ASCII_WS_18)
    {
        let rule = format!("<dead_acute> <y> : \"{ch}\"\n");
        assert!(xkb.load_compose_from_buffer(rule.as_bytes(), "en_US.UTF-8"));
        assert_eq!(
            xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE),
            Some(KeyPressAction::NoOp)
        );
        assert_eq!(
            xkb.feed_compose_keysym(u32::from(b'y')),
            Some(KeyPressAction::NoOp),
            "expected filtered compose output for U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn xkb_maps_hardware_media_keys_without_emitting_text() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());
    // Linux evdev codes: KEY_NEXTSONG=163, KEY_PLAYPAUSE=164, KEY_PREVIOUSSONG=165.
    let cases: &[MediaKeyCase] = &[
        (164, Some(niridesk_ipc::MediaCommand::PlayPause)),
        (163, Some(niridesk_ipc::MediaCommand::Next)),
        (165, Some(niridesk_ipc::MediaCommand::Previous)),
        (30, None),
        (0, None),
        (u32::MAX, None),
    ];
    for &(evdev, expected) in cases {
        assert_eq!(xkb.media_key_command(evdev), expected, "evdev={evdev}");
    }
    assert_eq!(xkb.translate_key_press(164), KeyPressAction::NoOp);
}

#[test]
fn xkb_methods_degrade_safely_when_keymap_and_state_are_absent() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    if let Some(st) = xkb.state.take() {
        // SAFETY: `st` was owned by `xkb` and is unref'd once.
        unsafe { xkb_state_unref(st.as_ptr()) };
    }
    if let Some(km) = xkb.keymap.take() {
        // SAFETY: `km` was owned by `xkb` and is unref'd once.
        unsafe { xkb_keymap_unref(km.as_ptr()) };
    }
    xkb.update_modifiers(0xFF, 0xFF, 0xFF, 0);
    xkb.update_key_direction(30, true);
    assert!(!xkb.is_caps_lock_active());
    assert!(!xkb.is_ctrl_active());
    assert!(!xkb.is_alt_or_super_active());
    assert!(!xkb.is_backspace_key(14));
    assert_eq!(xkb.media_key_command(164), None);
    assert_eq!(xkb.active_layout_short_name(), None);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
}

#[test]
fn load_keymap_from_fd_rejects_zero_oversized_non_regular_and_truncated_fds() {
    let dir = TempDir::new("fd-guard");
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");

    // 16-byte file paired with claimed size=4096 must be rejected before mmap (zero SIGBUS).
    let short_path = dir.path().join("short.xkb");
    {
        let mut f = File::create(&short_path).expect("create short.xkb");
        f.write_all(b"0123456789abcdef").expect("write short.xkb");
    }
    let short_file = File::open(&short_path).expect("open short.xkb");
    assert_eq!(validate_keymap_fd_size(short_file.as_fd(), 0), None);
    assert_eq!(
        validate_keymap_fd_size(short_file.as_fd(), MAX_KEYMAP_BYTES),
        None
    );
    assert_eq!(
        validate_keymap_fd_size(short_file.as_fd(), MAX_KEYMAP_BYTES + 1),
        None
    );
    assert_eq!(validate_keymap_fd_size(short_file.as_fd(), u32::MAX), None);
    assert_eq!(validate_keymap_fd_size(short_file.as_fd(), 4096), None);
    assert_eq!(validate_keymap_fd_size(short_file.as_fd(), 16), Some(16));
    assert_eq!(validate_keymap_fd_size(short_file.as_fd(), 8), Some(8));
    assert!(!xkb.load_keymap_from_fd(short_file.as_fd(), 4096));
    assert!(!xkb.load_keymap_from_fd(short_file.as_fd(), 0));
    assert!(!xkb.load_keymap_from_fd(short_file.as_fd(), MAX_KEYMAP_BYTES + 1));

    // Empty 0-byte regular file must be rejected even for claimed size=1.
    let empty_path = dir.path().join("empty.xkb");
    File::create(&empty_path).expect("create empty.xkb");
    let empty_file = File::open(&empty_path).expect("open empty.xkb");
    assert_eq!(validate_keymap_fd_size(empty_file.as_fd(), 1), None);
    assert!(!xkb.load_keymap_from_fd(empty_file.as_fd(), 1));

    // Directory FD (non-regular file) must be rejected.
    let dir_file = File::open(dir.path()).expect("open temp dir fd");
    assert_eq!(validate_keymap_fd_size(dir_file.as_fd(), 16), None);
    assert!(!xkb.load_keymap_from_fd(dir_file.as_fd(), 16));

    // Valid full keymap file loads cleanly.
    let valid_path = dir.path().join("valid.xkb");
    fs::write(&valid_path, MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes()).expect("write valid.xkb");
    let valid_file = File::open(&valid_path).expect("open valid.xkb");
    let valid_len = u32::try_from(MINIMAL_US_EVDEV_XKB_KEYMAP.len()).expect("keymap fits u32");
    assert!(xkb.load_keymap_from_fd(valid_file.as_fd(), valid_len));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );

    // Valid-sized file with garbage contents must fail and preserve previous valid keymap.
    assert!(!xkb.load_keymap_from_fd(short_file.as_fd(), 16));
    assert_eq!(
        xkb.translate_key_press(47),
        KeyPressAction::InsertText("v".to_string())
    );
}

#[test]
fn xkb_compose_unicode_bidi_controls_and_modifier_boundaries() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    assert!(xkb.load_default_rmlvo());

    // Verify all 65 C0/DEL/C1 controls, 17 Bidi chars, and 18 non-control non-ASCII WS chars
    // never panic when passed through `load_compose_from_buffer` locale or body.
    for ch in all_65_c0_del_c1() {
        let s = ch.to_string();
        if ch == '\0' {
            assert!(!xkb.load_compose_from_buffer(b"<dead_acute> <a> : \"a\"\n", &s));
        } else {
            let _ = xkb.load_compose_from_buffer(s.as_bytes(), "C");
        }
    }
    for ch in ALL_17_BIDI {
        let s = ch.to_string();
        let _ = xkb.load_compose_from_buffer(s.as_bytes(), &s);
    }
    for ch in NON_CONTROL_NON_ASCII_WS_18 {
        let s = ch.to_string();
        let _ = xkb.load_compose_from_buffer(s.as_bytes(), &s);
    }

    // Install deterministic rules for control vs. non-control Bidi / Unicode WS Compose output.
    // `compose_and_layout::feed_compose_keysym` filters controls (all 65 C0/DEL/C1 including
    // U+0085 NEL), all 17 canonical Bidi/format chars, and all non-ASCII whitespace.
    let rules = b"<dead_acute> <c> : \"\xc2\x85\" U0085\n\
                  <dead_acute> <b> : \"\xe2\x80\x8b\" U200B\n\
                  <dead_acute> <w> : \"\xc2\xa0\" nobreakspace\n\
                  <dead_acute> <a> : \"\xc3\xa1\" aacute\n";
    assert!(xkb.load_compose_from_buffer(rules, "en_US.UTF-8"));

    // C1 control U+0085 (NEL), Bidi U+200B (ZWSP), and non-ASCII WS U+00A0 (NBSP) -> NoOp.
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.feed_compose_keysym(u32::from(b'c')), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.feed_compose_keysym(u32::from(b'b')), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.feed_compose_keysym(u32::from(b'w')), Some(KeyPressAction::NoOp));

    // Ctrl+Backspace while composing resets compose and returns Clear.
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    xkb.update_key_direction(29, true); // Left Ctrl
    assert_eq!(xkb.translate_key_press(14), KeyPressAction::Clear);
    xkb.update_key_direction(29, false);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    // Return and Escape while composing reset compose and emit Submit / Clear.
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.translate_key_press(28), KeyPressAction::Submit);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    assert_eq!(xkb.translate_key_press(1), KeyPressAction::Clear);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    // Holding Alt/Super or Ctrl with a non-U/non-Backspace key resets compose before returning
    // `NoOp`, so a pending dead key never leaks into the next key press.
    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    xkb.update_key_direction(56, true); // Left Alt
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
    xkb.update_key_direction(56, false);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    xkb.update_key_direction(125, true); // Left Super
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp);
    xkb.update_key_direction(125, false);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    assert_eq!(xkb.feed_compose_keysym(XKB_KEY_DEAD_ACUTE), Some(KeyPressAction::NoOp));
    xkb.update_key_direction(29, true); // Left Ctrl
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::NoOp); // Ctrl+A
    xkb.update_key_direction(29, false);
    assert_eq!(xkb.translate_key_press(30), KeyPressAction::InsertText("a".to_string()));

    // `saturating_add(8)` boundary values do not panic.
    for extreme in [0_u32, u32::MAX - 8, u32::MAX - 7, u32::MAX] {
        xkb.update_key_direction(extreme, true);
        xkb.update_key_direction(extreme, false);
        assert_eq!(xkb.media_key_command(extreme), None);
        assert!(!xkb.is_backspace_key(extreme));
    }
}

#[test]
fn xkb_direct_utf8_path_filters_bidi_and_non_ascii_whitespace() {
    let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");
    if let Some(cs) = xkb.compose_state.take() {
        // SAFETY: `cs` was taken from `xkb.compose_state` and is unref'd once.
        unsafe { xkb_compose_state_unref(cs.as_ptr()) };
    }
    let keymap = "\
xkb_keymap {
  xkb_keycodes \"t\" { minimum=8; maximum=16; <K1>=9; <K2>=10; <K3>=11; <K4>=12; <K5>=13; };
  xkb_types \"t\" { type \"ONE_LEVEL\" { modifiers=none; map[None]=Level1; level_name[Level1]=\"B\"; }; };
  xkb_compatibility \"t\" { interpret Any+AnyOf(all) { action=NoAction(); }; };
  xkb_symbols \"t\" {
    key <K1> { [ U200B ] };
    key <K2> { [ U202E ] };
    key <K3> { [ nobreakspace ] };
    key <K4> { [ space ] };
    key <K5> { [ a ] };
  };
};";
    assert!(xkb.load_keymap_from_bytes(keymap.as_bytes()));
    assert_eq!(xkb.translate_key_press(1), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(2), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(3), KeyPressAction::NoOp);
    assert_eq!(xkb.translate_key_press(4), KeyPressAction::InsertText(" ".into()));
    assert_eq!(xkb.translate_key_press(5), KeyPressAction::InsertText("a".into()));
}
