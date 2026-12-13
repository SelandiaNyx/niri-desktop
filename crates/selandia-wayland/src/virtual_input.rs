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
    pub const KEY_BACKSPACE: u32 = 14;
    pub const KEY_TAB: u32 = 15;
    pub const KEY_ENTER: u32 = 28;
    pub const KEY_LEFTCTRL: u32 = 29;
    pub const KEY_LEFTSHIFT: u32 = 42;
    pub const KEY_C: u32 = 46;
    pub const KEY_V: u32 = 47;
    pub const KEY_LEFTALT: u32 = 56;
    pub const KEY_SPACE: u32 = 57;
    pub const KEY_LEFTMETA: u32 = 125;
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
];

/// Self-contained `xkb_v1` keymap uploaded via `memfd_create` to `zwp_virtual_keyboard_v1`
/// with zero reliance on external `wtype` or `/usr/share/X11/xkb` subprocesses.
pub const MINIMAL_US_EVDEV_XKB_KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "selandia_evdev" {
        minimum = 8;
        maximum = 255;
        <ESC>  = 9;
        <BKSP> = 22;
        <TAB>  = 23;
        <RTRN> = 36;
        <LCTL> = 37;
        <LFSH> = 50;
        <AB03> = 54;
        <AB04> = 55;
        <LALT> = 64;
        <SPCE> = 65;
        <LWIN> = 133;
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
        interpret Control_L {
            action = SetMods(modifiers=Control);
        };
        interpret Alt_L {
            action = SetMods(modifiers=Mod1);
        };
        interpret Super_L {
            action = SetMods(modifiers=Mod4);
        };
        interpret Any + AnyOf(all) {
            action = SetMods(modifiers=modMapMods);
        };
    };
    xkb_symbols "us" {
        name[group1] = "English (US)";
        key <ESC>  { [ Escape ] };
        key <BKSP> { [ BackSpace ] };
        key <TAB>  { [ Tab, ISO_Left_Tab ] };
        key <RTRN> { [ Return ] };
        key <SPCE> { [ space ] };
        key <AB03> { [ c, C ] };
        key <AB04> { [ v, V ] };
        key <LFSH> { [ Shift_L ] };
        key <LCTL> { [ Control_L ] };
        key <LALT> { [ Alt_L ] };
        key <LWIN> { [ Super_L ] };
        modifier_map Shift   { <LFSH> };
        modifier_map Control { <LCTL> };
        modifier_map Mod1    { <LALT> };
        modifier_map Mod4    { <LWIN> };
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
/// `com.mitchellh.ghostty`, `org.wezfurlong.wezterm`, etc.).
pub fn is_terminal_app_id(focused_app_id: Option<&str>) -> bool {
    let Some(raw) = focused_app_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    TERMINAL_APP_IDS.iter().any(|candidate| {
        raw.eq_ignore_ascii_case(candidate)
            || raw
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

/// Allocate a sealed/CLOEXEC anonymous `memfd` containing `bytes` (rewound to offset 0).
pub fn create_memfd_with_bytes(name: &CStr, bytes: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: `name` is a valid C string; `MFD_CLOEXEC` prevents leaking across exec.
    let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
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

        let keymap_fd = create_memfd_with_bytes(c"selandia-vkbd-keymap", &keymap_bytes)?;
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
    pub fn tap_key(
        &mut self,
        evdev_keycode: u32,
        mods_depressed: u32,
    ) -> Result<(), VirtualInputError> {
        let t = monotonic_ms();
        if mods_depressed != 0 {
            self.keyboard.modifiers(mods_depressed, 0, 0, 0);
        }
        self.keyboard.key(t, evdev_keycode, WL_KEY_PRESSED);
        self.keyboard
            .key(t.wrapping_add(1), evdev_keycode, WL_KEY_RELEASED);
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
            Some("org.selandia.Studio"),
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
    fn memfd_keymap_contains_nul_terminated_xkb_v1_payload() {
        let mut bytes = MINIMAL_US_EVDEV_XKB_KEYMAP.as_bytes().to_vec();
        bytes.push(0);
        let fd = create_memfd_with_bytes(c"test-vkbd-keymap", &bytes).unwrap();

        let mut read_back = vec![0_u8; bytes.len()];
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                read_back.as_mut_ptr().cast::<libc::c_void>(),
                read_back.len(),
            )
        };
        assert_eq!(n as usize, bytes.len());
        assert_eq!(read_back.last().copied(), Some(0));
        assert!(std::str::from_utf8(&read_back[..read_back.len() - 1])
            .unwrap()
            .contains("xkb_keymap"));
    }
}
