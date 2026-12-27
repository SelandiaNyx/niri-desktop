//! Dead-key XKB Compose table/state handling and condensed multi-layout indicator formatting.
//!
//! - **What this file owns**: `init_compose_for_locale`, `load_compose_from_buffer`,
//!   `has_compose_state`, `reset_compose`, `feed_compose_keysym`, `active_layout_short_name`,
//!   and `condense_xkb_layout_name`.
//! - **Does NOT own**: Core keymap loading, modifiers, or `Drop` (`state.rs`).

use std::ffi::{CStr, CString, c_char};
use std::ptr::NonNull;

use niridesk_design::tokens::is_bidi_format_char;

use crate::security::volatile_zeroize;

use super::ffi::{
    XKB_COMPOSE_CANCELLED, XKB_COMPOSE_COMPILE_NO_FLAGS, XKB_COMPOSE_COMPOSED,
    XKB_COMPOSE_COMPOSING, XKB_COMPOSE_FEED_ACCEPTED, XKB_COMPOSE_FORMAT_TEXT_V1,
    XKB_STATE_LAYOUT_EFFECTIVE, xkb_compose_state_feed, xkb_compose_state_get_status,
    xkb_compose_state_get_utf8, xkb_compose_state_new, xkb_compose_state_reset,
    xkb_compose_state_unref, xkb_compose_table, xkb_compose_table_new_from_buffer,
    xkb_compose_table_new_from_locale, xkb_compose_table_unref, xkb_keymap_layout_get_name,
    xkb_keymap_num_layouts, xkb_state_layout_index_is_active,
};
use super::state::{KeyPressAction, XkbKeyboardState};

impl XkbKeyboardState {
    pub(super) fn init_compose_for_locale(&mut self) {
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

    pub(super) fn feed_compose_keysym(&mut self, keysym: u32) -> Option<KeyPressAction> {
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
