//! `libpulse` enumeration callbacks for sinks, sources, sink inputs, volume metadata, and cards.
//!
//! What this file owns:
//! - Safe callback adapters populating `SinkInfo`, `SourceInfo`, `SinkInputInfo`, volume meta,
//!   and `AudioCardInfo` (with `MAX_CARD_PROFILES = 256` guarding `profiles2` pointer walks).
//! - Pure testable [`classify_card_bus`] mapping card names/properties to [`AudioCardBus`].
//!
//! What this file does NOT own: session connect/Drop or `wait_op_locked` (`session.rs`).

use std::ffi::{c_int, c_void};

use super::sanitize::{MAX_AUDIO_DESC_CHARS, MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::session::{CollectState, PulseSession, cstr_opt, cstr_to_string, cstring_checked, proplist_get};
use crate::audio::pulse_ffi::*;
use crate::audio::{AudioError, SinkInfo, SinkInputInfo, SourceInfo};
use crate::audio_profiles::{AudioCardBus, AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind};

/// Defensive ceiling preventing malformed/unterminated `profiles2` arrays from looping unbounded.
const MAX_CARD_PROFILES: usize = 256;

/// Classify a PulseAudio/PipeWire card into its primary hardware bus category.
pub(super) fn classify_card_bus(card_name: &str, bus_prop: &str, description: &str) -> AudioCardBus {
    let desc_low = description.to_ascii_lowercase();
    if card_name.starts_with("bluez_card.") || bus_prop.eq_ignore_ascii_case("bluetooth") {
        AudioCardBus::Bluetooth
    } else if bus_prop.eq_ignore_ascii_case("usb") {
        AudioCardBus::Usb
    } else if desc_low.contains("hdmi") || desc_low.contains("displayport") {
        AudioCardBus::HdmiDisplayPort
    } else if bus_prop.eq_ignore_ascii_case("pci") {
        AudioCardBus::Pci
    } else {
        AudioCardBus::Other
    }
}

impl PulseSession {
    pub(in crate::audio) fn list_sinks_internal(
        &self,
        default_sink: Option<&str>,
    ) -> Result<Vec<SinkInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<SinkInfo>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `libpulse` guarantees all nested
            // pointers/strings inside `PaSinkInfo` remain valid for this callback invocation.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<SinkInfo>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let name = cstr_to_string(i.name);
                if !name.is_empty() {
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

        let mut st = CollectState::<SinkInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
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
        Ok(st.items)
    }

    pub(in crate::audio) fn list_sources_internal(
        &self,
        default_source: Option<&str>,
    ) -> Result<Vec<SourceInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<SourceInfo>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSourceInfo` and its strings are valid.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<SourceInfo>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let name = cstr_to_string(i.name);
                if !name.is_empty() {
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

        let mut st = CollectState::<SourceInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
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
        Ok(st.items)
    }

    pub(in crate::audio) fn list_sink_inputs_internal(&self) -> Result<Vec<SinkInputInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInputInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<SinkInputInfo>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSinkInputInfo` and its proplist are valid.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<SinkInputInfo>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let binary_name = proplist_get(i.proplist, c"application.process.binary")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                let app_name = proplist_get(i.proplist, c"application.name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                    .or_else(|| binary_name.clone())
                    .unwrap_or_else(|| format!("Stream #{}", i.index));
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

        let mut st = CollectState::<SinkInputInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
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
        Ok(st.items)
    }

    pub(in crate::audio) fn sink_volume_meta(
        &self,
        name: &str,
    ) -> Result<(u8, u16, bool), AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<(u8, u16, bool)>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSinkInfo` is valid for this callback.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<(u8, u16, bool)>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let avg = cvolume_avg_safe(&i.volume);
                st.items.push((
                    i.volume.channels.clamp(1, PA_CHANNELS_MAX as u8),
                    pa_volume_to_percent(avg),
                    i.mute != 0,
                ));
            }
        }

        let name_c = cstring_checked(name, "sink_name")?;
        let mut st = CollectState::<(u8, u16, bool)> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_sink_info_by_name`; `name_c` and `st` outlive `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_sink_info_by_name(
                self.ctx,
                name_c.as_ptr(),
                cb,
                &mut st as *mut _ as *mut c_void,
            );
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        st.items
            .into_iter()
            .next()
            .ok_or_else(|| AudioError::CommandFailed(format!("sink '{name}' not found")))
    }

    pub(in crate::audio) fn source_volume_meta(
        &self,
        name: &str,
    ) -> Result<(u8, u16, bool), AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<(u8, u16, bool)>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaSourceInfo` is valid for this callback.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<(u8, u16, bool)>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let avg = cvolume_avg_safe(&i.volume);
                st.items.push((
                    i.volume.channels.clamp(1, PA_CHANNELS_MAX as u8),
                    pa_volume_to_percent(avg),
                    i.mute != 0,
                ));
            }
        }

        let name_c = cstring_checked(name, "source_name")?;
        let mut st = CollectState::<(u8, u16, bool)> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_source_info_by_name`; `name_c` and `st` outlive `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_source_info_by_name(
                self.ctx,
                name_c.as_ptr(),
                cb,
                &mut st as *mut _ as *mut c_void,
            );
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        st.items
            .into_iter()
            .next()
            .ok_or_else(|| AudioError::CommandFailed(format!("source '{name}' not found")))
    }

    pub(crate) fn list_cards(&self) -> Result<Vec<AudioCardInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaCardInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `CollectState<AudioCardInfo>` alive until `wait_op_locked`
            // finishes; when `eol == 0` and `info` is non-null, `PaCardInfo`, its proplist, and the
            // NULL-terminated `profiles2` pointer array are guaranteed valid for this callback invocation.
            unsafe {
                let st = &mut *(userdata as *mut CollectState<AudioCardInfo>);
                if eol != 0 || info.is_null() {
                    st.done = true;
                    pa_threaded_mainloop_signal(st.ml, 0);
                    return;
                }
                let i = &*info;
                let name = cstr_to_string(i.name);
                if name.is_empty() {
                    return;
                }
                let driver = sanitize_audio_text(&cstr_to_string(i.driver), MAX_AUDIO_META_CHARS)
                    .unwrap_or_default();
                let description = proplist_get(i.proplist, c"device.description")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                    .or_else(|| {
                        proplist_get(i.proplist, c"device.product.name")
                            .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                    })
                    .or_else(|| sanitize_audio_text(&name, MAX_AUDIO_DESC_CHARS))
                    .unwrap_or_default();
                let bus_raw = proplist_get(i.proplist, c"device.bus")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                let bus_prop = bus_raw.as_deref().unwrap_or("");
                let icon_name = proplist_get(i.proplist, c"device.icon_name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                let bluetooth_address = if name.starts_with("bluez_card.") {
                    proplist_get(i.proplist, c"device.string")
                        .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS))
                } else {
                    None
                };
                let bus = classify_card_bus(&name, bus_prop, &description);
                let active_profile = if i.active_profile2.is_null() {
                    None
                } else {
                    cstr_opt((*i.active_profile2).name)
                };
                let mut profiles = Vec::new();
                if !i.profiles2.is_null() {
                    let mut p_ptr = i.profiles2;
                    let mut walked = 0usize;
                    while walked < MAX_CARD_PROFILES && !(*p_ptr).is_null() {
                        let p = &*(*p_ptr);
                        let pname = cstr_to_string(p.name);
                        if !pname.is_empty() && pname != "off" {
                            let pdesc = cstr_opt(p.description)
                                .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                                .or_else(|| sanitize_audio_text(&pname, MAX_AUDIO_DESC_CHARS))
                                .unwrap_or_default();
                            let active = active_profile.as_deref() == Some(pname.as_str());
                            let bluetooth_codec = if bus == AudioCardBus::Bluetooth {
                                BluetoothCodecKind::from_profile_name(&pname)
                            } else {
                                None
                            };
                            profiles.push(AudioCardProfileInfo {
                                name: pname,
                                description: pdesc,
                                sinks: p.n_sinks,
                                sources: p.n_sources,
                                priority: p.priority,
                                available: p.available != 0,
                                active,
                                bluetooth_codec,
                            });
                        }
                        p_ptr = p_ptr.add(1);
                        walked += 1;
                    }
                }
                profiles
                    .sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.name.cmp(&b.name)));
                st.items.push(AudioCardInfo {
                    index: i.index,
                    name,
                    description,
                    driver,
                    bus,
                    bus_raw,
                    icon_name,
                    active_profile,
                    bluetooth_address,
                    profiles,
                });
            }
        }

        let mut st = CollectState::<AudioCardInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
        // SAFETY: Lock mainloop before issuing and awaiting `pa_context_get_card_info_list`; `st` outlives `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_card_info_list(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        Ok(st.items)
    }
}
