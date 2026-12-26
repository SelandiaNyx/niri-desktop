//! High-level blocking `libpulse` operations and native `pa_context_subscribe` event worker.
//!
//! - **What this file owns**:
//!   - One-shot blocking volume/mute/default/stream/card operations built on [`PulseSession`].
//!   - Native event-driven subscription worker ([`run_pulse_event_loop`]) subscribing to
//!     `SINK`, `SOURCE`, `SINK_INPUT`, `SERVER`, and `CARD` (excluding `CLIENT` to prevent feedback loops).
//! - **Explicitly does NOT own**: Raw FFI bindings (`pulse_ffi.rs`), `PulseSession` RAII lifecycle
//!   and C query callbacks (`pulse_client/`), or Tokio `AudioController` orchestration (`controller.rs`).
//! - **Safety & teardown invariants**: Always clear `pa_context_set_subscribe_callback(None, null)`
//!   while holding `pa_threaded_mainloop_lock` before dropping the boxed sender pointer or `PulseSession`.

use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::audio_profiles::AudioCardInfo;

use super::pulse_client::{CollectState, PulseSession, SuccessWaitState, cstring_checked, on_success};
use super::pulse_ffi::*;
use super::{AudioError, AudioSnapshot};

fn make_cvolume(channels: u8, percent: u16) -> PaCVolume {
    let mut vol = PaCVolume {
        channels: channels.clamp(1, PA_CHANNELS_MAX as u8),
        values: [0; PA_CHANNELS_MAX],
    };
    let raw = percent_to_pa_volume(percent);
    // SAFETY: `vol` is initialized with `channels` clamped into `1..=PA_CHANNELS_MAX`.
    unsafe {
        pa_cvolume_set(&mut vol, u32::from(vol.channels), raw);
    }
    vol
}

pub(crate) fn query_snapshot_blocking(overamp_enabled: bool) -> Result<AudioSnapshot, AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let (server_name, default_sink, default_source) = sess.server_info()?;
    let sinks = sess.list_sinks_internal(default_sink.as_deref())?;
    let sources = sess.list_sources_internal(default_source.as_deref())?;
    let sink_inputs = sess.list_sink_inputs_internal()?;
    Ok(AudioSnapshot {
        server_name,
        default_sink,
        default_source,
        sinks,
        sources,
        sink_inputs,
        overamp_enabled,
        clock: super::PipeWireClockSettings::default(),
    })
}

pub(crate) fn get_default_sink_vol_mute() -> Result<(u16, bool), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let name = sess.resolve_sink_name(None)?;
    let (_, pct, muted) = sess.sink_volume_meta(&name)?;
    Ok((pct, muted))
}

pub(crate) fn set_sink_volume_blocking(name: Option<&str>, percent: u16) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_sink_name(name)?;
    let (ch, _, _) = sess.sink_volume_meta(&target)?;
    let vol = make_cvolume(ch, percent);
    let target_c = cstring_checked(&target, "sink_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is NUL-terminated and `vol` lives until the op finishes.
    sess.run_success_op("set_sink_volume", |c, cb, ud| unsafe {
        pa_context_set_sink_volume_by_name(c, target_c.as_ptr(), &vol, cb, ud)
    })
}

pub(crate) fn set_sink_mute_blocking(name: Option<&str>, muted: bool) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_sink_name(name)?;
    let target_c = cstring_checked(&target, "sink_name")?;
    let m = c_int::from(muted);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is a live NUL-terminated sink name.
    sess.run_success_op("set_sink_mute", |c, cb, ud| unsafe {
        pa_context_set_sink_mute_by_name(c, target_c.as_ptr(), m, cb, ud)
    })
}

pub(crate) fn toggle_default_sink_mute_blocking() -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_sink_name(None)?;
    let (_, _, cur_muted) = sess.sink_volume_meta(&target)?;
    let target_c = cstring_checked(&target, "sink_name")?;
    let m = c_int::from(!cur_muted);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is a live NUL-terminated sink name.
    sess.run_success_op("toggle_sink_mute", |c, cb, ud| unsafe {
        pa_context_set_sink_mute_by_name(c, target_c.as_ptr(), m, cb, ud)
    })
}

pub(crate) fn set_source_volume_blocking(name: Option<&str>, percent: u16) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_source_name(name)?;
    let (ch, _, _) = sess.source_volume_meta(&target)?;
    let vol = make_cvolume(ch, percent);
    let target_c = cstring_checked(&target, "source_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is NUL-terminated and `vol` lives until the op finishes.
    sess.run_success_op("set_source_volume", |c, cb, ud| unsafe {
        pa_context_set_source_volume_by_name(c, target_c.as_ptr(), &vol, cb, ud)
    })
}

pub(crate) fn set_source_mute_blocking(name: Option<&str>, muted: bool) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_source_name(name)?;
    let target_c = cstring_checked(&target, "source_name")?;
    let m = c_int::from(muted);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is a live NUL-terminated source name.
    sess.run_success_op("set_source_mute", |c, cb, ud| unsafe {
        pa_context_set_source_mute_by_name(c, target_c.as_ptr(), m, cb, ud)
    })
}

pub(crate) fn toggle_default_source_mute_blocking() -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let target = sess.resolve_source_name(None)?;
    let (_, _, cur_muted) = sess.source_volume_meta(&target)?;
    let target_c = cstring_checked(&target, "source_name")?;
    let m = c_int::from(!cur_muted);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `target_c` is a live NUL-terminated source name.
    sess.run_success_op("toggle_source_mute", |c, cb, ud| unsafe {
        pa_context_set_source_mute_by_name(c, target_c.as_ptr(), m, cb, ud)
    })
}

pub(crate) fn set_default_sink_blocking(sink_name: &str) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let name_c = cstring_checked(sink_name, "sink_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `name_c` is a live NUL-terminated sink name.
    sess.run_success_op("set_default_sink", |c, cb, ud| unsafe {
        pa_context_set_default_sink(c, name_c.as_ptr(), cb, ud)
    })
}

pub(crate) fn set_default_source_blocking(source_name: &str) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let name_c = cstring_checked(source_name, "source_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `name_c` is a live NUL-terminated source name.
    sess.run_success_op("set_default_source", |c, cb, ud| unsafe {
        pa_context_set_default_source(c, name_c.as_ptr(), cb, ud)
    })
}

pub(crate) fn set_sink_input_volume_blocking(idx: u32, percent: u16) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let mut st = CollectState::<u8> {
        ml: sess.ml,
        done: false,
        items: Vec::new(),
    };
    extern "C" fn cb(
        _c: *mut PaContext,
        info: *const PaSinkInputInfo,
        eol: c_int,
        userdata: *mut c_void,
    ) {
        if userdata.is_null() {
            return;
        }
        // SAFETY: Non-null `userdata` points to live stack `CollectState<u8>` until `wait_op_locked` completes.
        let st = unsafe { &mut *(userdata as *mut CollectState<u8>) };
        if eol != 0 || info.is_null() {
            st.done = true;
            // SAFETY: Invoked on libpulse mainloop thread while `st.ml` is alive.
            unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
            return;
        }
        // SAFETY: `info` is valid for the duration of this callback when non-null and `eol == 0`.
        let i = unsafe { &*info };
        let ch = if i.has_volume != 0 {
            i.volume.channels
        } else {
            i.sample_spec.channels
        }
        .clamp(1, PA_CHANNELS_MAX as u8);
        st.items.push(ch);
    }
    // SAFETY: Lock held across `pa_context_get_sink_input_info` and `wait_op_locked`.
    unsafe {
        pa_threaded_mainloop_lock(sess.ml);
        let op = pa_context_get_sink_input_info(sess.ctx, idx, cb, &mut st as *mut _ as *mut c_void);
        let res = sess.wait_op_locked(op);
        pa_threaded_mainloop_unlock(sess.ml);
        res?;
    }
    let ch = st.items.into_iter().next().unwrap_or(2);
    let vol = make_cvolume(ch, percent);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `vol` lives on the stack until the operation finishes.
    sess.run_success_op("set_sink_input_volume", |c, cb, ud| unsafe {
        pa_context_set_sink_input_volume(c, idx, &vol, cb, ud)
    })
}

pub(crate) fn set_sink_input_mute_blocking(idx: u32, muted: bool) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let m = c_int::from(muted);
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud` for sink input `idx`.
    sess.run_success_op("set_sink_input_mute", |c, cb, ud| unsafe {
        pa_context_set_sink_input_mute(c, idx, m, cb, ud)
    })
}

pub(crate) fn move_sink_input_blocking(idx: u32, sink_name: &str) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let name_c = cstring_checked(sink_name, "sink_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `name_c` is a live NUL-terminated sink name.
    sess.run_success_op("move_sink_input", |c, cb, ud| unsafe {
        pa_context_move_sink_input_by_name(c, idx, name_c.as_ptr(), cb, ud)
    })
}

pub(crate) fn list_audio_cards() -> Result<Vec<AudioCardInfo>, AudioError> {
    PulseSession::connect("NiriDesk")?.list_cards()
}

pub(crate) fn set_card_profile(card_name: &str, profile_name: &str) -> Result<(), AudioError> {
    let sess = PulseSession::connect("NiriDesk")?;
    let card_c = cstring_checked(card_name, "card_name")?;
    let prof_c = cstring_checked(profile_name, "profile_name")?;
    // SAFETY: `run_success_op` invokes this closure under `pa_threaded_mainloop_lock` with valid
    // `c`, `cb`, `ud`; `card_c` and `prof_c` are live NUL-terminated C strings.
    sess.run_success_op("set_card_profile", |c, cb, ud| unsafe {
        pa_context_set_card_profile_by_name(c, card_c.as_ptr(), prof_c.as_ptr(), cb, ud)
    })
}

pub(crate) fn has_source_named(target_name: &str) -> bool {
    let Ok(sess) = PulseSession::connect("NiriDesk") else {
        return false;
    };
    let Ok(sources) = sess.list_sources_internal(None) else {
        return false;
    };
    sources.iter().any(|s| s.name == target_name)
}

/// Blocking event-driven `pa_context_subscribe` worker that notifies `event_tx` on topology
/// changes (`sink`, `source`, `sink-input`, `server`, `card`) and exits promptly when `stop` flips.
pub(crate) fn run_pulse_event_loop(
    stop: Arc<AtomicBool>,
    event_tx: mpsc::UnboundedSender<u32>,
) -> Result<(), AudioError> {
    extern "C" fn sub_cb(_c: *mut PaContext, t: u32, _idx: u32, userdata: *mut c_void) {
        if userdata.is_null() {
            return;
        }
        // SAFETY: `userdata` points to the heap-allocated sender kept alive until callback is cleared under lock.
        let tx = unsafe { &*(userdata as *const mpsc::UnboundedSender<u32>) };
        let facility = t & PA_SUBSCRIPTION_EVENT_FACILITY_MASK;
        if matches!(
            facility,
            PA_SUBSCRIPTION_EVENT_SINK
                | PA_SUBSCRIPTION_EVENT_SOURCE
                | PA_SUBSCRIPTION_EVENT_SINK_INPUT
                | PA_SUBSCRIPTION_EVENT_SERVER
                | PA_SUBSCRIPTION_EVENT_CARD
        ) {
            let _ = tx.send(facility);
        }
    }

    let sess = PulseSession::connect("NiriDesk-Subscribe")?;
    let tx_box = Box::new(event_tx);
    let tx_ptr = Box::into_raw(tx_box);
    let mask = PA_SUBSCRIPTION_MASK_SINK
        | PA_SUBSCRIPTION_MASK_SOURCE
        | PA_SUBSCRIPTION_MASK_SINK_INPUT
        | PA_SUBSCRIPTION_MASK_SERVER
        | PA_SUBSCRIPTION_MASK_CARD;

    let sub_res = {
        let mut st = SuccessWaitState {
            ml: sess.ml,
            done: false,
            ok: false,
        };
        // SAFETY: Lock held across subscribe registration and completion wait.
        unsafe {
            pa_threaded_mainloop_lock(sess.ml);
            pa_context_set_subscribe_callback(sess.ctx, Some(sub_cb), tx_ptr as *mut c_void);
            let op = pa_context_subscribe(sess.ctx, mask, on_success, &mut st as *mut _ as *mut c_void);
            let r = sess.wait_op_locked(op);
            pa_threaded_mainloop_unlock(sess.ml);
            r.and_then(|()| {
                if st.ok {
                    Ok(())
                } else {
                    Err(AudioError::CommandFailed("pa_context_subscribe failed".into()))
                }
            })
        }
    };

    if sub_res.is_ok() {
        while !stop.load(Ordering::Acquire) {
            // SAFETY: Lock held while reading context state.
            let healthy = unsafe {
                pa_threaded_mainloop_lock(sess.ml);
                let st = pa_context_get_state(sess.ctx);
                pa_threaded_mainloop_unlock(sess.ml);
                st == PA_CONTEXT_READY
            };
            if !healthy {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    // SAFETY: Clear callback while holding mainloop lock BEFORE freeing `tx_ptr` and dropping `sess`.
    unsafe {
        pa_threaded_mainloop_lock(sess.ml);
        pa_context_set_subscribe_callback(sess.ctx, None, ptr::null_mut());
        pa_threaded_mainloop_unlock(sess.ml);
        drop(Box::from_raw(tx_ptr));
    }
    sub_res
}
