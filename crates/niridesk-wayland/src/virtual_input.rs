//! Native Wayland virtual keyboard (`zwp_virtual_keyboard_manager_v1`) and virtual pointer
//! (`zwlr_virtual_pointer_manager_v1`) engines for terminal-aware auto-paste (`Ctrl+Shift+V` vs
//! `Ctrl+V`) and Wave 3 automated Monkey Testing.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};

use crate::misc::zwp_virtual_keyboard_v1::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use crate::wlr::zwlr_virtual_pointer_v1::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// Wayland `wl_keyboard::keymap_format::xkb_v1` constant (`1`).
pub const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;

/// Wayland `wl_keyboard::key_state` values.
pub const WL_KEY_RELEASED: u32 = 0;
pub const WL_KEY_PRESSED: u32 = 1;

/// Linux `input-event-codes.h` evdev keycodes (passed raw without `+8` offset on Wayland!).
pub mod evdev_keys {
    pub const KEY_ESC: u32 = 1;
    pub const KEY_1: u32 = 2;
    pub const KEY_2: u32 = 3;
    pub const KEY_3: u32 = 4;
    pub const KEY_4: u32 = 5;
    pub const KEY_5: u32 = 6;
    pub const KEY_6: u32 = 7;
    pub const KEY_7: u32 = 8;
    pub const KEY_8: u32 = 9;
    pub const KEY_9: u32 = 10;
    pub const KEY_0: u32 = 11;
    pub const KEY_MINUS: u32 = 12;
    pub const KEY_EQUAL: u32 = 13;
    pub const KEY_BACKSPACE: u32 = 14;
    pub const KEY_TAB: u32 = 15;
    pub const KEY_Q: u32 = 16;
    pub const KEY_W: u32 = 17;
    pub const KEY_E: u32 = 18;
    pub const KEY_R: u32 = 19;
    pub const KEY_T: u32 = 20;
    pub const KEY_Y: u32 = 21;
    pub const KEY_U: u32 = 22;
    pub const KEY_I: u32 = 23;
    pub const KEY_O: u32 = 24;
    pub const KEY_P: u32 = 25;
    pub const KEY_LEFTBRACE: u32 = 26;
    pub const KEY_RIGHTBRACE: u32 = 27;
    pub const KEY_ENTER: u32 = 28;
    pub const KEY_LEFTCTRL: u32 = 29;
    pub const KEY_A: u32 = 30;
    pub const KEY_S: u32 = 31;
    pub const KEY_D: u32 = 32;
    pub const KEY_F: u32 = 33;
    pub const KEY_G: u32 = 34;
    pub const KEY_H: u32 = 35;
    pub const KEY_J: u32 = 36;
    pub const KEY_K: u32 = 37;
    pub const KEY_L: u32 = 38;
    pub const KEY_SEMICOLON: u32 = 39;
    pub const KEY_APOSTROPHE: u32 = 40;
    pub const KEY_GRAVE: u32 = 41;
    pub const KEY_LEFTSHIFT: u32 = 42;
    pub const KEY_BACKSLASH: u32 = 43;
    pub const KEY_Z: u32 = 44;
    pub const KEY_X: u32 = 45;
    pub const KEY_C: u32 = 46;
    pub const KEY_V: u32 = 47;
    pub const KEY_B: u32 = 48;
    pub const KEY_N: u32 = 49;
    pub const KEY_M: u32 = 50;
    pub const KEY_COMMA: u32 = 51;
    pub const KEY_DOT: u32 = 52;
    pub const KEY_SLASH: u32 = 53;
    pub const KEY_RIGHTSHIFT: u32 = 54;
    pub const KEY_LEFTALT: u32 = 56;
    pub const KEY_SPACE: u32 = 57;
    pub const KEY_CAPSLOCK: u32 = 58;
    pub const KEY_F1: u32 = 59;
    pub const KEY_F2: u32 = 60;
    pub const KEY_F3: u32 = 61;
    pub const KEY_F4: u32 = 62;
    pub const KEY_F5: u32 = 63;
    pub const KEY_F6: u32 = 64;
    pub const KEY_F7: u32 = 65;
    pub const KEY_F8: u32 = 66;
    pub const KEY_F9: u32 = 67;
    pub const KEY_F10: u32 = 68;
    pub const KEY_F11: u32 = 87;
    pub const KEY_F12: u32 = 88;
    pub const KEY_RIGHTCTRL: u32 = 97;
    pub const KEY_RIGHTALT: u32 = 100;
    pub const KEY_HOME: u32 = 102;
    pub const KEY_UP: u32 = 103;
    pub const KEY_PAGEUP: u32 = 104;
    pub const KEY_LEFT: u32 = 105;
    pub const KEY_RIGHT: u32 = 106;
    pub const KEY_END: u32 = 107;
    pub const KEY_DOWN: u32 = 108;
    pub const KEY_PAGEDOWN: u32 = 109;
    pub const KEY_INSERT: u32 = 110;
    pub const KEY_DELETE: u32 = 111;
    pub const KEY_LEFTMETA: u32 = 125;
    pub const KEY_RIGHTMETA: u32 = 126;
}

/// Linux `input-event-codes.h` pointer button codes.
pub mod evdev_buttons {
    pub const BTN_LEFT: u32 = 0x110;
    pub const BTN_RIGHT: u32 = 0x111;
    pub const BTN_MIDDLE: u32 = 0x112;
}

/// XKB real modifier bitmasks matching [`MINIMAL_US_EVDEV_XKB_KEYMAP`].
pub mod xkb_mods {
    pub const SHIFT: u32 = 1 << 0;
    pub const LOCK: u32 = 1 << 1;
    pub const CTRL: u32 = 1 << 2;
    pub const MOD1_ALT: u32 = 1 << 3;
    pub const MOD4_SUPER: u32 = 1 << 6;
}

/// Canonical terminal emulator `app_id`s requiring `Ctrl+Shift+V` instead of `Ctrl+V`.
pub const TERMINAL_APP_IDS: &[&str] = &[
    "Alacritty",
    "kitty",
    "foot",
    "footclient",
    "com.mitchellh.ghostty",
    "org.wezfurlong.wezterm",
    "wezterm",
    "ghostty",
    "org.codeberg.dnkl.foot",
    "org.gnome.Console",
    "org.gnome.Ptyxis",
    "xterm",
    "urxvt",
    "rxvt",
    "konsole",
    "org.kde.konsole",
    "xfce4-terminal",
    "gnome-terminal",
    "org.gnome.Terminal",
    "tilix",
    "com.gexperts.Tilix",
    "rio",
    "contour",
    "org.contourterminal.Contour",
    "st",
    "st-256color",
];

/// Self-contained US evdev `xkb_v1` keymap uploaded via sealed `memfd_create` to
/// `zwp_virtual_keyboard_v1` with zero reliance on external `wtype` or `/usr/share/X11/xkb`
/// subprocesses. Covers full US alphanumeric keys, punctuation, editing/navigation keys, F1-F12,
/// and left/right modifiers for reliable Wayland paste-chord and automated QA input injection.
pub const MINIMAL_US_EVDEV_XKB_KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "niridesk_evdev" {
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
        <AE11> = 20;
        <AE12> = 21;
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
        <AC10> = 47;
        <AC11> = 48;
        <TLDE> = 49;
        <LFSH> = 50;
        <BKSL> = 51;
        <AB01> = 52;
        <AB02> = 53;
        <AB03> = 54;
        <AB04> = 55;
        <AB05> = 56;
        <AB06> = 57;
        <AB07> = 58;
        <AB08> = 59;
        <AB09> = 60;
        <AB10> = 61;
        <RTSH> = 62;
        <LALT> = 64;
        <SPCE> = 65;
        <CAPS> = 66;
        <FK01> = 67;
        <FK02> = 68;
        <FK03> = 69;
        <FK04> = 70;
        <FK05> = 71;
        <FK06> = 72;
        <FK07> = 73;
        <FK08> = 74;
        <FK09> = 75;
        <FK10> = 76;
        <FK11> = 95;
        <FK12> = 96;
        <RCTL> = 105;
        <RALT> = 108;
        <HOME> = 110;
        <UP>   = 111;
        <PGUP> = 112;
        <LEFT> = 113;
        <RGHT> = 114;
        <END>  = 115;
        <DOWN> = 116;
        <PGDN> = 117;
        <INS>  = 118;
        <DELE> = 119;
        <LWIN> = 133;
        <RWIN> = 134;
    };
    xkb_types "minimal" {
        virtual_modifiers Alt, Super;
        type "ONE_LEVEL" {
            modifiers = none;
            level_name[Level1] = "Any";
        };
        type "TWO_LEVEL" {
            modifiers = Shift;
            map[Shift] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Shift";
        };
        type "ALPHABETIC" {
            modifiers = Shift+Lock;
            map[Shift] = Level2;
            map[Lock] = Level2;
            level_name[Level1] = "Base";
            level_name[Level2] = "Caps";
        };
    };
    xkb_compatibility "minimal" {
        virtual_modifiers Alt, Super;
        interpret Shift_L {
            action = SetMods(modifiers=Shift);
        };
        interpret Shift_R {
            action = SetMods(modifiers=Shift);
        };
        interpret Control_L {
            action = SetMods(modifiers=Control);
        };
        interpret Control_R {
            action = SetMods(modifiers=Control);
        };
        interpret Alt_L {
            action = SetMods(modifiers=Mod1);
        };
        interpret Alt_R {
            action = SetMods(modifiers=Mod1);
        };
        interpret Super_L {
            action = SetMods(modifiers=Mod4);
        };
        interpret Super_R {
            action = SetMods(modifiers=Mod4);
        };
        interpret Caps_Lock {
            action = LockMods(modifiers=Lock);
        };
        interpret Any + AnyOf(all) {
            action = SetMods(modifiers=modMapMods);
        };
    };
    xkb_symbols "us" {
        name[group1] = "English (US)";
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
        key <AE11> { [ minus, underscore ] };
        key <AE12> { [ equal, plus ] };
        key <BKSP> { [ BackSpace ] };
        key <TAB>  { [ Tab, ISO_Left_Tab ] };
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
        key <AC10> { [ semicolon, colon ] };
        key <AC11> { [ apostrophe, quotedbl ] };
        key <TLDE> { [ grave, asciitilde ] };
        key <BKSL> { [ backslash, bar ] };
        key <AB01> { [ z, Z ] };
        key <AB02> { [ x, X ] };
        key <AB03> { [ c, C ] };
        key <AB04> { [ v, V ] };
        key <AB05> { [ b, B ] };
        key <AB06> { [ n, N ] };
        key <AB07> { [ m, M ] };
        key <AB08> { [ comma, less ] };
        key <AB09> { [ period, greater ] };
        key <AB10> { [ slash, question ] };
        key <SPCE> { [ space ] };
        key <CAPS> { [ Caps_Lock ] };
        key <FK01> { [ F1 ] };
        key <FK02> { [ F2 ] };
        key <FK03> { [ F3 ] };
        key <FK04> { [ F4 ] };
        key <FK05> { [ F5 ] };
        key <FK06> { [ F6 ] };
        key <FK07> { [ F7 ] };
        key <FK08> { [ F8 ] };
        key <FK09> { [ F9 ] };
        key <FK10> { [ F10 ] };
        key <FK11> { [ F11 ] };
        key <FK12> { [ F12 ] };
        key <HOME> { [ Home ] };
        key <UP>   { [ Up ] };
        key <PGUP> { [ Prior ] };
        key <LEFT> { [ Left ] };
        key <RGHT> { [ Right ] };
        key <END>  { [ End ] };
        key <DOWN> { [ Down ] };
        key <PGDN> { [ Next ] };
        key <INS>  { [ Insert ] };
        key <DELE> { [ Delete ] };
        key <LFSH> { [ Shift_L ] };
        key <RTSH> { [ Shift_R ] };
        key <LCTL> { [ Control_L ] };
        key <RCTL> { [ Control_R ] };
        key <LALT> { [ Alt_L ] };
        key <RALT> { [ Alt_R ] };
        key <LWIN> { [ Super_L ] };
        key <RWIN> { [ Super_R ] };
        modifier_map Shift   { <LFSH>, <RTSH> };
        modifier_map Lock    { <CAPS> };
        modifier_map Control { <LCTL>, <RCTL> };
        modifier_map Mod1    { <LALT>, <RALT> };
        modifier_map Mod4    { <LWIN>, <RWIN> };
    };
};
"#;

/// Selected paste chord dispatched by [`VirtualKeyboard::inject_paste_for_app`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteChord {
    /// Standard GUI application paste (`Ctrl+V`).
    CtrlV,
    /// Terminal emulator paste (`Ctrl+Shift+V`).
    CtrlShiftV,
}

/// Pointer scroll axis orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Error)]
pub enum VirtualInputError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("system I/O error creating virtual input buffer: {0}")]
    Io(#[from] io::Error),
}

/// Check whether `focused_app_id` matches a terminal emulator (`Alacritty`, `kitty`, `foot`,
/// `com.mitchellh.ghostty`, `org.wezfurlong.wezterm`, `xterm`, `konsole`, etc.).
pub fn is_terminal_app_id(focused_app_id: Option<&str>) -> bool {
    let Some(raw) = focused_app_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    TERMINAL_APP_IDS.iter().any(|candidate| {
        if raw.eq_ignore_ascii_case(candidate) {
            return true;
        }
        // Only match reverse-DNS tail segments for names >= 4 chars so short identifiers like
        // `"st"` or `"rio"` never falsely match unrelated app IDs (e.g. `com.example.st`).
        candidate.len() >= 4
            && raw
                .rsplit('.')
                .next()
                .is_some_and(|tail| tail.eq_ignore_ascii_case(candidate))
    })
}

/// Select `Ctrl+Shift+V` for terminal emulators and `Ctrl+V` for all other Wayland/XWayland windows.
pub fn paste_chord_for_app(focused_app_id: Option<&str>) -> PasteChord {
    if is_terminal_app_id(focused_app_id) {
        PasteChord::CtrlShiftV
    } else {
        PasteChord::CtrlV
    }
}

/// Allocate a sealed, `CLOEXEC` anonymous `memfd` containing `bytes` (rewound to offset 0).
///
/// Uses `MFD_ALLOW_SEALING` + `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL` so the
/// immutable XKB keymap payload shared with the compositor cannot be truncated or mutated.
pub fn create_memfd_with_bytes(name: &CStr, bytes: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: `name` is a valid C string; `MFD_CLOEXEC` prevents leaking across exec and
    // `MFD_ALLOW_SEALING` enables immutable sealing after the write completes.
    let raw_fd = unsafe {
        libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
    };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `memfd_create` returned a fresh valid FD owned by `fd`.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let mut written = 0_usize;
    while written < bytes.len() {
        let slice = &bytes[written..];
        // SAFETY: `fd` is valid and `slice` points to initialized bytes.
        let n = unsafe {
            libc::write(
                fd.as_raw_fd(),
                slice.as_ptr().cast::<libc::c_void>(),
                slice.len(),
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        written += n as usize;
    }

    // SAFETY: Rewind cursor to byte 0 for Wayland compositor `mmap`/read.
    let pos = unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_SET) };
    if pos < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: No writable mappings exist; sealing prevents truncation/growth/mutation (`SIGBUS`).
    let seal_rc = unsafe {
        libc::fcntl(
            fd.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL,
        )
    };
    if seal_rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn monotonic_ms() -> u32 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack `timespec`.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
    if rc == 0 {
        let ms = (ts.tv_sec as u64)
            .wrapping_mul(1000)
            .wrapping_add((ts.tv_nsec as u64) / 1_000_000);
        ms as u32
    } else {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u32)
            .unwrap_or(0)
    }
}

struct InputGlobalsState {
    seat: Option<wl_seat::WlSeat>,
    outputs: Vec<wl_output::WlOutput>,
    vkbd_manager: Option<ZwpVirtualKeyboardManagerV1>,
    vptr_manager: Option<ZwlrVirtualPointerManagerV1>,
}

impl InputGlobalsState {
    fn new() -> Self {
        Self {
            seat: None,
            outputs: Vec::new(),
            vkbd_manager: None,
            vptr_manager: None,
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for InputGlobalsState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(8),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    state.outputs.push(registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vkbd_manager.is_none() => {
                    state.vkbd_manager = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_virtual_pointer_manager_v1" if state.vptr_manager.is_none() => {
                    state.vptr_manager = Some(registry.bind::<ZwlrVirtualPointerManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(InputGlobalsState: ignore wl_seat::WlSeat);
delegate_noop!(InputGlobalsState: ignore wl_output::WlOutput);
delegate_noop!(InputGlobalsState: ZwpVirtualKeyboardManagerV1);
delegate_noop!(InputGlobalsState: ZwpVirtualKeyboardV1);
delegate_noop!(InputGlobalsState: ZwlrVirtualPointerManagerV1);
delegate_noop!(InputGlobalsState: ZwlrVirtualPointerV1);

/// Native Wayland `zwp_virtual_keyboard_v1` keymap uploader & paste chord injector.
pub struct VirtualKeyboard {
    conn: Connection,
    event_queue: EventQueue<InputGlobalsState>,
    state: InputGlobalsState,
    keyboard: ZwpVirtualKeyboardV1,
    _keymap_fd: OwnedFd,
}

impl VirtualKeyboard {
    /// Connect to Wayland, bind `zwp_virtual_keyboard_manager_v1` (v1), and upload the
    /// NUL-terminated `xkb_v1` keymap via `memfd`.
    pub fn connect() -> Result<Self, VirtualInputError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    /// Initialize `VirtualKeyboard` over an existing Wayland `Connection`.
    pub fn from_connection(conn: Connection) -> Result<Self, VirtualInputError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = InputGlobalsState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        let seat = state
            .seat
            .as_ref()
            .ok_or(VirtualInputError::MissingGlobal("wl_seat"))?;
        let mgr = state
            .vkbd_manager
            .as_ref()
            .ok_or(VirtualInputError::MissingGlobal(
                "zwp_virtual_keyboard_manager_v1",
            ))?;

        let keyboard = mgr.create_virtual_keyboard(seat, &qh, ());

        // Wayland `xkb_v1` requires a NUL-terminated keymap string and `size` including the trailing NUL.
        let mut keymap_bytes = Vec::with_capacity(MINIMAL_US_EVDEV_XKB_KEYMAP.len() + 1);
        keymap_bytes.extend_from_slice(MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes());
        keymap_bytes.push(0);

        let keymap_fd = create_memfd_with_bytes(c"niridesk-vkbd-keymap", &keymap_bytes)?;
        keyboard.keymap(
            WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1,
            keymap_fd.as_fd(),
            keymap_bytes.len() as u32,
        );
        keyboard.modifiers(0, 0, 0, 0);
        event_queue.roundtrip(&mut state)?;

        Ok(Self {
            conn,
            event_queue,
            state,
            keyboard,
            _keymap_fd: keymap_fd,
        })
    }

    /// Inject the appropriate paste chord (`Ctrl+Shift+V` for terminals, `Ctrl+V` otherwise)
    /// and synchronize via a Wayland roundtrip.
    pub fn inject_paste_for_app(
        &mut self,
        focused_app_id: Option<&str>,
    ) -> Result<PasteChord, VirtualInputError> {
        let chord = paste_chord_for_app(focused_app_id);
        self.inject_paste_chord(chord)?;
        Ok(chord)
    }

    /// Inject an explicit [`PasteChord`] (`CtrlV` or `CtrlShiftV`).
    pub fn inject_paste_chord(&mut self, chord: PasteChord) -> Result<(), VirtualInputError> {
        let t = monotonic_ms();
        match chord {
            PasteChord::CtrlV => {
                self.keyboard
                    .key(t, evdev_keys::KEY_LEFTCTRL, WL_KEY_PRESSED);
                self.keyboard.modifiers(xkb_mods::CTRL, 0, 0, 0);
                self.keyboard
                    .key(t.wrapping_add(1), evdev_keys::KEY_V, WL_KEY_PRESSED);
                self.keyboard
                    .key(t.wrapping_add(2), evdev_keys::KEY_V, WL_KEY_RELEASED);
                self.keyboard
                    .key(t.wrapping_add(3), evdev_keys::KEY_LEFTCTRL, WL_KEY_RELEASED);
                self.keyboard.modifiers(0, 0, 0, 0);
            }
            PasteChord::CtrlShiftV => {
                self.keyboard
                    .key(t, evdev_keys::KEY_LEFTCTRL, WL_KEY_PRESSED);
                self.keyboard.modifiers(xkb_mods::CTRL, 0, 0, 0);
                self.keyboard.key(
                    t.wrapping_add(1),
                    evdev_keys::KEY_LEFTSHIFT,
                    WL_KEY_PRESSED,
                );
                self.keyboard
                    .modifiers(xkb_mods::CTRL | xkb_mods::SHIFT, 0, 0, 0);
                self.keyboard
                    .key(t.wrapping_add(2), evdev_keys::KEY_V, WL_KEY_PRESSED);
                self.keyboard
                    .key(t.wrapping_add(3), evdev_keys::KEY_V, WL_KEY_RELEASED);
                self.keyboard.key(
                    t.wrapping_add(4),
                    evdev_keys::KEY_LEFTSHIFT,
                    WL_KEY_RELEASED,
                );
                self.keyboard.modifiers(xkb_mods::CTRL, 0, 0, 0);
                self.keyboard
                    .key(t.wrapping_add(5), evdev_keys::KEY_LEFTCTRL, WL_KEY_RELEASED);
                self.keyboard.modifiers(0, 0, 0, 0);
            }
        }
        self.event_queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    /// Tap an arbitrary Linux `evdev` keycode with optional `xkb_mods` bitmask (used by Monkey Testing).
    /// Presses and releases matching physical modifier keys alongside `modifiers()` so compositors
    /// tracking raw key state stay synchronized.
    pub fn tap_key(
        &mut self,
        evdev_keycode: u32,
        mods_depressed: u32,
    ) -> Result<(), VirtualInputError> {
        let mut t = monotonic_ms();
        let mut mod_keys: Vec<u32> = Vec::with_capacity(4);
        for (bit, key) in [
            (xkb_mods::CTRL, evdev_keys::KEY_LEFTCTRL),
            (xkb_mods::SHIFT, evdev_keys::KEY_LEFTSHIFT),
            (xkb_mods::MOD1_ALT, evdev_keys::KEY_LEFTALT),
            (xkb_mods::MOD4_SUPER, evdev_keys::KEY_LEFTMETA),
        ] {
            if (mods_depressed & bit) != 0 {
                self.keyboard.key(t, key, WL_KEY_PRESSED);
                t = t.wrapping_add(1);
                mod_keys.push(key);
            }
        }
        if mods_depressed != 0 {
            self.keyboard.modifiers(mods_depressed, 0, 0, 0);
        }
        self.keyboard.key(t, evdev_keycode, WL_KEY_PRESSED);
        t = t.wrapping_add(1);
        self.keyboard.key(t, evdev_keycode, WL_KEY_RELEASED);
        for key in mod_keys.into_iter().rev() {
            t = t.wrapping_add(1);
            self.keyboard.key(t, key, WL_KEY_RELEASED);
        }
        if mods_depressed != 0 {
            self.keyboard.modifiers(0, 0, 0, 0);
        }
        self.event_queue.roundtrip(&mut self.state)?;
        Ok(())
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        let _ = self.event_queue.roundtrip(&mut self.state);
        self.keyboard.destroy();
        let _ = self.conn.flush();
    }
}

/// Native Wayland `zwlr_virtual_pointer_v1` (v2) motion, button click, and axis scroll injector
/// for Wave 3 automated Monkey Testing.
pub struct VirtualPointer {
    conn: Connection,
    event_queue: EventQueue<InputGlobalsState>,
    state: InputGlobalsState,
    pointer: ZwlrVirtualPointerV1,
}

impl VirtualPointer {
    /// Connect to Wayland and bind `zwlr_virtual_pointer_manager_v1` (v2/v1).
    pub fn connect() -> Result<Self, VirtualInputError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn, false)
    }

    /// Initialize `VirtualPointer` over an existing `Connection`. When `bind_primary_output` is `true`
    /// and the manager supports v2, binds the virtual pointer directly to the primary `WlOutput`.
    pub fn from_connection(
        conn: Connection,
        bind_primary_output: bool,
    ) -> Result<Self, VirtualInputError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = InputGlobalsState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        let mgr = state
            .vptr_manager
            .as_ref()
            .ok_or(VirtualInputError::MissingGlobal(
                "zwlr_virtual_pointer_manager_v1",
            ))?;
        let seat = state.seat.as_ref();

        let pointer = if bind_primary_output
            && wayland_client::Proxy::version(mgr) >= 2
            && let Some(out) = state.outputs.first()
        {
            mgr.create_virtual_pointer_with_output(seat, Some(out), &qh, ())
        } else {
            mgr.create_virtual_pointer(seat, &qh, ())
        };

        event_queue.roundtrip(&mut state)?;

        Ok(Self {
            conn,
            event_queue,
            state,
            pointer,
        })
    }

    /// Move the virtual pointer by relative logical deltas `(dx, dy)`.
    pub fn move_relative(&mut self, dx: f64, dy: f64) -> Result<(), VirtualInputError> {
        self.pointer.motion(monotonic_ms(), dx, dy);
        self.pointer.frame();
        self.conn.flush()?;
        Ok(())
    }

    /// Warp the virtual pointer to normalized extent coordinates `(x / x_extent, y / y_extent)`.
    pub fn move_absolute(
        &mut self,
        x: u32,
        y: u32,
        x_extent: u32,
        height_extent: u32,
    ) -> Result<(), VirtualInputError> {
        self.pointer.motion_absolute(
            monotonic_ms(),
            x,
            y,
            x_extent.max(1),
            height_extent.max(1),
        );
        self.pointer.frame();
        self.conn.flush()?;
        Ok(())
    }

    /// Emit a single pointer button press or release (`evdev_buttons::BTN_LEFT`, etc.).
    pub fn button(&mut self, button_code: u32, pressed: bool) -> Result<(), VirtualInputError> {
        let state = if pressed {
            wl_pointer::ButtonState::Pressed
        } else {
            wl_pointer::ButtonState::Released
        };
        self.pointer.button(monotonic_ms(), button_code, state);
        self.pointer.frame();
        self.conn.flush()?;
        Ok(())
    }

    /// Perform a full press + release click at the current pointer position.
    pub fn click(&mut self, button_code: u32) -> Result<(), VirtualInputError> {
        let t = monotonic_ms();
        self.pointer
            .button(t, button_code, wl_pointer::ButtonState::Pressed);
        self.pointer.frame();
        self.pointer.button(
            t.wrapping_add(2),
            button_code,
            wl_pointer::ButtonState::Released,
        );
        self.pointer.frame();
        self.event_queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    /// Inject smooth or discrete wheel scroll ticks along `axis`.
    pub fn scroll(
        &mut self,
        axis: ScrollAxis,
        value: f64,
        discrete_steps: Option<i32>,
    ) -> Result<(), VirtualInputError> {
        let wl_axis = match axis {
            ScrollAxis::Vertical => wl_pointer::Axis::VerticalScroll,
            ScrollAxis::Horizontal => wl_pointer::Axis::HorizontalScroll,
        };
        let t = monotonic_ms();
        self.pointer.axis_source(wl_pointer::AxisSource::Wheel);
        if let Some(steps) = discrete_steps {
            self.pointer.axis_discrete(t, wl_axis, value, steps);
        } else {
            self.pointer.axis(t, wl_axis, value);
        }
        if value.abs() < f64::EPSILON {
            self.pointer.axis_stop(t, wl_axis);
        }
        self.pointer.frame();
        self.conn.flush()?;
        Ok(())
    }
}

impl Drop for VirtualPointer {
    fn drop(&mut self) {
        self.pointer.destroy();
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
