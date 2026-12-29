//! `libpulse` card enumeration and profile metadata callbacks.
//!
//! What this file owns:
//! - Safe callback adapters populating `AudioCardInfo` (with `MAX_CARD_PROFILES = 256` guarding `profiles2` pointer walks).
//! - Pure testable [`classify_card_bus`] mapping card names/properties to [`AudioCardBus`].
//!
//! What this file does NOT own: session connect/Drop or `wait_op_locked` (`session.rs`).

use std::ffi::{CStr, c_int, c_void};

use super::sanitize::{MAX_AUDIO_DESC_CHARS, MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::session::{CollectState, PulseSession, cstr_opt, cstr_to_string, proplist_get};
use crate::audio::pulse_ffi::*;
use crate::audio::AudioError;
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

/// Resolve card description, bus, and BT-gated address matching `audio_profiles::cards::parse`.
pub(super) fn resolve_card_meta(
    name: &str,
    bus_prop: &str,
    mut get: impl FnMut(&CStr) -> Option<String>,
) -> (String, AudioCardBus, Option<String>) {
    let mut first = |keys: &[&CStr], max: usize| {
        keys.iter().find_map(|k| get(k).and_then(|s| sanitize_audio_text(&s, max)))
    };
    let description = first(
        &[c"device.description", c"device.product.name", c"device.nick", c"alsa.card_name"],
        MAX_AUDIO_DESC_CHARS,
    )
    .or_else(|| sanitize_audio_text(name, MAX_AUDIO_DESC_CHARS))
    .unwrap_or_default();
    let bus = classify_card_bus(name, bus_prop, &description);
    let bt_addr = (bus == AudioCardBus::Bluetooth)
        .then(|| first(&[c"api.bluez5.address", c"device.string"], MAX_AUDIO_META_CHARS))
        .flatten();
    (description, bus, bt_addr)
}

impl PulseSession {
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
                let bus_raw = proplist_get(i.proplist, c"device.bus")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                let icon_name = proplist_get(i.proplist, c"device.icon_name")
                    .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
                // Outer `unsafe` covers `proplist_get`; `i.proplist` stays valid during this callback.
                let (description, bus, bluetooth_address) = resolve_card_meta(
                    &name,
                    bus_raw.as_deref().unwrap_or(""),
                    |k| proplist_get(i.proplist, k),
                );
                let active_profile = (!i.active_profile2.is_null())
                    .then(|| cstr_opt((*i.active_profile2).name))
                    .flatten();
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
                            let bluetooth_codec = (bus == AudioCardBus::Bluetooth)
                                .then(|| BluetoothCodecKind::from_profile_name(&pname))
                                .flatten();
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
                profiles.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.name.cmp(&b.name)));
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

        let mut st = CollectState::<AudioCardInfo> { ml: self.ml, done: false, items: Vec::new() };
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
