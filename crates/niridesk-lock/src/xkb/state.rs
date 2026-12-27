//! Core [`XkbKeyboardState`] lifecycle, keymap loading (with `fstat` pre-`mmap` `SIGBUS` guard),
//! modifier tracking, hardware media keys, and password key translation.
//!
//! - **What this file owns**: [`KeyPressAction`], [`XkbKeyboardState`], `validate_keymap_fd_size`,
//!   `load_keymap_from_fd`, `translate_key_press`, and `Drop`.
//! - **Does NOT own**: Raw FFI declarations (`ffi.rs`) or Compose/layout helpers
//!   (`compose_and_layout.rs`).
//! - **Safety boundaries**: Rejects non-regular or undersized keymap FDs via `fstat` before
//!   `libc::mmap` so a malicious/truncated `wl_keyboard::keymap` event can never trigger `SIGBUS`.

use std::ffi::{CStr, c_char};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::ptr::{self, NonNull};

use niridesk_design::tokens::is_bidi_format_char;

use crate::security::volatile_zeroize;

use super::ffi::{
    XKB_COMPOSE_COMPOSING, XKB_CONTEXT_NO_FLAGS, XKB_KEY_BACKSPACE, XKB_KEY_DOWN, XKB_KEY_ESCAPE,
    XKB_KEY_KP_ENTER, XKB_KEY_LOWER_U, XKB_KEY_RETURN, XKB_KEY_UP, XKB_KEY_UPPER_U,
    XKB_KEY_XF86_AUDIO_NEXT, XKB_KEY_XF86_AUDIO_PAUSE, XKB_KEY_XF86_AUDIO_PLAY,
    XKB_KEY_XF86_AUDIO_PREV, XKB_KEYMAP_COMPILE_NO_FLAGS, XKB_KEYMAP_FORMAT_TEXT_V1,
    XKB_STATE_MODS_EFFECTIVE, xkb_compose_state, xkb_compose_state_get_status,
    xkb_compose_state_unref, xkb_compose_table, xkb_compose_table_unref, xkb_context,
    xkb_context_new, xkb_context_unref, xkb_keymap, xkb_keymap_new_from_buffer,
    xkb_keymap_new_from_names2, xkb_keymap_unref, xkb_rule_names, xkb_state,
    xkb_state_key_get_one_sym, xkb_state_key_get_utf8, xkb_state_led_name_is_active,
    xkb_state_mod_name_is_active, xkb_state_new, xkb_state_unref, xkb_state_update_key,
    xkb_state_update_mask,
};

const MAX_KEYMAP_BYTES: usize = 16 * 1024 * 1024;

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
    pub(super) context: NonNull<xkb_context>,
    pub(super) keymap: Option<NonNull<xkb_keymap>>,
    pub(super) state: Option<NonNull<xkb_state>>,
    pub(super) compose_table: Option<NonNull<xkb_compose_table>>,
    pub(super) compose_state: Option<NonNull<xkb_compose_state>>,
}

/// Verify `fd` refers to a regular file whose size covers the entire requested `[0..size)` mapping.
pub(super) fn validate_keymap_fd_size(fd: BorrowedFd<'_>, size: u32) -> Option<usize> {
    let len = size as usize;
    if len == 0 || len > MAX_KEYMAP_BYTES {
        return None;
    }
    let mut st = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is a valid borrowed descriptor and `st` is valid writable stack storage.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `fstat` succeeded and initialized `st`.
    let st = unsafe { st.assume_init() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return None;
    }
    if st.st_size < 0 || (st.st_size as u64) < (len as u64) {
        return None;
    }
    Some(len)
}

impl XkbKeyboardState {
    /// Allocate a fresh `xkb_context` with default system rules and optional dead-key Compose table.
    pub fn new() -> Option<Self> {
        // SAFETY: `xkb_context_new` takes a valid flags bitmask and returns an owned pointer or NULL.
        let ctx = NonNull::new(unsafe { xkb_context_new(XKB_CONTEXT_NO_FLAGS) })?;
        let mut kbd = Self {
            context: ctx,
            keymap: None,
            state: None,
            compose_table: None,
            compose_state: None,
        };
        // Pre-populate default RMLVO keymap so key events work even before compositor sends keymap.
        let _ = kbd.load_default_rmlvo();
        kbd.init_compose_for_locale();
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
        let Some(len) = validate_keymap_fd_size(fd, size) else {
            return false;
        };
        // SAFETY: `validate_keymap_fd_size` confirmed `fd` is a regular file with `st_size >= len`;
        // `MAP_PRIVATE` with `PROT_READ` safely maps sealed compositor keymap FDs without `SIGBUS`.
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
            // SAFETY: `new_km` was freshly allocated and is not retained on failure.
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
        self.reset_compose();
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
    /// receive authoritative `wl_keyboard::modifiers`).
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
        self.is_mod_active(c"Control")
    }

    /// Return `true` when `Alt` (`Mod1`) or `Super` (`Mod4`) effective modifier is active.
    pub fn is_alt_or_super_active(&self) -> bool {
        self.is_mod_active(c"Mod1") || self.is_mod_active(c"Mod4")
    }

    fn is_mod_active(&self, mod_name: &CStr) -> bool {
        let Some(st) = self.state else {
            return false;
        };
        // SAFETY: `st` is live and `mod_name` is a static NUL-terminated C string.
        unsafe {
            xkb_state_mod_name_is_active(
                st.as_ptr(),
                mod_name.as_ptr(),
                XKB_STATE_MODS_EFFECTIVE,
            ) > 0
        }
    }

    /// Return `true` if `evdev_key` resolves to `XKB_KEY_BackSpace` under the active XKB state.
    pub fn is_backspace_key(&self, evdev_key: u32) -> bool {
        let Some(st) = self.state else {
            return false;
        };
        let xkb_key = evdev_key.saturating_add(8);
        // SAFETY: `st` is a valid `xkb_state`.
        let keysym = unsafe { xkb_state_key_get_one_sym(st.as_ptr(), xkb_key) };
        keysym == XKB_KEY_BACKSPACE
    }

    /// Map hardware media transport keysyms (`XF86AudioPlay`/`Pause`/`Next`/`Prev`) cleanly
    /// without altering password input or `KeyPressAction` semantics.
    pub fn media_key_command(&self, evdev_key: u32) -> Option<niridesk_ipc::MediaCommand> {
        let st = self.state?;
        let xkb_key = evdev_key.saturating_add(8);
        // SAFETY: `st` is a valid `xkb_state`.
        let keysym = unsafe { xkb_state_key_get_one_sym(st.as_ptr(), xkb_key) };
        match keysym {
            XKB_KEY_XF86_AUDIO_PLAY | XKB_KEY_XF86_AUDIO_PAUSE => {
                Some(niridesk_ipc::MediaCommand::PlayPause)
            }
            XKB_KEY_XF86_AUDIO_NEXT => Some(niridesk_ipc::MediaCommand::Next),
            XKB_KEY_XF86_AUDIO_PREV => Some(niridesk_ipc::MediaCommand::Previous),
            _ => None,
        }
    }

    /// Translate a Wayland `evdev_key` (`wl_keyboard::key` pressed event) into a [`KeyPressAction`].
    pub fn translate_key_press(&mut self, evdev_key: u32) -> KeyPressAction {
        let Some(st) = self.state else {
            return KeyPressAction::NoOp;
        };
        if self.is_alt_or_super_active() {
            self.reset_compose();
            return KeyPressAction::NoOp;
        }
        let xkb_key = evdev_key.saturating_add(8);

        // SAFETY: `st` is a valid `xkb_state`.
        let keysym = unsafe { xkb_state_key_get_one_sym(st.as_ptr(), xkb_key) };
        let ctrl = self.is_ctrl_active();

        match keysym {
            XKB_KEY_RETURN | XKB_KEY_KP_ENTER => {
                self.reset_compose();
                return KeyPressAction::Submit;
            }
            XKB_KEY_ESCAPE => {
                self.reset_compose();
                return KeyPressAction::Clear;
            }
            XKB_KEY_BACKSPACE => {
                if !ctrl
                    && let Some(cs) = self.compose_state
                    // SAFETY: `cs` is a live `xkb_compose_state` owned by `self`.
                    && unsafe { xkb_compose_state_get_status(cs.as_ptr()) }
                        == XKB_COMPOSE_COMPOSING
                {
                    self.reset_compose();
                    return KeyPressAction::NoOp;
                }
                self.reset_compose();
                return if ctrl {
                    KeyPressAction::Clear
                } else {
                    KeyPressAction::Backspace
                };
            }
            XKB_KEY_LOWER_U | XKB_KEY_UPPER_U if ctrl => {
                self.reset_compose();
                return KeyPressAction::Clear;
            }
            _ => {}
        }

        if ctrl {
            self.reset_compose();
            return KeyPressAction::NoOp;
        }

        if let Some(composed) = self.feed_compose_keysym(keysym) {
            return composed;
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
            .map(|s| {
                s.chars()
                    .filter(|&c| {
                        !c.is_control()
                            && !is_bidi_format_char(c)
                            && !(c != ' ' && c.is_whitespace())
                    })
                    .collect::<String>()
            })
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
        if let Some(cs) = self.compose_state.take() {
            // SAFETY: `cs` was owned by `self`.
            unsafe { xkb_compose_state_unref(cs.as_ptr()) };
        }
        if let Some(ct) = self.compose_table.take() {
            // SAFETY: `ct` was owned by `self`.
            unsafe { xkb_compose_table_unref(ct.as_ptr()) };
        }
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
