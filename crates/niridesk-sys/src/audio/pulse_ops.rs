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
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::audio_profiles::{Catalog, ProfileBackend, ProfileIssue};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::pulse_client::{PulseSession, cstring_checked};
use super::pulse_ffi::*;
use super::{AudioError, AudioSnapshot};

use super::routing::{
    AudioChange, AudioIssue, AudioOutcome, Backend, RouteCatalog, Write, execute,
};

pub(crate) fn query_snapshot_blocking(overamp_enabled: bool) -> Result<AudioSnapshot, AudioError> {
    snapshot(&PulseSession::connect("NiriDesk")?, overamp_enabled)
}

fn snapshot(sess: &PulseSession, overamp_enabled: bool) -> Result<AudioSnapshot, AudioError> {
    let (server_name, default_sink, default_source) = sess.server_info()?;
    let (sinks, outputs) = sess.list_sinks_internal(default_sink.as_deref())?;
    let (sources, inputs) = sess.list_sources_internal(default_source.as_deref())?;
    let (sink_inputs, streams) = sess.list_sink_inputs_internal()?;
    if sess.address.verified().is_none() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into());
    }
    Ok(AudioSnapshot {
        routes: RouteCatalog::new(sess.address.server_key(), outputs, inputs, streams),
        server_name,
        default_sink,
        default_source,
        sinks,
        sources,
        sink_inputs,
        overamp_enabled,
    })
}

struct Mixer {
    session: PulseSession,
    overamp: bool,
}

pub(super) fn apply_blocking(change: &AudioChange, overamp: bool) -> AudioOutcome {
    match PulseSession::connect("NiriDesk") {
        Ok(session) => execute(&Mixer { session, overamp }, change),
        Err(_) => AudioOutcome {
            snapshot: AudioSnapshot::default(),
            result: Err(AudioIssue::Unavailable),
        },
    }
}

impl Backend for Mixer {
    fn read(&self) -> Result<AudioSnapshot, AudioIssue> {
        snapshot(&self.session, self.overamp).map_err(|_| AudioIssue::Unavailable)
    }
    fn settle(&self) {
        // WirePlumber can announce the new default on the next graph turn.
        // At most two delayed reads, without reissuing the command.
        std::thread::sleep(Duration::from_millis(30));
    }
    fn write(&self, write: Write<'_>) -> Result<(), AudioIssue> {
        let target = match &write {
            Write::Output(name)
            | Write::Input(name)
            | Write::OutputVolume(name, _)
            | Write::InputVolume(name, _)
            | Write::OutputMute(name, _)
            | Write::InputMute(name, _)
            | Write::Move(_, name) => {
                Some(cstring_checked(name, "device").map_err(|_| AudioIssue::Changed)?)
            }
            Write::StreamVolume(..) | Write::StreamMute(..) => None,
        };
        // SAFETY: run_success_op holds the live session's mainloop lock.
        // Its callback and userdata stay alive until completion or cancel.
        // Only named branches use the non-null, NUL-terminated device and
        // each validated channel map resides on this stack for the call.
        self.session
            .run_success_op("audio route", |c, cb, ud| unsafe {
                let name = target.as_ref().map_or(ptr::null(), |s| s.as_ptr());
                match &write {
                    Write::Output(_) => pa_context_set_default_sink(c, name, cb, ud),
                    Write::Input(_) => pa_context_set_default_source(c, name, cb, ud),
                    Write::OutputVolume(_, v) => {
                        pa_context_set_sink_volume_by_name(c, name, v, cb, ud)
                    }
                    Write::InputVolume(_, v) => {
                        pa_context_set_source_volume_by_name(c, name, v, cb, ud)
                    }
                    Write::OutputMute(_, m) => {
                        pa_context_set_sink_mute_by_name(c, name, c_int::from(*m), cb, ud)
                    }
                    Write::InputMute(_, m) => {
                        pa_context_set_source_mute_by_name(c, name, c_int::from(*m), cb, ud)
                    }
                    Write::StreamVolume(i, v) => pa_context_set_sink_input_volume(c, *i, v, cb, ud),
                    Write::StreamMute(i, m) => {
                        pa_context_set_sink_input_mute(c, *i, c_int::from(*m), cb, ud)
                    }
                    Write::Move(i, _) => pa_context_move_sink_input_by_name(c, *i, name, cb, ud),
                }
            })
            .map_err(|_| AudioIssue::Failed)
    }
}

impl ProfileBackend for PulseSession {
    fn inspect(&self) -> Result<Catalog, ProfileIssue> {
        self.list_cards()
    }

    fn write(&self, index: u32, target: &str) -> Result<(), ProfileIssue> {
        let profile = cstring_checked(target, "profile").map_err(|_| ProfileIssue::Unavailable)?;
        let accepted = self
            .run_ack_op(|ctx, cb, data| {
                // SAFETY: The verified native context is locked. The profile
                // C string and callback state outlive the bounded operation.
                unsafe {
                    pa_context_set_card_profile_by_index(ctx, index, profile.as_ptr(), cb, data)
                }
            })
            .map_err(|_| ProfileIssue::Unverified)?;
        accepted.then_some(()).ok_or(ProfileIssue::Rejected)
    }

    fn settle(&self) {
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
}

pub(crate) fn has_source_named(target_name: &str) -> bool {
    let Ok(sess) = PulseSession::connect("NiriDesk") else {
        return false;
    };
    let Ok((sources, _)) = sess.list_sources_internal(None) else {
        return false;
    };
    sources.iter().any(|s| s.name == target_name)
}

/// Block on a channel while the server is healthy. Native topology updates
/// wake Tokio directly. Disconnection and cancellation wake the worker once.
pub(super) fn run_pulse_event_loop(
    stop: SyncSender<()>,
    stopped: Receiver<()>,
    topology: mpsc::Sender<()>,
    card_revision: Arc<AtomicU64>,
) -> Result<(), AudioError> {
    struct Events {
        stop: SyncSender<()>,
        topology: mpsc::Sender<()>,
        card_revision: Arc<AtomicU64>,
    }
    extern "C" fn context_cb(ctx: *mut PaContext, userdata: *mut c_void) {
        if !ctx.is_null() && !userdata.is_null() {
            // SAFETY: libpulse holds the mainloop lock during the callback.
            // Both pointers remain live until callback removal under that lock.
            unsafe {
                if matches!(
                    pa_context_get_state(ctx),
                    PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED
                ) {
                    let _ = (*(userdata as *const Events)).stop.try_send(());
                }
            }
        }
    }

    extern "C" fn sub_cb(_ctx: *mut PaContext, t: u32, _idx: u32, userdata: *mut c_void) {
        if !userdata.is_null()
            && matches!(
                t & PA_SUBSCRIPTION_EVENT_FACILITY_MASK,
                PA_SUBSCRIPTION_EVENT_SINK
                    | PA_SUBSCRIPTION_EVENT_SOURCE
                    | PA_SUBSCRIPTION_EVENT_SINK_INPUT
                    | PA_SUBSCRIPTION_EVENT_SERVER
                    | PA_SUBSCRIPTION_EVENT_CARD
            )
        {
            // SAFETY: Immutable Events is alive until both callbacks are detached.
            let events = unsafe { &*(userdata as *const Events) };
            // Preserve card-only events even when the pending topology
            // notification has already coalesced a stream-volume event.
            if t & PA_SUBSCRIPTION_EVENT_FACILITY_MASK == PA_SUBSCRIPTION_EVENT_CARD {
                events.card_revision.fetch_add(1, Ordering::Release);
            }
            // A pending refresh already covers all other changes in this burst.
            let _ = events.topology.try_send(());
        }
    }

    // The session is declared last so even unwinding drops it (and detaches
    // callbacks) before their immutable userdata.
    let events = Box::new(Events {
        stop,
        topology,
        card_revision,
    });
    let userdata = (&*events as *const Events).cast_mut().cast::<c_void>();
    let sess = PulseSession::connect("NiriDesk-Subscribe")?;
    let mask = PA_SUBSCRIPTION_MASK_SINK
        | PA_SUBSCRIPTION_MASK_SOURCE
        | PA_SUBSCRIPTION_MASK_SINK_INPUT
        | PA_SUBSCRIPTION_MASK_SERVER
        | PA_SUBSCRIPTION_MASK_CARD;

    // SAFETY: Registered under the native lock after connection. Waiting for
    // the subscribe operation is bounded by the regular session deadline.
    unsafe {
        pa_threaded_mainloop_lock(sess.ml);
        pa_context_set_state_callback(sess.ctx, Some(context_cb), userdata);
        pa_context_set_subscribe_callback(sess.ctx, Some(sub_cb), userdata);
        pa_threaded_mainloop_unlock(sess.ml);
    }
    let result = sess.run_success_op("subscribe", |ctx, cb, data| {
        // SAFETY: Session and completion userdata outlive the operation.
        unsafe { pa_context_subscribe(ctx, mask, cb, data) }
    });
    if result.is_ok() {
        // Close the gap between initial UI setup and subscription registration.
        events.card_revision.fetch_add(1, Ordering::Release);
        let _ = events.topology.try_send(());
        let _ = stopped.recv();
    }
    // SAFETY: Callback teardown is serialized with any in-flight dispatch.
    unsafe {
        pa_threaded_mainloop_lock(sess.ml);
        pa_context_set_subscribe_callback(sess.ctx, None, ptr::null_mut());
        pa_context_set_state_callback(sess.ctx, None, ptr::null_mut());
        pa_threaded_mainloop_unlock(sess.ml);
    }
    result
}
