//! Non-blocking `mpv_wait_event(handle, 0.0)` drainer translating `libmpv` events into
//! [`MpvEvent`] with bounded `playlist_entry_id -> path` attribution.
//!
//! - **What this file owns**: `MpvPlayer::poll_events`.
//! - **Does NOT own**: Handle creation (`lifecycle.rs`) or async commands (`controls_render.rs`).

use std::ffi::{CStr, c_char};
use std::sync::atomic::Ordering;

use crate::ffi::mpv;

use super::lifecycle::MpvPlayer;
use super::types::{
    MpvEvent, USERDATA_HWDEC_CURRENT, USERDATA_VIDEO_HEIGHT, USERDATA_VIDEO_WIDTH,
    track_entry_path,
};

impl MpvPlayer {
    /// Drain all queued `libmpv` events non-blockingly (`timeout = 0.0`, render-thread safe).
    pub fn poll_events(&mut self) -> Vec<MpvEvent> {
        self.callbacks.event_pending.store(false, Ordering::Release);
        let mut out = Vec::new();

        loop {
            // SAFETY: `mpv_wait_event(handle, 0.0)` is non-blocking and render-thread safe.
            let ev_ptr = unsafe { mpv::mpv_wait_event(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            // SAFETY: `mpv_wait_event` returns a valid pointer until the next call.
            let ev = unsafe { *ev_ptr };
            match ev.event_id {
                mpv::MPV_EVENT_NONE => break,
                mpv::MPV_EVENT_SHUTDOWN => {
                    out.push(MpvEvent::Shutdown);
                    break;
                }
                mpv::MPV_EVENT_START_FILE => {
                    if !ev.data.is_null() {
                        // SAFETY: For `MPV_EVENT_START_FILE`, `data` points to `mpv_event_start_file`.
                        let start = unsafe { *(ev.data.cast::<mpv::mpv_event_start_file>()) };
                        let entry_id = start.playlist_entry_id;
                        self.active_entry_id = Some(entry_id);
                        if let Some(p) = self
                            .pending_load_paths
                            .pop_front()
                            .or_else(|| self.current_path.clone())
                        {
                            track_entry_path(
                                &mut self.entry_paths,
                                entry_id,
                                p,
                                self.active_entry_id,
                            );
                        }
                    }
                }
                mpv::MPV_EVENT_FILE_LOADED => {
                    let loaded_path = self
                        .active_entry_id
                        .and_then(|id| self.entry_paths.get(&id).cloned())
                        .or_else(|| self.current_path.clone());
                    out.push(MpvEvent::FileLoaded { path: loaded_path });
                }
                mpv::MPV_EVENT_VIDEO_RECONFIG => {
                    out.push(MpvEvent::VideoReconfig {
                        width: self.video_width,
                        height: self.video_height,
                    });
                }
                mpv::MPV_EVENT_PLAYBACK_RESTART => {
                    out.push(MpvEvent::PlaybackRestart);
                }
                mpv::MPV_EVENT_END_FILE => {
                    if !ev.data.is_null() {
                        // SAFETY: For `MPV_EVENT_END_FILE`, `data` points to `mpv_event_end_file`.
                        let end = unsafe { *(ev.data.cast::<mpv::mpv_event_end_file>()) };
                        let ended_path = self
                            .entry_paths
                            .remove(&end.playlist_entry_id)
                            .or_else(|| self.current_path.clone());
                        let is_stale_replaced = !self.pending_load_paths.is_empty()
                            || self
                                .active_entry_id
                                .is_some_and(|active| active != end.playlist_entry_id);
                        match end.reason {
                            mpv::MPV_END_FILE_REASON_EOF if !is_stale_replaced => {
                                out.push(MpvEvent::EndFileEof { path: ended_path });
                            }
                            mpv::MPV_END_FILE_REASON_ERROR if !is_stale_replaced => {
                                out.push(MpvEvent::EndFileError {
                                    path: ended_path,
                                    error: mpv::error_string(end.error),
                                });
                            }
                            _ => {
                                // STOP / QUIT / REDIRECT or superseded entry: NOT a natural EOF.
                            }
                        }
                    }
                }
                mpv::MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                    // SAFETY: For `MPV_EVENT_PROPERTY_CHANGE`, `data` points to `mpv_event_property`.
                    let prop = unsafe { *(ev.data.cast::<mpv::mpv_event_property>()) };
                    match ev.reply_userdata {
                        USERDATA_HWDEC_CURRENT => {
                            let next = if prop.format == mpv::MPV_FORMAT_STRING
                                && !prop.data.is_null()
                            {
                                // SAFETY: `MPV_FORMAT_STRING` property data is `*const *const c_char`.
                                let c_str_ptr = unsafe { *(prop.data.cast::<*const c_char>()) };
                                if c_str_ptr.is_null() {
                                    None
                                } else {
                                    // SAFETY: Valid NUL-terminated string from mpv.
                                    let s = unsafe { CStr::from_ptr(c_str_ptr) }
                                        .to_string_lossy()
                                        .into_owned();
                                    if s.is_empty() || s == "no" {
                                        None
                                    } else {
                                        Some(s)
                                    }
                                }
                            } else {
                                None
                            };
                            self.active_hwdec = next.clone();
                            out.push(MpvEvent::HwdecChanged(next));
                        }
                        USERDATA_VIDEO_WIDTH
                            if prop.format == mpv::MPV_FORMAT_INT64 && !prop.data.is_null() =>
                        {
                            // SAFETY: `MPV_FORMAT_INT64` property data is `*const i64`.
                            let val = unsafe { *(prop.data.cast::<i64>()) };
                            self.video_width = u32::try_from(val).ok().filter(|&v| v > 0);
                            out.push(MpvEvent::VideoReconfig {
                                width: self.video_width,
                                height: self.video_height,
                            });
                        }
                        USERDATA_VIDEO_HEIGHT
                            if prop.format == mpv::MPV_FORMAT_INT64 && !prop.data.is_null() =>
                        {
                            // SAFETY: `MPV_FORMAT_INT64` property data is `*const i64`.
                            let val = unsafe { *(prop.data.cast::<i64>()) };
                            self.video_height = u32::try_from(val).ok().filter(|&v| v > 0);
                            out.push(MpvEvent::VideoReconfig {
                                width: self.video_width,
                                height: self.video_height,
                            });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        out
    }
}
