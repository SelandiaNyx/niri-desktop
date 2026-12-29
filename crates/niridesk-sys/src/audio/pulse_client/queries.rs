//! `libpulse` card enumeration and profile metadata callbacks.
//!
//! What this file owns:
//! - Safe callback adapters populating `AudioCardInfo` (with `MAX_CARD_PROFILES = 256` guarding `profiles2` pointer walks).
//! - Pure testable [`classify_card_bus`] mapping card names/properties to [`AudioCardBus`].
//!
//! What this file does NOT own: session connect/Drop or `wait_op_locked` (`session.rs`).

use std::ffi::{CStr, c_int, c_void};

use super::sanitize::{MAX_AUDIO_DESC_CHARS, MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::session::{PulseSession, device_name};
use crate::audio::pulse_ffi::*;
use crate::audio_profiles::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind, CardIdentity, Catalog,
    ProfileIssue,
};

/// Defensive ceiling preventing malformed/unterminated `profiles2` arrays from looping unbounded.
const MAX_CARD_PROFILES: usize = 256;
const MAX_CARDS: usize = 64;
const MAX_PROFILES: usize = 1024;

/// Classify a PulseAudio/PipeWire card into its primary hardware bus category.
pub(super) fn classify_card_bus(
    card_name: &str,
    bus_prop: &str,
    description: &str,
) -> AudioCardBus {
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
        keys.iter()
            .find_map(|k| get(k).and_then(|s| sanitize_audio_text(&s, max)))
    };
    let description = first(
        &[
            c"device.description",
            c"device.product.name",
            c"device.nick",
            c"alsa.card_name",
        ],
        MAX_AUDIO_DESC_CHARS,
    )
    .or_else(|| sanitize_audio_text(name, MAX_AUDIO_DESC_CHARS))
    .unwrap_or_default();
    let bus = classify_card_bus(name, bus_prop, &description);
    let bt_addr = (bus == AudioCardBus::Bluetooth)
        .then(|| {
            first(
                &[c"api.bluez5.address", c"device.string"],
                MAX_AUDIO_META_CHARS,
            )
        })
        .flatten();
    (description, bus, bt_addr)
}

#[derive(Default)]
struct Batch {
    rows: Vec<(AudioCardInfo, CardIdentity)>,
    profiles: usize,
    failed: bool,
    done: bool,
}

impl Batch {
    fn finish(self, server: [(u64, u64); 3]) -> Result<Catalog, ProfileIssue> {
        if !self.done || self.failed {
            return Err(ProfileIssue::Incomplete);
        }
        Catalog::new(server, self.rows)
    }

    /// # Safety
    /// Non-null info and all referenced fields must be valid native callback
    /// data. No borrowed strings or array pointers survive this call.
    unsafe fn receive(&mut self, info: *const PaCardInfo, eol: c_int) {
        if self.done || eol != 0 || info.is_null() {
            self.failed |= self.done || eol <= 0 || !info.is_null();
            self.done = true;
            return;
        }
        if self.failed || self.rows.len() >= MAX_CARDS {
            self.failed = true;
            return;
        }
        // SAFETY: Non-null and borrowed for the duration of this callback.
        let card = unsafe { &*info };
        let count = card.n_profiles as usize;
        if count > MAX_CARD_PROFILES || self.profiles + count > MAX_PROFILES {
            self.failed = true;
            return;
        }
        // SAFETY: The data and arrays remain live until the callback returns.
        if let Some(row) = unsafe { extract(card, count) } {
            self.rows.push(row);
            self.profiles += count;
        } else {
            self.failed = true;
        }
    }
}

/// # Safety
/// The supplied card must come from a live Pulse callback with valid
/// NUL-terminated names and profiles2 either null or NULL-terminated.
unsafe fn extract(i: &PaCardInfo, count: usize) -> Option<(AudioCardInfo, CardIdentity)> {
    // SAFETY: All raw accesses are scoped to the callback. Check each
    // nullable field before dereference and cap the array by both n_profiles
    // and the documented NULL terminator, including the extra sentinel.
    unsafe {
        let name = device_name(i.name)?;
        let driver = if i.driver.is_null() || *i.driver == 0 {
            None
        } else {
            Some(device_name(i.driver)?)
        };
        let property = |k: &CStr| {
            if i.proplist.is_null() {
                std::ptr::null()
            } else {
                pa_proplist_gets(i.proplist, k.as_ptr())
            }
        };
        // Raw identity keys can change independently of localized captions.
        // Refuse malformed values rather than treating them as absent.
        let exact = |k: &CStr| -> Option<Option<String>> {
            let value = property(k);
            Some(if value.is_null() || *value == 0 {
                None
            } else {
                Some(device_name(value)?)
            })
        };
        let object_serial = exact(c"object.serial")?
            .map(|s| s.parse::<u64>())
            .transpose()
            .ok()?;
        let identity = CardIdentity {
            owner_module: i.owner_module,
            driver,
            object_serial,
            hardware: [
                exact(c"device.serial")?,
                exact(c"device.bus_path")?,
                exact(c"sysfs.path")?,
                exact(c"api.bluez5.address")?,
            ],
            route: [exact(c"device.string")?, exact(c"api.alsa.path")?],
        };
        let driver = identity
            .driver
            .as_deref()
            .and_then(|s| sanitize_audio_text(s, MAX_AUDIO_META_CHARS))
            .unwrap_or_default();
        let bus_raw = device_name(property(c"device.bus"))
            .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
        let icon_name = device_name(property(c"device.icon_name"))
            .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_META_CHARS));
        let (description, bus, bluetooth_address) =
            resolve_card_meta(&name, bus_raw.as_deref().unwrap_or(""), |k| {
                device_name(property(k))
            });
        let active_profile = if i.active_profile2.is_null() {
            None
        } else {
            Some(device_name((*i.active_profile2).name)?)
        };
        if i.profiles2.is_null() && count != 0 {
            return None;
        }
        let mut profiles = Vec::with_capacity(count);
        for pos in 0..count {
            let p = (*i.profiles2.add(pos)).as_ref()?;
            let name = device_name(p.name)?;
            // "off" is a real active profile and may be the only safe undo.
            let description = device_name(p.description)
                .and_then(|s| sanitize_audio_text(&s, MAX_AUDIO_DESC_CHARS))
                .or_else(|| sanitize_audio_text(&name, MAX_AUDIO_DESC_CHARS))
                .unwrap_or_default();
            profiles.push(AudioCardProfileInfo {
                active: active_profile.as_ref() == Some(&name),
                bluetooth_codec: (bus == AudioCardBus::Bluetooth)
                    .then(|| BluetoothCodecKind::from_profile_name(&name))
                    .flatten(),
                name,
                description,
                sinks: p.n_sinks,
                sources: p.n_sources,
                priority: p.priority,
                available: p.available != 0,
            });
        }
        if !i.profiles2.is_null() && !(*i.profiles2.add(count)).is_null() {
            return None;
        }
        profiles.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.name.cmp(&b.name))
        });
        Some((
            AudioCardInfo {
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
            },
            identity,
        ))
    }
}

impl PulseSession {
    pub(in crate::audio) fn list_cards(&self) -> Result<Catalog, ProfileIssue> {
        extern "C" fn cb(
            _context: *mut PaContext,
            info: *const PaCardInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            if !userdata.is_null() {
                // SAFETY: The mainloop serializes callbacks, Batch lives
                // through completion/cancellation, and Pulse owns info.
                unsafe { (&mut *userdata.cast::<Batch>()).receive(info, eol) };
            }
        }
        if self.address.verified().is_none() {
            return Err(ProfileIssue::Offline);
        }
        let mut batch = Batch::default();
        // SAFETY: The mainloop lock protects the context and callback
        // lifetime. wait_op_locked cancels before returning on timeout.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_card_info_list(self.ctx, cb, (&mut batch as *mut Batch).cast());
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res.map_err(|_| ProfileIssue::Offline)?;
        }
        if self.address.verified().is_none() {
            return Err(ProfileIssue::Offline);
        }
        batch.finish(self.address.server_key())
    }
}

#[cfg(test)]
mod tests;
