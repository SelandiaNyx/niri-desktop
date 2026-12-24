//! Safe RAII wrapper over `libxkbcommon.so` (`1.13.2-1`) via direct `extern "C"` FFI
//! (zero `bindgen` / `cmake`), translating Wayland `wl_keyboard` keymaps, modifiers, CapsLock
//! LEDs, UTF-8 text input, Backspace, `Ctrl+U` clear, `Escape` clear, and `Return` submit.

use std::ffi::{CStr, CString, c_char, c_int, c_uint};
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
const XKB_STATE_LAYOUT_EFFECTIVE: c_uint = 1 << 7;

const XKB_KEY_BACKSPACE: u32 = 0xff08;
const XKB_KEY_RETURN: u32 = 0xff0d;
const XKB_KEY_ESCAPE: u32 = 0xff1b;
const XKB_KEY_KP_ENTER: u32 = 0xff8d;
const XKB_KEY_UPPER_U: u32 = 0x0055;
const XKB_KEY_LOWER_U: u32 = 0x0075;
const XKB_KEY_XF86_AUDIO_PLAY: u32 = 0x1008_ff14;
const XKB_KEY_XF86_AUDIO_PREV: u32 = 0x1008_ff16;
const XKB_KEY_XF86_AUDIO_NEXT: u32 = 0x1008_ff17;
const XKB_KEY_XF86_AUDIO_PAUSE: u32 = 0x1008_ff31;

const XKB_COMPOSE_COMPILE_NO_FLAGS: c_uint = 0;
const XKB_COMPOSE_FORMAT_TEXT_V1: c_uint = 1;
const XKB_COMPOSE_COMPOSING: c_uint = 1;
const XKB_COMPOSE_COMPOSED: c_uint = 2;
const XKB_COMPOSE_CANCELLED: c_uint = 3;
const XKB_COMPOSE_FEED_ACCEPTED: c_uint = 1;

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
struct xkb_compose_table {
    _private: [u8; 0],
}

#[repr(C)]
struct xkb_compose_state {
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

// SAFETY: Declarations match `/usr/include/xkbcommon/xkbcommon.h` ABI on x86_64 Linux.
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
    fn xkb_keymap_num_layouts(keymap: *const xkb_keymap) -> c_uint;
    fn xkb_keymap_layout_get_name(keymap: *const xkb_keymap, idx: c_uint) -> *const c_char;

    fn xkb_state_new(keymap: *mut xkb_keymap) -> *mut xkb_state;
    fn xkb_state_unref(state: *mut xkb_state);
    fn xkb_state_layout_index_is_active(
        state: *mut xkb_state,
        idx: c_uint,
        component_type: c_uint,
    ) -> c_int;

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

    fn xkb_compose_table_new_from_locale(
        context: *mut xkb_context,
        locale: *const c_char,
        flags: c_uint,
    ) -> *mut xkb_compose_table;
    fn xkb_compose_table_new_from_buffer(
        context: *mut xkb_context,
        buffer: *const c_char,
        length: usize,
        locale: *const c_char,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_compose_table;
    fn xkb_compose_table_unref(table: *mut xkb_compose_table);

    fn xkb_compose_state_new(
        table: *mut xkb_compose_table,
        flags: c_uint,
    ) -> *mut xkb_compose_state;
    fn xkb_compose_state_unref(state: *mut xkb_compose_state);
    fn xkb_compose_state_reset(state: *mut xkb_compose_state);
    fn xkb_compose_state_feed(state: *mut xkb_compose_state, keysym: u32) -> c_uint;
    fn xkb_compose_state_get_status(state: *mut xkb_compose_state) -> c_uint;
    fn xkb_compose_state_get_utf8(
        state: *mut xkb_compose_state,
        buffer: *mut c_char,
        size: usize,
    ) -> c_int;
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
    compose_table: Option<NonNull<xkb_compose_table>>,
    compose_state: Option<NonNull<xkb_compose_state>>,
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

    fn init_compose_for_locale(&mut self) {
        let env_locale = std::env::var("LC_ALL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("LC_CTYPE").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| std::env::var("LANG").ok().filter(|s| !s.trim().is_empty()));

        let mut candidates: Vec<String> = Vec::with_capacity(4);
        if let Some(loc) = env_locale {
            candidates.push(loc);
        }
        for fallback in ["en_US.UTF-8", "C.UTF-8", "C"] {
            if !candidates.iter().any(|c| c == fallback) {
                candidates.push(fallback.to_string());
            }
        }

        for candidate in candidates {
            let Ok(c_loc) = CString::new(candidate) else {
                continue;
            };
            // SAFETY: `self.context` is live and `c_loc` is NUL-terminated.
            let table_ptr = unsafe {
                xkb_compose_table_new_from_locale(
                    self.context.as_ptr(),
                    c_loc.as_ptr(),
                    XKB_COMPOSE_COMPILE_NO_FLAGS,
                )
            };
            if self.install_compose_table_ptr(table_ptr) {
                return;
            }
        }
    }

    /// Compile an XKB Compose table directly from an in-memory buffer (gracefully keeping
    /// existing/no compose state on failure).
    pub fn load_compose_from_buffer(&mut self, bytes: &[u8], locale: &str) -> bool {
        if bytes.is_empty() {
            return false;
        }
        let Ok(c_loc) = CString::new(locale) else {
            return false;
        };
        // SAFETY: `self.context` is live, `bytes` is readable for `bytes.len()`, `c_loc` is valid.
        let table_ptr = unsafe {
            xkb_compose_table_new_from_buffer(
                self.context.as_ptr(),
                bytes.as_ptr().cast::<c_char>(),
                bytes.len(),
                c_loc.as_ptr(),
                XKB_COMPOSE_FORMAT_TEXT_V1,
                XKB_COMPOSE_COMPILE_NO_FLAGS,
            )
        };
        self.install_compose_table_ptr(table_ptr)
    }

    fn install_compose_table_ptr(&mut self, table_ptr: *mut xkb_compose_table) -> bool {
        let Some(new_table) = NonNull::new(table_ptr) else {
            return false;
        };
        // SAFETY: `new_table` is a valid non-null `xkb_compose_table`.
        let Some(new_cs) =
            NonNull::new(unsafe { xkb_compose_state_new(new_table.as_ptr(), 0) })
        else {
            // SAFETY: `new_table` was freshly allocated and is not retained on failure.
            unsafe { xkb_compose_table_unref(new_table.as_ptr()) };
            return false;
        };

        if let Some(old_cs) = self.compose_state.take() {
            // SAFETY: `old_cs` was owned by `self`.
            unsafe { xkb_compose_state_unref(old_cs.as_ptr()) };
        }
        if let Some(old_table) = self.compose_table.take() {
            // SAFETY: `old_table` was owned by `self`.
            unsafe { xkb_compose_table_unref(old_table.as_ptr()) };
        }
        self.compose_table = Some(new_table);
        self.compose_state = Some(new_cs);
        true
    }

    pub fn has_compose_state(&self) -> bool {
        self.compose_state.is_some()
    }

    pub fn reset_compose(&mut self) {
        if let Some(cs) = self.compose_state {
            // SAFETY: `cs` is a live `xkb_compose_state`.
            unsafe { xkb_compose_state_reset(cs.as_ptr()) };
        }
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

    /// Return a condensed layout tag (e.g. `"EN"`, `"DE"`) when multiple XKB layouts exist.
    pub fn active_layout_short_name(&self) -> Option<String> {
        let km = self.keymap?;
        let st = self.state?;
        // SAFETY: `km` and `st` are owned live xkbcommon pointers.
        let count = unsafe { xkb_keymap_num_layouts(km.as_ptr()) };
        if count <= 1 {
            return None;
        }
        for idx in 0..count {
            // SAFETY: `idx < count`.
            let active = unsafe {
                xkb_state_layout_index_is_active(st.as_ptr(), idx, XKB_STATE_LAYOUT_EFFECTIVE)
            };
            if active > 0 {
                // SAFETY: `km` is live and `idx < count`.
                let ptr = unsafe { xkb_keymap_layout_get_name(km.as_ptr(), idx) };
                if !ptr.is_null()
                    && let Ok(raw) = unsafe { CStr::from_ptr(ptr) }.to_str()
                {
                    return Some(condense_xkb_layout_name(raw));
                }
            }
        }
        None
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

    fn feed_compose_keysym(&mut self, keysym: u32) -> Option<KeyPressAction> {
        let cs = self.compose_state?;
        // SAFETY: `cs` is a live `xkb_compose_state`.
        let feed = unsafe { xkb_compose_state_feed(cs.as_ptr(), keysym) };
        if feed != XKB_COMPOSE_FEED_ACCEPTED {
            return None;
        }
        // SAFETY: `cs` is live.
        match unsafe { xkb_compose_state_get_status(cs.as_ptr()) } {
            XKB_COMPOSE_COMPOSING => Some(KeyPressAction::NoOp),
            XKB_COMPOSE_COMPOSED => {
                let mut utf8_buf = [0_u8; 64];
                // SAFETY: `cs` is valid and `utf8_buf` has 64 writable bytes.
                let n = unsafe {
                    xkb_compose_state_get_utf8(
                        cs.as_ptr(),
                        utf8_buf.as_mut_ptr().cast::<c_char>(),
                        utf8_buf.len(),
                    )
                };
                // SAFETY: Reset compose machine after consuming a completed sequence.
                unsafe { xkb_compose_state_reset(cs.as_ptr()) };
                let action = if n > 0 {
                    let len = (n as usize).min(utf8_buf.len() - 1);
                    let parsed = CStr::from_bytes_until_nul(&utf8_buf[..=len])
                        .ok()
                        .and_then(|c| c.to_str().ok())
                        .map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>())
                        .unwrap_or_default();
                    if parsed.is_empty() {
                        KeyPressAction::NoOp
                    } else {
                        KeyPressAction::InsertText(parsed)
                    }
                } else {
                    KeyPressAction::NoOp
                };
                volatile_zeroize(&mut utf8_buf);
                Some(action)
            }
            XKB_COMPOSE_CANCELLED => {
                // SAFETY: Discard invalid compose sequence cleanly.
                unsafe { xkb_compose_state_reset(cs.as_ptr()) };
                Some(KeyPressAction::NoOp)
            }
            _ => None,
        }
    }

    /// Translate a Wayland `evdev_key` (`wl_keyboard::key` pressed event) into a [`KeyPressAction`].
    pub fn translate_key_press(&mut self, evdev_key: u32) -> KeyPressAction {
        let Some(st) = self.state else {
            return KeyPressAction::NoOp;
        };
        if self.is_alt_or_super_active() {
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

fn condense_xkb_layout_name(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    if low.contains("english") || low.starts_with("us") {
        "EN".to_string()
    } else if low.contains("chinese") || low.contains("pinyin") {
        "ZH".to_string()
    } else if low.contains("japanese") {
        "JA".to_string()
    } else if low.contains("korean") {
        "KO".to_string()
    } else if low.contains("german") {
        "DE".to_string()
    } else if low.contains("french") {
        "FR".to_string()
    } else if low.contains("russian") {
        "RU".to_string()
    } else if low.contains("spanish") {
        "ES".to_string()
    } else {
        let short: String = raw
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(3)
            .collect();
        if short.is_empty() {
            "KB".to_string()
        } else {
            short.to_ascii_uppercase()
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

#[cfg(test)]
mod tests {
    use niridesk_wayland::virtual_input::MINIMAL_US_EVDEV_XKB_KEYMAP;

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
}
