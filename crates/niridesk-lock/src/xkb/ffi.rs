//! Raw `libxkbcommon` C ABI types, constants, and `extern "C"` declarations (zero `bindgen`).
//!
//! - **What this file owns**: `XKB_*` constants, opaque `#[repr(C)]` handles, and `extern "C"`
//!   bindings matching `/usr/include/xkbcommon/xkbcommon.h` on `x86_64` Linux.
//! - **Does NOT own**: RAII ownership or key translation (`state.rs`, `compose_and_layout.rs`).

use std::ffi::{c_char, c_int, c_uint};

pub(super) const XKB_CONTEXT_NO_FLAGS: c_uint = 0;
pub(super) const XKB_KEYMAP_COMPILE_NO_FLAGS: c_uint = 0;
pub(super) const XKB_KEYMAP_FORMAT_TEXT_V1: c_uint = 1;

pub(super) const XKB_KEY_UP: c_uint = 0;
pub(super) const XKB_KEY_DOWN: c_uint = 1;

pub(super) const XKB_STATE_MODS_EFFECTIVE: c_uint = 1 << 3;
pub(super) const XKB_STATE_LAYOUT_EFFECTIVE: c_uint = 1 << 7;

pub(super) const XKB_KEY_BACKSPACE: u32 = 0xff08;
pub(super) const XKB_KEY_RETURN: u32 = 0xff0d;
pub(super) const XKB_KEY_ESCAPE: u32 = 0xff1b;
pub(super) const XKB_KEY_KP_ENTER: u32 = 0xff8d;
pub(super) const XKB_KEY_UPPER_U: u32 = 0x0055;
pub(super) const XKB_KEY_LOWER_U: u32 = 0x0075;
pub(super) const XKB_KEY_XF86_AUDIO_PLAY: u32 = 0x1008_ff14;
pub(super) const XKB_KEY_XF86_AUDIO_PREV: u32 = 0x1008_ff16;
pub(super) const XKB_KEY_XF86_AUDIO_NEXT: u32 = 0x1008_ff17;
pub(super) const XKB_KEY_XF86_AUDIO_PAUSE: u32 = 0x1008_ff31;

pub(super) const XKB_COMPOSE_COMPILE_NO_FLAGS: c_uint = 0;
pub(super) const XKB_COMPOSE_FORMAT_TEXT_V1: c_uint = 1;
pub(super) const XKB_COMPOSE_COMPOSING: c_uint = 1;
pub(super) const XKB_COMPOSE_COMPOSED: c_uint = 2;
pub(super) const XKB_COMPOSE_CANCELLED: c_uint = 3;
pub(super) const XKB_COMPOSE_FEED_ACCEPTED: c_uint = 1;

#[repr(C)]
pub(super) struct xkb_context {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct xkb_keymap {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct xkb_state {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct xkb_compose_table {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct xkb_compose_state {
    _private: [u8; 0],
}

#[repr(C)]
pub(super) struct xkb_rule_names {
    pub rules: *const c_char,
    pub model: *const c_char,
    pub layout: *const c_char,
    pub variant: *const c_char,
    pub options: *const c_char,
}

// SAFETY: Declarations match `/usr/include/xkbcommon/xkbcommon.h` ABI on x86_64 Linux.
unsafe extern "C" {
    pub(super) fn xkb_context_new(flags: c_uint) -> *mut xkb_context;
    pub(super) fn xkb_context_unref(context: *mut xkb_context);

    pub(super) fn xkb_keymap_new_from_buffer(
        context: *mut xkb_context,
        buffer: *const c_char,
        length: usize,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_keymap;

    pub(super) fn xkb_keymap_new_from_names2(
        context: *mut xkb_context,
        names: *const xkb_rule_names,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_keymap;

    pub(super) fn xkb_keymap_unref(keymap: *mut xkb_keymap);
    pub(super) fn xkb_keymap_num_layouts(keymap: *const xkb_keymap) -> c_uint;
    pub(super) fn xkb_keymap_layout_get_name(keymap: *const xkb_keymap, idx: c_uint)
    -> *const c_char;

    pub(super) fn xkb_state_new(keymap: *mut xkb_keymap) -> *mut xkb_state;
    pub(super) fn xkb_state_unref(state: *mut xkb_state);
    pub(super) fn xkb_state_layout_index_is_active(
        state: *mut xkb_state,
        idx: c_uint,
        component_type: c_uint,
    ) -> c_int;

    pub(super) fn xkb_state_update_mask(
        state: *mut xkb_state,
        depressed_mods: u32,
        latched_mods: u32,
        locked_mods: u32,
        depressed_layout: u32,
        latched_layout: u32,
        locked_layout: u32,
    ) -> c_uint;

    pub(super) fn xkb_state_update_key(
        state: *mut xkb_state,
        key: u32,
        direction: c_uint,
    ) -> c_uint;
    pub(super) fn xkb_state_key_get_one_sym(state: *mut xkb_state, key: u32) -> u32;
    pub(super) fn xkb_state_key_get_utf8(
        state: *mut xkb_state,
        key: u32,
        buffer: *mut c_char,
        size: usize,
    ) -> c_int;
    pub(super) fn xkb_state_mod_name_is_active(
        state: *mut xkb_state,
        name: *const c_char,
        component_type: c_uint,
    ) -> c_int;
    pub(super) fn xkb_state_led_name_is_active(state: *mut xkb_state, name: *const c_char)
    -> c_int;

    pub(super) fn xkb_compose_table_new_from_locale(
        context: *mut xkb_context,
        locale: *const c_char,
        flags: c_uint,
    ) -> *mut xkb_compose_table;
    pub(super) fn xkb_compose_table_new_from_buffer(
        context: *mut xkb_context,
        buffer: *const c_char,
        length: usize,
        locale: *const c_char,
        format: c_uint,
        flags: c_uint,
    ) -> *mut xkb_compose_table;
    pub(super) fn xkb_compose_table_unref(table: *mut xkb_compose_table);

    pub(super) fn xkb_compose_state_new(
        table: *mut xkb_compose_table,
        flags: c_uint,
    ) -> *mut xkb_compose_state;
    pub(super) fn xkb_compose_state_unref(state: *mut xkb_compose_state);
    pub(super) fn xkb_compose_state_reset(state: *mut xkb_compose_state);
    pub(super) fn xkb_compose_state_feed(state: *mut xkb_compose_state, keysym: u32) -> c_uint;
    pub(super) fn xkb_compose_state_get_status(state: *mut xkb_compose_state) -> c_uint;
    pub(super) fn xkb_compose_state_get_utf8(
        state: *mut xkb_compose_state,
        buffer: *mut c_char,
        size: usize,
    ) -> c_int;
}
