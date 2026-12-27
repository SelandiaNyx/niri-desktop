//! Linux `evdev` constants, minimal XKB v1 US QWERTY keymap, complete GDK-to-evdev mapping,
//! and immutably sealed `memfd_create` keymap allocation for `zwp_virtual_keyboard_v1`.
//!
//! - **What this file owns**: `EVDEV_KEY_*`, `MINIMAL_XKB_KEYMAP`, `gdk_keyval_to_evdev`,
//!   and `create_keymap_memfd`.
//! - **Explicitly does NOT touch**: Wayland registry/dispatch (`driver.rs`) or nested-output
//!   authorization checks (`safety_gate.rs`).

use std::ffi::CString;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

// Kernel-verified Linux `evdev` hardware keycodes (`<linux/input-event-codes.h>`).
pub const EVDEV_KEY_ESC: u32 = 1;
pub const EVDEV_KEY_BACKSPACE: u32 = 14;
pub const EVDEV_KEY_TAB: u32 = 15;
pub const EVDEV_KEY_T: u32 = 20;
pub const EVDEV_KEY_LEFTBRACE: u32 = 26;
pub const EVDEV_KEY_RIGHTBRACE: u32 = 27;
pub const EVDEV_KEY_ENTER: u32 = 28;
pub const EVDEV_KEY_A: u32 = 30;
pub const EVDEV_KEY_D: u32 = 32;
pub const EVDEV_KEY_H: u32 = 35;
pub const EVDEV_KEY_J: u32 = 36;
pub const EVDEV_KEY_K: u32 = 37;
pub const EVDEV_KEY_L: u32 = 38;
pub const EVDEV_KEY_X: u32 = 45;
pub const EVDEV_KEY_C: u32 = 46;
pub const EVDEV_KEY_V: u32 = 47;
pub const EVDEV_KEY_N: u32 = 49;
pub const EVDEV_KEY_SPACE: u32 = 57;
pub const EVDEV_KEY_HOME: u32 = 102;
pub const EVDEV_KEY_UP: u32 = 103;
pub const EVDEV_KEY_PAGEUP: u32 = 104;
pub const EVDEV_KEY_LEFT: u32 = 105;
pub const EVDEV_KEY_RIGHT: u32 = 106;
pub const EVDEV_KEY_END: u32 = 107;
pub const EVDEV_KEY_DOWN: u32 = 108;
pub const EVDEV_KEY_PAGEDOWN: u32 = 109;
pub const EVDEV_KEY_DELETE: u32 = 111;

/// Complete XKB v1 US QWERTY keymap (`xkb_keycode = evdev + 8`) covering all ASCII letters,
/// digits, brackets, modifiers, Escape, Return, Tab, BackSpace, Delete, Space, and navigation keys.
pub const MINIMAL_XKB_KEYMAP: &str = r#"xkb_keymap {
xkb_keycodes "minimal" {
    minimum = 8;
    maximum = 255;
    <ESC>  = 9;
    <AE01> = 10;
    <AE02> = 11;
    <AE03> = 12;
    <AE04> = 13;
    <AE05> = 14;
    <AE06> = 15;
    <AE07> = 16;
    <AE08> = 17;
    <AE09> = 18;
    <AE10> = 19;
    <BKSP> = 22;
    <TAB>  = 23;
    <AD01> = 24;
    <AD02> = 25;
    <AD03> = 26;
    <AD04> = 27;
    <AD05> = 28;
    <AD06> = 29;
    <AD07> = 30;
    <AD08> = 31;
    <AD09> = 32;
    <AD10> = 33;
    <AD11> = 34;
    <AD12> = 35;
    <RTRN> = 36;
    <LCTL> = 37;
    <AC01> = 38;
    <AC02> = 39;
    <AC03> = 40;
    <AC04> = 41;
    <AC05> = 42;
    <AC06> = 43;
    <AC07> = 44;
    <AC08> = 45;
    <AC09> = 46;
    <LFSH> = 50;
    <AB01> = 52;
    <AB02> = 53;
    <AB03> = 54;
    <AB04> = 55;
    <AB05> = 56;
    <AB06> = 57;
    <AB07> = 58;
    <LALT> = 64;
    <SPCE> = 65;
    <HOME> = 110;
    <UP>   = 111;
    <PGUP> = 112;
    <LEFT> = 113;
    <RGHT> = 114;
    <END>  = 115;
    <DOWN> = 116;
    <PGDN> = 117;
    <DELE> = 119;
};
xkb_types "minimal" {
    virtual_modifiers NumLock;
    type "ONE_LEVEL" {
        modifiers= none;
        level_name[Level1]= "Any";
    };
    type "TWO_LEVEL" {
        modifiers= Shift;
        map[Shift]= Level2;
        level_name[Level1]= "Base";
        level_name[Level2]= "Shift";
    };
};
xkb_compatibility "minimal" {
    interpret Any+AnyOf(all) {
        action= SetMods(modifiers=modMapMods,clearLocks);
    };
};
xkb_symbols "minimal" {
    key <ESC>  { [ Escape ] };
    key <AE01> { [ 1, exclam ] };
    key <AE02> { [ 2, at ] };
    key <AE03> { [ 3, numbersign ] };
    key <AE04> { [ 4, dollar ] };
    key <AE05> { [ 5, percent ] };
    key <AE06> { [ 6, asciicircum ] };
    key <AE07> { [ 7, ampersand ] };
    key <AE08> { [ 8, asterisk ] };
    key <AE09> { [ 9, parenleft ] };
    key <AE10> { [ 0, parenright ] };
    key <BKSP> { [ BackSpace ] };
    key <TAB>  { [ Tab ] };
    key <AD01> { [ q, Q ] };
    key <AD02> { [ w, W ] };
    key <AD03> { [ e, E ] };
    key <AD04> { [ r, R ] };
    key <AD05> { [ t, T ] };
    key <AD06> { [ y, Y ] };
    key <AD07> { [ u, U ] };
    key <AD08> { [ i, I ] };
    key <AD09> { [ o, O ] };
    key <AD10> { [ p, P ] };
    key <AD11> { [ bracketleft, braceleft ] };
    key <AD12> { [ bracketright, braceright ] };
    key <RTRN> { [ Return ] };
    key <AC01> { [ a, A ] };
    key <AC02> { [ s, S ] };
    key <AC03> { [ d, D ] };
    key <AC04> { [ f, F ] };
    key <AC05> { [ g, G ] };
    key <AC06> { [ h, H ] };
    key <AC07> { [ j, J ] };
    key <AC08> { [ k, K ] };
    key <AC09> { [ l, L ] };
    key <AB01> { [ z, Z ] };
    key <AB02> { [ x, X ] };
    key <AB03> { [ c, C ] };
    key <AB04> { [ v, V ] };
    key <AB05> { [ b, B ] };
    key <AB06> { [ n, N ] };
    key <AB07> { [ m, M ] };
    key <SPCE> { [ space ] };
    key <LFSH> { [ Shift_L ] };
    key <LCTL> { [ Control_L ] };
    key <LALT> { [ Alt_L ] };
    key <HOME> { [ Home ] };
    key <UP>   { [ Up ] };
    key <PGUP> { [ Prior ] };
    key <LEFT> { [ Left ] };
    key <RGHT> { [ Right ] };
    key <END>  { [ End ] };
    key <DOWN> { [ Down ] };
    key <PGDN> { [ Next ] };
    key <DELE> { [ Delete ] };
    modifier_map Shift   { <LFSH> };
    modifier_map Control { <LCTL> };
    modifier_map Mod1    { <LALT> };
};
};
"#;

/// Map every X11/GDK keyval covered by [`MINIMAL_XKB_KEYMAP`] to its Linux `evdev` keycode.
///
/// `ISO_Left_Tab` (`0xfe20`, emitted for `Shift+Tab`) shares the physical Tab keycode
/// (`EVDEV_KEY_TAB`). Non-QWERTY / CJK Unicode keyvals (for example `'夜'` `0x591c` or `'序'`
/// `0x5e8f`) are intentionally left unmapped and fall back to [`EVDEV_KEY_A`] because
/// [`MINIMAL_XKB_KEYMAP`] only covers a minimal US QWERTY XKB v1 layout.
pub const fn gdk_keyval_to_evdev(keyval: u32) -> u32 {
    match keyval {
        0xff1b => EVDEV_KEY_ESC,
        0xff08 => EVDEV_KEY_BACKSPACE,
        0xff09 | 0xfe20 => EVDEV_KEY_TAB,
        0xff0d => EVDEV_KEY_ENTER,
        0x0020 => EVDEV_KEY_SPACE,
        0xff50 => EVDEV_KEY_HOME,
        0xff51 => EVDEV_KEY_LEFT,
        0xff52 => EVDEV_KEY_UP,
        0xff53 => EVDEV_KEY_RIGHT,
        0xff54 => EVDEV_KEY_DOWN,
        0xff55 => EVDEV_KEY_PAGEUP,
        0xff56 => EVDEV_KEY_PAGEDOWN,
        0xff57 => EVDEV_KEY_END,
        0xffff => EVDEV_KEY_DELETE,
        // Digits 1..=9, 0 (`KEY_1 = 2` .. `KEY_0 = 11`)
        0x0031..=0x0039 => (keyval - 0x0031) + 2,
        0x0030 => 11,
        // Brackets
        0x005b | 0x007b => EVDEV_KEY_LEFTBRACE,
        0x005d | 0x007d => EVDEV_KEY_RIGHTBRACE,
        // Full US QWERTY alphabet (`<linux/input-event-codes.h>`)
        0x0071 | 0x0051 => 16,          // q / Q
        0x0077 | 0x0057 => 17,          // w / W
        0x0065 | 0x0045 => 18,          // e / E
        0x0072 | 0x0052 => 19,          // r / R
        0x0074 | 0x0054 => EVDEV_KEY_T, // t / T
        0x0079 | 0x0059 => 21,          // y / Y
        0x0075 | 0x0055 => 22,          // u / U
        0x0069 | 0x0049 => 23,          // i / I
        0x006f | 0x004f => 24,          // o / O
        0x0070 | 0x0050 => 25,          // p / P
        0x0061 | 0x0041 => EVDEV_KEY_A, // a / A
        0x0073 | 0x0053 => 31,          // s / S
        0x0064 | 0x0044 => EVDEV_KEY_D, // d / D
        0x0066 | 0x0046 => 33,          // f / F
        0x0067 | 0x0047 => 34,          // g / G
        0x0068 | 0x0048 => EVDEV_KEY_H, // h / H
        0x006a | 0x004a => EVDEV_KEY_J, // j / J
        0x006b | 0x004b => EVDEV_KEY_K, // k / K
        0x006c | 0x004c => EVDEV_KEY_L, // l / L
        0x007a | 0x005a => 44,          // z / Z
        0x0078 | 0x0058 => EVDEV_KEY_X, // x / X
        0x0063 | 0x0043 => EVDEV_KEY_C, // c / C
        0x0076 | 0x0056 => EVDEV_KEY_V, // v / V
        0x0062 | 0x0042 => 48,          // b / B
        0x006e | 0x004e => EVDEV_KEY_N, // n / N
        0x006d | 0x004d => 50,          // m / M
        _ => EVDEV_KEY_A,
    }
}

pub(super) fn create_keymap_memfd() -> Result<(OwnedFd, u32), String> {
    let name = CString::new("niridesk-monkey-xkb").map_err(|e| e.to_string())?;
    // SAFETY: `name` is a valid NUL-terminated C string that outlives the call;
    // `MFD_CLOEXEC | MFD_ALLOW_SEALING` prevents FD leaks and enables immutable sealing.
    let raw_fd = unsafe {
        libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
    };
    if raw_fd < 0 {
        return Err(format!(
            "memfd_create failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `raw_fd >= 0` was just returned by `memfd_create` and is owned exclusively here.
    let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = std::fs::File::from(owned);
    let mut payload = Vec::with_capacity(MINIMAL_XKB_KEYMAP.len() + 1);
    payload.extend_from_slice(MINIMAL_XKB_KEYMAP.as_bytes());
    payload.push(0); // XKB v1 Wayland keymaps include trailing NUL byte in size.
    file.write_all(&payload)
        .map_err(|e| format!("write keymap memfd failed: {e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("rewind keymap memfd failed: {e}"))?;
    let owned_fd = OwnedFd::from(file);
    let seals =
        libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;
    // SAFETY: `owned_fd` is a live memfd created with `MFD_ALLOW_SEALING` and owned exclusively
    // here; `F_ADD_SEALS` expects a single `c_int` seal bitmask argument.
    let seal_rc = unsafe { libc::fcntl(owned_fd.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    if seal_rc < 0 {
        return Err(format!(
            "fcntl(F_ADD_SEALS) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let size = u32::try_from(payload.len()).map_err(|e| e.to_string())?;
    Ok((owned_fd, size))
}
