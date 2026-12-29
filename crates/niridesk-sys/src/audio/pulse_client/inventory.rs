//! Bounded native inventory. Pair each public row with immutable routing
//! metadata from the same callback. Failed or partial enumeration must
//! not authorize a write against a guessed default or reused stream ID.

use super::sanitize::{MAX_AUDIO_DESC_CHARS, MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::session::{PulseSession, cstr_opt, device_name, proplist_get};
use crate::audio::pulse_ffi::*;
use crate::audio::{
    AudioError, SinkInfo, SinkInputInfo, SourceInfo,
    routing::{Levels, Playback},
};
use std::{
    collections::BTreeMap,
    ffi::{c_int, c_void},
};

type Inventory<T, M> = (Vec<T>, BTreeMap<u32, M>);
struct Batch<T, M> {
    ml: *mut PaThreadedMainloop,
    items: Vec<T>,
    meta: BTreeMap<u32, M>,
    failed: bool,
    done: bool,
}
impl<T, M> Batch<T, M> {
    fn finish(self) -> Result<Inventory<T, M>, AudioError> {
        if self.failed || !self.done || self.items.len() != self.meta.len() {
            return Err(AudioError::CommandFailed(
                "incomplete audio inventory".into(),
            ));
        }
        Ok((self.items, self.meta))
    }
}

impl PulseSession {
    pub(in crate::audio) fn list_sinks_internal(
        &self,
        default_sink: Option<&str>,
    ) -> Result<Inventory<SinkInfo, Levels>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `Batch<SinkInfo,Levels>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `libpulse` guarantees all nested
            // pointers/strings inside `PaSinkInfo` remain valid for this callback invocation.
            unsafe {
                let st = &mut *(userdata as *mut Batch<SinkInfo, Levels>);
                if eol != 0 || info.is_null() {
                    st.failed |= eol <= 0;
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                if st.failed || st.items.len() >= 4096 {
                    st.failed = true;
                    return;
                }
                let i = &*info;
                let Some(name) = device_name(i.name) else {
                    st.failed = true;
                    return;
                };
                {
                    let desc = cstr_opt(i.description)
                        .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                        .or_else(|| sanitize_audio_text(&name, MAX_AUDIO_DESC_CHARS))
                        .unwrap_or_default();
                    let icon_name = proplist_get(i.proplist, c"device.icon_name")
                        .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                    let active_port = if i.active_port.is_null() {
                        None
                    } else {
                        cstr_opt((*i.active_port).name)
                            .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS))
                    };
                    let state = match i.state {
                        PA_SINK_RUNNING => "RUNNING",
                        PA_SINK_IDLE => "IDLE",
                        PA_SINK_SUSPENDED => "SUSPENDED",
                        _ => "UNKNOWN",
                    }
                    .to_string();
                    let avg = cvolume_avg_safe(&i.volume);
                    if st.meta.insert(i.index, Levels::from(&i.volume)).is_some() {
                        st.failed = true;
                        return;
                    }
                    st.items.push(SinkInfo {
                        index: i.index,
                        name,
                        description: desc,
                        volume_percent: pa_volume_to_percent(avg),
                        muted: i.mute != 0,
                        is_default: false,
                        icon_name,
                        active_port,
                        state,
                    });
                }
            }
        }

        let mut st = Batch::<SinkInfo, Levels> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
            meta: BTreeMap::new(),
            failed: false,
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_sink_info_list`; `st` outlives `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_sink_info_list(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        for s in &mut st.items {
            s.is_default = default_sink.is_some_and(|d| d == s.name);
        }
        st.finish()
    }

    pub(in crate::audio) fn list_sources_internal(
        &self,
        default_source: Option<&str>,
    ) -> Result<Inventory<SourceInfo, Levels>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `Batch<SourceInfo,Levels>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSourceInfo` and its strings are valid.
            unsafe {
                let st = &mut *(userdata as *mut Batch<SourceInfo, Levels>);
                if eol != 0 || info.is_null() {
                    st.failed |= eol <= 0;
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                if st.failed || st.items.len() >= 4096 {
                    st.failed = true;
                    return;
                }
                let i = &*info;
                let Some(name) = device_name(i.name) else {
                    st.failed = true;
                    return;
                };
                {
                    let desc = cstr_opt(i.description)
                        .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                        .or_else(|| sanitize_audio_text(&name, MAX_AUDIO_DESC_CHARS))
                        .unwrap_or_default();
                    let dev_class = proplist_get(i.proplist, c"device.class");
                    let is_monitor = name.ends_with(".monitor")
                        || i.monitor_of_sink != PA_INVALID_INDEX
                        || dev_class.as_deref() == Some("monitor");
                    let icon_name = proplist_get(i.proplist, c"device.icon_name")
                        .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                    let avg = cvolume_avg_safe(&i.volume);
                    if st.meta.insert(i.index, Levels::from(&i.volume)).is_some() {
                        st.failed = true;
                        return;
                    }
                    st.items.push(SourceInfo {
                        index: i.index,
                        name,
                        description: desc,
                        volume_percent: pa_volume_to_percent(avg),
                        muted: i.mute != 0,
                        is_default: false,
                        is_monitor,
                        icon_name,
                    });
                }
            }
        }

        let mut st = Batch::<SourceInfo, Levels> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
            meta: BTreeMap::new(),
            failed: false,
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_source_info_list`; `st` outlives `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op =
                pa_context_get_source_info_list(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        for s in &mut st.items {
            s.is_default = default_source.is_some_and(|d| d == s.name);
        }
        st.finish()
    }

    pub(in crate::audio) fn list_sink_inputs_internal(
        &self,
    ) -> Result<Inventory<SinkInputInfo, Playback>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInputInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `Batch<SinkInputInfo,Playback>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSinkInputInfo` and its proplist are valid.
            unsafe {
                let st = &mut *(userdata as *mut Batch<SinkInputInfo, Playback>);
                if eol != 0 || info.is_null() {
                    st.failed |= eol <= 0;
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                if st.failed || st.items.len() >= 4096 {
                    st.failed = true;
                    return;
                }
                let i = &*info;
                let binary_name = proplist_get(i.proplist, c"application.process.binary")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                let app_name = proplist_get(i.proplist, c"application.name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                    .or_else(|| binary_name.clone())
                    .unwrap_or_default();
                let media_name = proplist_get(i.proplist, c"media.name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS));
                let icon_name = proplist_get(i.proplist, c"application.icon_name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS))
                    .or_else(|| {
                        proplist_get(i.proplist, c"media.icon_name")
                            .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS))
                    });
                let pid = proplist_get(i.proplist, c"application.process.id")
                    .and_then(|s| s.parse::<u32>().ok());
                // Per libpulse/introspect.h, `i.volume` is unspecified when `has_volume == 0`.
                let volume_percent = if i.has_volume != 0 {
                    pa_volume_to_percent(cvolume_avg_safe(&i.volume))
                } else {
                    100
                };
                if st
                    .meta
                    .insert(
                        i.index,
                        Playback::new(
                            st.items.len(),
                            i.client,
                            proplist_get(i.proplist, c"object.serial")
                                .and_then(|s| s.parse::<u64>().ok()),
                            i.volume_writable != 0 && i.has_volume != 0,
                            if i.has_volume != 0 {
                                Some(&i.volume)
                            } else {
                                None
                            },
                        ),
                    )
                    .is_some()
                {
                    st.failed = true;
                    return;
                }
                st.items.push(SinkInputInfo {
                    index: i.index,
                    sink_index: i.sink,
                    app_name,
                    binary_name,
                    media_name,
                    icon_name,
                    pid,
                    volume_percent,
                    muted: i.mute != 0,
                    corked: i.corked != 0,
                });
            }
        }

        let mut st = Batch::<SinkInputInfo, Playback> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
            meta: BTreeMap::new(),
            failed: false,
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_sink_input_info_list`; `st` outlives `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op =
                pa_context_get_sink_input_info_list(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        st.finish()
    }
}
