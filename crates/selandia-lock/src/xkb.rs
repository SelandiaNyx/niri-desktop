//! Safe RAII wrapper over `libxkbcommon.so` (`1.13.2-1`) via direct `extern "C"` FFI
//! (zero `bindgen` / `cmake`), translating Wayland `wl_keyboard` keymaps, modifiers, CapsLock
//! LEDs, UTF-8 text input, Backspace, `Ctrl+U` clear, `Escape` clear, and `Return` submit.

use std::ffi::{CStr, c_char, c_int, c_uint};
use std::os::fd::BorrowedFd;
use std::os::fd::AsRawFd;
use std::ptr::{self, NonNull};

use crate::security::volatile_zeroize;

const XKB_CONTEXT_NO_FLAGS: c_uint = 0;
const XKB_KEYMAP_COMPILE_NO_FLAGS: c_uint = 0;
const XKB_KEYMAP_FORMAT_TEXT_V1: c_uint = 1;

const XKB_KEY_UP: c_uint = 0;
const XKB_KEY_DOWN: c_uint = 1;

const XKB_STATE_MODS_EFFECTIVE: c_uint = 1 << 3;

const XKB_KEY_BACKSPACE: u32 = 0xff08;
const XKB_KEY_RETURN: u32 = 0xff0d;
const XKB_KEY_ESCAPE: u32 = 0xff1b;
const XKB_KEY_KP_ENTER: u32 = 0xff8d;
const XKB_KEY_UPPER_U: u32 = 0x0055;
const XKB_KEY_LOWER_U: u32 = 0x0075;

#[repr(C)]
struct xkb_context {
    _private: [u8; 0],
}

#[repr(C)]
struct xkb_keymap {
    _private: [u8; 0],
}

#[repr(C)]
struct xkb_state {
    _private: [u8; 0],
}

#[repr(C)]
struct xkb_rule_names {
    rules: *const c_char,
    model: *const c_char,
    layout: *const c_char,
    variant: *const c_char,
    options: *const c_char,
}

unsafe extern "C" {
    fn xkb_context_new(flags: c_uint) -> *mut xkb_context;
    fn xkb_context_unref(context: *mut xkb_context);

    fn xkb_keymap_new_from_buffer(
        context: *mut xkb_context,
        buffer: *const c_char,
        length: usize,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_keymap;

    fn xkb_keymap_new_from_names2(
        context: *mut xkb_context,
        names: *const xkb_rule_names,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_keymap;

    fn xkb_keymap_unref(keymap: *mut xkb_keymap);

    fn xkb_state_new(keymap: *mut xkb_keymap) -> *mut xkb_state;
    fn xkb_state_unref(state: *mut xkb_state);

    fn xkb_state_update_mask(
        state: *mut xkb_state,
        depressed_mods: u32,
        latched_mods: u32,
        locked_mods: u32,
        depressed_layout: u32,
        latched_layout: u32,
        locked_layout: u32,
    ) -> c_uint;

    fn xkb_state_update_key(state: *mut xkb_state, key: u32, direction: c_uint) -> c_uint;
    fn xkb_state_key_get_one_sym(state: *mut xkb_state, key: u32) -> u32;
    fn xkb_state_key_get_utf8(
        state: *mut xkb_state,
        key: u32,
        buffer: *mut c_char,
        size: usize,
    ) -> c_int;
    fn xkb_state_mod_name_is_active(
        state: *mut xkb_state,
        name: *const c_char,
        component_type: c_uint,
    ) -> c_int;
    fn xkb_state_led_name_is_active(state: *mut xkb_state, name: *const c_char) -> c_int;
}

/// High-level semantic action decoded from a Wayland keyboard press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPressAction {
    /// Submit password to PAM (`Return` or `KP_Enter`).
    Submit,
    /// Clear the entire password buffer (`Escape`, `Ctrl+U`, or `Ctrl+Backspace`).
    Clear,
    /// Delete the trailing UTF-8 character (`Backspace`).
    Backspace,
    /// Append UTF-8 text (zeroized when [`KeyPressAction`] is consumed).
    InsertText(String),
    /// Modifier-only or non-printing key (`CapsLock`, `Shift`, arrows, function keys).
    NoOp,
}

/// Stateful XKB keyboard translator driven by `wl_keyboard` events.
pub struct XkbKeyboardState {
    context: NonNull<xkb_context>,
    keymap: Option<NonNull<xkb_keymap>>,
    state: Option<NonNull<xkb_state>>,
}

impl XkbKeyboardState {
    /// Allocate a fresh `xkb_context` with default system rules fallback ready.
    pub fn new() -> Option<Self> {
        // SAFETY: `xkb_context_new` takes a valid flags bitmask and returns an owned pointer or NULL.
        let ctx = NonNull::new(unsafe { xkb_context_new(XKB_CONTEXT_NO_FLAGS) })?;
        let mut kbd = Self {
            context: ctx,
            keymap: None,
            state: None,
        };
        // Pre-populate default RMLVO keymap so key events work even before compositor sends keymap.
        let _ = kbd.load_default_rmlvo();
        Some(kbd)
    }

    /// Compile the system default RMLVO (`evdev` / `us`) keymap.
    pub fn load_default_rmlvo(&mut self) -> bool {
        let names = xkb_rule_names {
            rules: ptr::null(),
            model: ptr::null(),
            layout: c"us".as_ptr(),
            variant: ptr::null(),
            options: ptr::null(),
        };
        // SAFETY: `self.context` is live and `names` is valid stack memory for the call duration.
        let km_ptr = unsafe {
            xkb_keymap_new_from_names2(
                self.context.as_ptr(),
                &raw const names,
                XKB_KEYMAP_FORMAT_TEXT_V1,
                XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        self.install_keymap_ptr(km_ptr)
    }

    /// Compile an `xkb_v1` keymap directly from a byte slice (with or without trailing NUL).
    pub fn load_keymap_from_bytes(&mut self, bytes: &[u8]) -> bool {
        let trimmed_len = bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(bytes.len());
        if trimmed_len == 0 {
            return false;
        }
        // SAFETY: `self.context` is valid and `bytes[..trimmed_len]` is readable memory.
        let km_ptr = unsafe {
            xkb_keymap_new_from_buffer(
                self.context.as_ptr(),
                bytes.as_ptr().cast::<c_char>(),
                trimmed_len,
                XKB_KEYMAP_FORMAT_TEXT_V1,
                XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        self.install_keymap_ptr(km_ptr)
    }

    /// Load a compositor `wl_keyboard::Event::Keymap` file descriptor via `MAP_PRIVATE` `mmap`.
    pub fn load_keymap_from_fd(&mut self, fd: BorrowedFd<'_>, size: u32) -> bool {
        let len = size as usize;
        if len == 0 || len > 16 * 1024 * 1024 {
            return false;
        }
        // SAFETY: `MAP_PRIVATE` with `PROT_READ` safely maps Niri/Smithay/wlroots keymap FDs
        // regardless of `F_SEAL_WRITE` seals.
        let mapped = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd.as_raw_fd(),
                0,
            )
        };
        if mapped == libc::MAP_FAILED || mapped.is_null() {
            return false;
        }
        // SAFETY: `mapped` points to `len` readable bytes until `munmap`.
        let slice = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), len) };
        let ok = self.load_keymap_from_bytes(slice);
        // SAFETY: Unmap the temporary keymap mapping immediately after `libxkbcommon` parses it.
        unsafe {
            let _ = libc::munmap(mapped, len);
        }
        ok
    }

    fn install_keymap_ptr(&mut self, km_ptr: *mut xkb_keymap) -> bool {
        let Some(new_km) = NonNull::new(km_ptr) else {
            return false;
        };
        // SAFETY: `new_km` is a valid non-null `xkb_keymap`.
        let Some(new_state) = NonNull::new(unsafe { xkb_state_new(new_km.as_ptr()) }) else {
            unsafe { xkb_keymap_unref(new_km.as_ptr()) };
            return false;
        };

        if let Some(old_state) = self.state.take() {
            // SAFETY: `old_state` was owned by `self`.
            unsafe { xkb_state_unref(old_state.as_ptr()) };
        }
        if let Some(old_km) = self.keymap.take() {
            // SAFETY: `old_km` was owned by `self`.
            unsafe { xkb_keymap_unref(old_km.as_ptr()) };
        }

        self.keymap = Some(new_km);
        self.state = Some(new_state);
        true
    }

    /// Synchronize client modifier state from `wl_keyboard::Event::Modifiers`.
    pub fn update_modifiers(
        &mut self,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        if let Some(st) = self.state {
            // SAFETY: `st` is a live `xkb_state`.
            unsafe {
                let _ = xkb_state_update_mask(
                    st.as_ptr(),
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    0,
                    0,
                    group,
                );
            }
        }
    }

    /// Update local key press/release state (useful in standalone tests; Wayland clients primarily
    /// receive authoritative `wl_keyboard::modifiers`, while `update_key_state` also keeps standalone
    /// RMLVO tests synchronized).
    pub fn update_key_direction(&mut self, evdev_key: u32, pressed: bool) {
        if let Some(st) = self.state {
            let xkb_key = evdev_key.saturating_add(8);
            let dir = if pressed { XKB_KEY_DOWN } else { XKB_KEY_UP };
            // SAFETY: `st` is a live `xkb_state`.
            unsafe {
                let _ = xkb_state_update_key(st.as_ptr(), xkb_key, dir);
            }
        }
    }

    /// Return `true` when CapsLock LED or `Lock` effective modifier is active.
    pub fn is_caps_lock_active(&self) -> bool {
        let Some(st) = self.state else {
            return false;
        };
        // SAFETY: `st` is live and C string literals are NUL-terminated.
        unsafe {
            let led = xkb_state_led_name_is_active(st.as_ptr(), c"Caps Lock".as_ptr());
            if led > 0 {
                return true;
            }
            xkb_state_mod_name_is_active(
                st.as_ptr(),
                c"Lock".as_ptr(),
                XKB_STATE_MODS_EFFECTIVE,
            ) > 0
        }
    }

    /// Return `true` when `Control` effective modifier is active.
    pub fn is_ctrl_active(&self) -> bool {
        let Some(st) = self.state else {
            return false;
        };
        // SAFETY: `st` is live and `"Control"` is a static C string.
        unsafe {
            xkb_state_mod_name_is_active(
                st.as_ptr(),
                c"Control".as_ptr(),
                XKB_STATE_MODS_EFFECTIVE,
            ) > 0
        }
    }

    /// Translate a Wayland `evdev_key` (`wl_keyboard::key` pressed event) into a [`KeyPressAction`].
    pub fn translate_key_press(&self, evdev_key: u32) -> KeyPressAction {
        let Some(st) = self.state else {
            return KeyPressAction::NoOp;
        };
        let xkb_key = evdev_key.saturating_add(8);

        // SAFETY: `st` is a valid `xkb_state`.
        let keysym = unsafe { xkb_state_key_get_one_sym(st.as_ptr(), xkb_key) };
        let ctrl = self.is_ctrl_active();

        match keysym {
            XKB_KEY_RETURN | XKB_KEY_KP_ENTER => return KeyPressAction::Submit,
            XKB_KEY_ESCAPE => return KeyPressAction::Clear,
            XKB_KEY_BACKSPACE => {
                return if ctrl {
                    KeyPressAction::Clear
                } else {
                    KeyPressAction::Backspace
                };
            }
            XKB_KEY_LOWER_U | XKB_KEY_UPPER_U if ctrl => return KeyPressAction::Clear,
            _ => {}
        }

        if ctrl {
            return KeyPressAction::NoOp;
        }

        let mut utf8_buf = [0_u8; 64];
        // SAFETY: `st` is valid and `utf8_buf` has 64 writable bytes.
        let n = unsafe {
            xkb_state_key_get_utf8(
                st.as_ptr(),
                xkb_key,
                utf8_buf.as_mut_ptr().cast::<c_char>(),
                utf8_buf.len(),
            )
        };
        if n <= 0 {
            volatile_zeroize(&mut utf8_buf);
            return KeyPressAction::NoOp;
        }

        let len = (n as usize).min(utf8_buf.len() - 1);
        let parsed = CStr::from_bytes_until_nul(&utf8_buf[..=len])
            .ok()
            .and_then(|c| c.to_str().ok())
            .map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>())
            .unwrap_or_default();
        volatile_zeroize(&mut utf8_buf);

        if parsed.is_empty() {
            KeyPressAction::NoOp
        } else {
            KeyPressAction::InsertText(parsed)
        }
    }
}

impl Drop for XkbKeyboardState {
    fn drop(&mut self) {
        if let Some(st) = self.state.take() {
            // SAFETY: `st` was owned by `self`.
            unsafe { xkb_state_unref(st.as_ptr()) };
        }
        if let Some(km) = self.keymap.take() {
            // SAFETY: `km` was owned by `self`.
            unsafe { xkb_keymap_unref(km.as_ptr()) };
        }
        // SAFETY: `self.context` was owned by `self` and outlives state & keymap.
        unsafe { xkb_context_unref(self.context.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use selandia_wayland::virtual_input::MINIMAL_US_EVDEV_XKB_KEYMAP;

    use super::*;

    #[test]
    fn xkb_parses_embedded_vkbd_keymap_and_handles_typing_shortcuts_and_capslock() {
        let mut xkb = XkbKeyboardState::new().expect("xkbcommon context must initialize");

        // Verify `selandia-wayland`'s embedded virtual keyboard keymap compiles cleanly in libxkbcommon!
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
        assert_eq!(xkb.translate_key_press(14), KeyPressAction::Backspace);
        assert_eq!(xkb.translate_key_press(28), KeyPressAction::Submit);
    }
}
