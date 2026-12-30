//! Public error/event/config types, pinned wakeup callbacks, and bounded entry-path cache
//! helpers for [`super::MpvPlayer`].
//!
//! - **What this file owns**: [`MpvError`], [`MpvEvent`], [`MpvInitConfig`], `MpvCallbackState`,
//!   C callbacks (`on_mpv_wakeup`, `on_mpv_render_update`, `mpv_get_proc_address`), `USERDATA_*`
//!   constants, and [`track_entry_path`].
//! - **Does NOT own**: `libmpv` handle creation/teardown (`lifecycle.rs`), async control commands
//!   (`controls_render.rs`), or event draining (`events.rs`).

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

use crate::ffi::mpv;
use crate::ffi::resolve_gl_proc_address;

pub(super) const USERDATA_HWDEC_CURRENT: u64 = 1;
pub(super) const USERDATA_VIDEO_WIDTH: u64 = 2;
pub(super) const USERDATA_VIDEO_HEIGHT: u64 = 3;

/// Upper bound on queued `loadfile` paths waiting for `MPV_EVENT_START_FILE`.
pub(super) const MAX_PENDING_LOAD_PATHS: usize = 64;

/// Upper bound on tracked `playlist_entry_id -> path` entries.
pub(super) const MAX_TRACKED_ENTRY_PATHS: usize = 64;

/// Record `entry_id -> path` while bounding `map` to [`MAX_TRACKED_ENTRY_PATHS`], evicting the
/// smallest entry ID other than `active_entry_id` when full.
pub(super) fn track_entry_path(
    map: &mut HashMap<i64, String>,
    entry_id: i64,
    path: String,
    active_entry_id: Option<i64>,
) {
    if map.len() >= MAX_TRACKED_ENTRY_PATHS && !map.contains_key(&entry_id) {
        let evict_id = map
            .keys()
            .copied()
            .filter(|&k| Some(k) != active_entry_id)
            .min()
            .or_else(|| map.keys().copied().min());
        if let Some(old_id) = evict_id {
            map.remove(&old_id);
        }
    }
    map.insert(entry_id, path);
}

#[derive(Debug, Error)]
pub enum MpvError {
    #[error("mpv_create() returned NULL")]
    CreateFailed,

    #[error("mpv error in {op}: {message} (code {code})")]
    Api {
        op: &'static str,
        code: c_int,
        message: String,
    },

    #[error("string parameter contains interior NUL byte")]
    InvalidString,
}

impl MpvError {
    pub(super) fn from_code(op: &'static str, code: c_int) -> Self {
        Self::Api {
            op,
            code,
            message: mpv::error_string(code),
        }
    }
}

/// High-level events translated from `mpv_wait_event(ctx, 0.0)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpvEvent {
    FileLoaded { path: Option<String> },
    VideoReconfig { width: Option<u32>, height: Option<u32> },
    PlaybackRestart,
    /// Native `MPV_EVENT_END_FILE` with `MPV_END_FILE_REASON_EOF` (natural video completion).
    EndFileEof { path: Option<String> },
    /// Playback failed with a concrete libmpv error.
    EndFileError { path: Option<String>, error: String },
    /// Active hardware decoder changed (`hwdec-current`).
    HwdecChanged(Option<String>),
    Shutdown,
}

/// Heap-pinned atomic flags & wakeup pipe shared with libmpv callbacks.
pub(super) struct MpvCallbackState {
    pub render_update_pending: AtomicBool,
    pub event_pending: AtomicBool,
    pub wakeup_fd: Option<RawFd>,
}

impl MpvCallbackState {
    fn poke_pipe(&self) {
        if let Some(fd) = self.wakeup_fd {
            let byte = [1_u8];
            // SAFETY: Non-blocking 1-byte write to the daemon wakeup pipe.
            unsafe {
                let _ = libc::write(fd, byte.as_ptr().cast::<c_void>(), 1);
            }
        }
    }
}

pub(super) unsafe extern "C" fn on_mpv_wakeup(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the pinned `MpvCallbackState` alive for the handle's lifetime.
    let state = unsafe { &*(userdata.cast::<MpvCallbackState>()) };
    state.event_pending.store(true, Ordering::Release);
    state.poke_pipe();
}

pub(super) unsafe extern "C" fn on_mpv_render_update(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to the pinned `MpvCallbackState` alive for the render context's lifetime.
    let state = unsafe { &*(userdata.cast::<MpvCallbackState>()) };
    state.render_update_pending.store(true, Ordering::Release);
    state.poke_pipe();
}

pub(super) unsafe extern "C" fn mpv_get_proc_address(
    ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    // SAFETY: `ctx` is our `libGLESv2` dlopen handle (may be NULL) and `name` is NUL-terminated.
    unsafe { resolve_gl_proc_address(ctx, name) }
}

/// Configuration for initializing an [`super::MpvPlayer`].
#[derive(Debug, Clone)]
pub struct MpvInitConfig {
    pub hwdec: String,
    /// Bind libmpv to the null output throughout this player's lifetime.
    /// Used for headless probes and non-speaking managed video outputs.
    pub headless_audio_null: bool,
    pub muted: bool,
    pub volume: u8,
    pub speed: f64,
    pub finite_playback: bool,
}

impl Default for MpvInitConfig {
    fn default() -> Self {
        Self {
            hwdec: "vaapi".to_string(),
            headless_audio_null: false,
            muted: false,
            volume: 100,
            speed: 1.0,
            finite_playback: false,
        }
    }
}
