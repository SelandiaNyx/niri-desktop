//! `VirtualKeyboard` (`zwp_virtual_keyboard_v1`) and `VirtualPointer` (`zwlr_virtual_pointer_v1`)
//! protocol wrappers for terminal-aware auto-paste and automated Monkey Testing.

use std::io;
use std::os::fd::{AsFd, OwnedFd};

use wayland_client::protocol::wl_pointer;
use wayland_client::{Connection, EventQueue};

use crate::misc::zwp_virtual_keyboard_v1::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use crate::wlr::zwlr_virtual_pointer_v1::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use super::keymap_consts::{
    MINIMAL_US_EVDEV_XKB_KEYMAP, WL_KEY_PRESSED, WL_KEY_RELEASED,
    WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, evdev_keys, xkb_mods,
};
use super::memfd_and_globals::{
    InputGlobalsState, PasteChord, ScrollAxis, VirtualInputError, create_memfd_with_bytes,
    monotonic_ms, paste_chord_for_app,
};

/// Minimum/maximum finite integer values representable in Wayland `wl_fixed_t` (24.8 signed).
const WL_FIXED_MIN: f64 = -8_388_608.0;
const WL_FIXED_MAX: f64 = 8_388_607.0;

pub(super) fn sanitize_wl_fixed(val: f64, label: &str) -> Result<f64, VirtualInputError> {
    if !val.is_finite() {
        return Err(VirtualInputError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("non-finite Wayland pointer {label}: {val}"),
        )));
    }
    Ok(val.clamp(WL_FIXED_MIN, WL_FIXED_MAX))
}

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

        let keymap_len = u32::try_from(keymap_bytes.len()).map_err(|_| {
            VirtualInputError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "virtual keyboard keymap exceeds u32::MAX",
            ))
        })?;
        let keymap_fd = create_memfd_with_bytes(c"niridesk-vkbd-keymap", &keymap_bytes)?;
        keyboard.keymap(WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, keymap_fd.as_fd(), keymap_len);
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
        let dx = sanitize_wl_fixed(dx, "dx")?;
        let dy = sanitize_wl_fixed(dy, "dy")?;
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
        let ext_x = x_extent.max(1);
        let ext_y = height_extent.max(1);
        self.pointer
            .motion_absolute(monotonic_ms(), x.min(ext_x), y.min(ext_y), ext_x, ext_y);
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
        let val = sanitize_wl_fixed(value, "axis value")?;
        let wl_axis = match axis {
            ScrollAxis::Vertical => wl_pointer::Axis::VerticalScroll,
            ScrollAxis::Horizontal => wl_pointer::Axis::HorizontalScroll,
        };
        let t = monotonic_ms();
        self.pointer.axis_source(wl_pointer::AxisSource::Wheel);
        if let Some(steps) = discrete_steps {
            self.pointer.axis_discrete(t, wl_axis, val, steps);
        } else {
            self.pointer.axis(t, wl_axis, val);
        }
        if val.abs() < f64::EPSILON {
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
