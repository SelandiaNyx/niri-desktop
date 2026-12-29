//! RAII `libpulse` threaded-mainloop session, C-string helpers, and lock-ordered op waiting.
//!
//! What this file owns:
//! - [`PulseSession`] connect/Drop, `server_info` and `run_success_op`.
//! - `wait_op_locked` failing fast (~2 ms) on `PA_CONTEXT_FAILED`/`PA_CONTEXT_TERMINATED` instead
//!   of hanging for the full 4-second operation timeout when PipeWire/PulseAudio disconnects.
//!
//! What this file does NOT own: sink/source/stream/card list queries (`queries.rs`).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::time::{Duration, Instant};

use super::sanitize::{MAX_AUDIO_DESC_CHARS, sanitize_audio_text};
use crate::audio::AudioError;
use crate::audio::pulse_ffi::*;

const PULSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PULSE_OP_TIMEOUT: Duration = Duration::from_secs(4);

/// Convert a borrowed C string pointer into an owned UTF-8 `String` (lossy).
///
/// # Safety
/// If `ptr` is non-null, it must point to a valid NUL-terminated C string that remains alive
/// for the duration of this call.
pub(super) unsafe fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: Caller guarantees non-null `ptr` is NUL-terminated for the callback duration.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Convert a borrowed C string pointer into `Some(String)` if non-null and non-empty.
///
/// # Safety
/// If `ptr` is non-null, it must point to a valid NUL-terminated C string that remains alive
/// for the duration of this call.
pub(super) unsafe fn cstr_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Caller guarantees non-null `ptr` is NUL-terminated for the callback duration.
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        (!s.is_empty()).then_some(s)
    }
}

/// Device names are exact protocol identifiers. Replacing invalid bytes or
/// truncating a long string could redirect a write to another device.
///
/// # Safety
/// A non-null pointer must remain NUL-terminated for this callback.
pub(super) unsafe fn device_name(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller guarantees an immutable C string through this conversion.
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    if !(1..=4096).contains(&bytes.len()) {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// Look up a UTF-8 string value by `key` in a `libpulse` property list.
///
/// # Safety
/// If `p` is non-null, it must point to a valid `PaProplist` alive for the duration of this call.
pub(super) unsafe fn proplist_get(p: *const PaProplist, key: &CStr) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: Non-null `PaProplist` and valid NUL-terminated `key`; returned string borrows `p`.
    unsafe {
        let raw = pa_proplist_gets(p, key.as_ptr());
        cstr_opt(raw)
    }
}

pub(in crate::audio) fn cstring_checked(raw: &str, label: &str) -> Result<CString, AudioError> {
    CString::new(raw)
        .map_err(|_| AudioError::CommandFailed(format!("{label} contains interior NUL byte")))
}

extern "C" fn on_context_state(_c: *mut PaContext, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    let ml = userdata as *mut PaThreadedMainloop;
    // SAFETY: `userdata` is our live `PaThreadedMainloop` pointer; invoked on mainloop thread.
    unsafe { pa_threaded_mainloop_signal(ml, 0) };
}

pub(in crate::audio) extern "C" fn on_success(
    _c: *mut PaContext,
    success: c_int,
    userdata: *mut c_void,
) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to stack-allocated `SuccessWaitState` kept alive until op finishes,
    // and `state.ml` is our live `PaThreadedMainloop` pointer invoked on the mainloop thread.
    unsafe {
        let state = &mut *(userdata as *mut SuccessWaitState);
        state.ok = success != 0;
        state.done = true;
        pa_threaded_mainloop_signal(state.ml, 0);
    }
}

pub(in crate::audio) struct SuccessWaitState {
    pub(in crate::audio) ml: *mut PaThreadedMainloop,
    pub(in crate::audio) done: bool,
    pub(in crate::audio) ok: bool,
}

struct ServerInfoState {
    ml: *mut PaThreadedMainloop,
    done: bool,
    server_name: String,
    default_sink: Option<String>,
    default_source: Option<String>,
}

/// Thread-local-use RAII session against `libpulse` (`pa_threaded_mainloop` + `pa_context`).
pub(crate) struct PulseSession {
    pub(in crate::audio) address: crate::audio::endpoint::PulseAddress,
    pub(in crate::audio) ml: *mut PaThreadedMainloop,
    pub(in crate::audio) ctx: *mut PaContext,
}

// SAFETY: Access to `ml` and `ctx` is strictly serialized via `pa_threaded_mainloop_lock` / `&mut self`.
unsafe impl Send for PulseSession {}

impl PulseSession {
    pub(crate) fn connect(app_name: &str) -> Result<Self, AudioError> {
        let name_c = cstring_checked(app_name, "app_name")?;
        let address = crate::audio::endpoint::pulse_address()?;
        // SAFETY: `pa_threaded_mainloop_new()` allocates an owned mainloop.
        let ml = unsafe { pa_threaded_mainloop_new() };
        if ml.is_null() {
            return Err(AudioError::CommandFailed(
                "pa_threaded_mainloop_new failed".into(),
            ));
        }
        // SAFETY: `ml` is valid and non-null; `api` borrows `ml`, and `name_c` is NUL-terminated.
        // If `api` is null or `pa_context_new` fails, `ml` has not been started yet so we free it directly.
        let ctx = unsafe {
            let api = pa_threaded_mainloop_get_api(ml);
            if api.is_null() {
                pa_threaded_mainloop_free(ml);
                ptr::null_mut()
            } else {
                let ctx = pa_context_new(api, name_c.as_ptr());
                if ctx.is_null() {
                    pa_threaded_mainloop_free(ml);
                }
                ctx
            }
        };
        if ctx.is_null() {
            return Err(AudioError::CommandFailed("pa_context_new failed".into()));
        }

        // Start the threaded mainloop BEFORE constructing `Self` so `Drop` never calls
        // `pa_threaded_mainloop_stop` on a mainloop whose thread was never started.
        // SAFETY: Both `ml` and `ctx` are live and unowned by `Self` until start succeeds.
        let started = unsafe {
            pa_context_set_state_callback(ctx, Some(on_context_state), ml as *mut c_void);
            pa_threaded_mainloop_lock(ml);
            let rc = pa_threaded_mainloop_start(ml);
            if rc < 0 {
                pa_context_set_state_callback(ctx, None, ptr::null_mut());
                pa_context_unref(ctx);
                pa_threaded_mainloop_unlock(ml);
                pa_threaded_mainloop_free(ml);
                false
            } else {
                true
            }
        };
        if !started {
            return Err(AudioError::CommandFailed(
                "pa_threaded_mainloop_start failed".into(),
            ));
        }

        let session = Self { ml, ctx, address };
        // SAFETY: Mainloop thread is running and locked; `session` owns `ml` and `ctx` and its
        // `Drop` performs ordered disconnect -> unref -> stop -> free on every exit path.
        // The verified local server string stays alive for the entire connect call.
        unsafe {
            let Some(address) = session.address.verified() else {
                pa_threaded_mainloop_unlock(session.ml);
                return Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into());
            };
            if pa_context_connect(
                session.ctx,
                address.as_ptr(),
                PA_CONTEXT_NOAUTOSPAWN,
                ptr::null(),
            ) < 0
            {
                pa_threaded_mainloop_unlock(session.ml);
                return Err(AudioError::CommandFailed(
                    "pa_context_connect failed".into(),
                ));
            }

            let deadline = Instant::now() + PULSE_CONNECT_TIMEOUT;
            let result = loop {
                let st = pa_context_get_state(session.ctx);
                if st == PA_CONTEXT_READY {
                    break Ok(());
                }
                if st == PA_CONTEXT_FAILED || st == PA_CONTEXT_TERMINATED {
                    break Err(AudioError::CommandFailed(
                        "PulseAudio/PipeWire context failed to connect".into(),
                    ));
                }
                if Instant::now() >= deadline {
                    break Err(AudioError::CommandFailed(
                        "PulseAudio/PipeWire connect timed out".into(),
                    ));
                }
                pa_threaded_mainloop_unlock(session.ml);
                std::thread::sleep(Duration::from_millis(5));
                pa_threaded_mainloop_lock(session.ml);
            };
            pa_threaded_mainloop_unlock(session.ml);
            result?;
        }
        if session.address.verified().is_none() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into());
        }
        Ok(session)
    }

    /// Wait for an in-flight `pa_operation*` while holding the mainloop lock.
    ///
    /// Fails fast if the underlying `PaContext` enters `PA_CONTEXT_FAILED` or
    /// `PA_CONTEXT_TERMINATED` so daemon restarts never stall callers for 4 seconds.
    ///
    /// # Safety
    /// Caller must hold `pa_threaded_mainloop_lock(self.ml)` and transfer ownership of `op`
    /// (which may be null, in which case an error is returned). This method always unrefs
    /// non-null `op` before returning and re-acquires the mainloop lock before returning.
    pub(in crate::audio) unsafe fn wait_op_locked(
        &self,
        op: *mut PaOperation,
    ) -> Result<(), AudioError> {
        if op.is_null() {
            return Err(AudioError::CommandFailed(
                "libpulse returned null operation".into(),
            ));
        }
        let deadline = Instant::now() + PULSE_OP_TIMEOUT;
        let res = loop {
            // SAFETY: Caller holds mainloop lock and owns `op`.
            let st = unsafe { pa_operation_get_state(op) };
            if st == PA_OPERATION_DONE {
                break Ok(());
            }
            if st == PA_OPERATION_CANCELLED {
                break Err(AudioError::CommandFailed(
                    "libpulse operation cancelled".into(),
                ));
            }
            // SAFETY: Caller holds mainloop lock and `self.ctx` is live for the session lifetime.
            let ctx_st = unsafe { pa_context_get_state(self.ctx) };
            if ctx_st == PA_CONTEXT_FAILED || ctx_st == PA_CONTEXT_TERMINATED {
                // SAFETY: Caller holds mainloop lock and `op` is non-null and not yet unreffed.
                unsafe { pa_operation_cancel(op) };
                break Err(AudioError::CommandFailed(
                    "PulseAudio/PipeWire context disconnected".into(),
                ));
            }
            if Instant::now() >= deadline {
                // SAFETY: Caller holds mainloop lock and `op` is non-null and not yet unreffed.
                unsafe { pa_operation_cancel(op) };
                break Err(AudioError::CommandFailed(
                    "libpulse operation timed out".into(),
                ));
            }
            // SAFETY: Mainloop lock is currently held; release briefly so the worker thread can
            // dispatch completion callbacks, then re-lock before reading operation state again.
            unsafe {
                pa_threaded_mainloop_unlock(self.ml);
                std::thread::sleep(Duration::from_millis(2));
                pa_threaded_mainloop_lock(self.ml);
            }
        };
        // SAFETY: Mainloop lock is held and `op` is non-null and uniquely owned here.
        unsafe { pa_operation_unref(op) };
        res
    }

    pub(crate) fn server_info(
        &self,
    ) -> Result<(String, Option<String>, Option<String>), AudioError> {
        extern "C" fn cb(_c: *mut PaContext, info: *const PaServerInfo, userdata: *mut c_void) {
            if userdata.is_null() {
                return;
            }
            // SAFETY: `userdata` points to stack `ServerInfoState` held alive until `wait_op_locked`
            // finishes; when non-null, `info` and its C string fields are valid for this callback.
            unsafe {
                let st = &mut *(userdata as *mut ServerInfoState);
                if !info.is_null() {
                    let i = &*info;
                    let sname = cstr_to_string(i.server_name);
                    st.server_name =
                        sanitize_audio_text(&sname, MAX_AUDIO_DESC_CHARS).unwrap_or_default();
                    st.default_sink = device_name(i.default_sink_name);
                    st.default_source = device_name(i.default_source_name);
                    st.done = true;
                }
                pa_threaded_mainloop_signal(st.ml, 0);
            }
        }

        let mut st = ServerInfoState {
            ml: self.ml,
            done: false,
            server_name: String::new(),
            default_sink: None,
            default_source: None,
        };
        // SAFETY: Lock mainloop before creating/waiting on operation; `st` outlives `wait_op_locked`.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_server_info(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        if !st.done {
            return Err(AudioError::CommandFailed(
                "missing server information".into(),
            ));
        }
        Ok((st.server_name, st.default_sink, st.default_source))
    }

    pub(in crate::audio) fn run_success_op<F>(
        &self,
        op_name: &str,
        start: F,
    ) -> Result<(), AudioError>
    where
        F: FnOnce(*mut PaContext, PaContextSuccessCb, *mut c_void) -> *mut PaOperation,
    {
        if self.run_ack_op(start)? {
            Ok(())
        } else {
            Err(AudioError::CommandFailed(format!("{op_name} failed")))
        }
    }

    /// Negative ACK and transport failure carry different implications for
    /// a profile change. Never interpret a missing callback as a rejection.
    pub(in crate::audio) fn run_ack_op<F>(&self, start: F) -> Result<bool, AudioError>
    where
        F: FnOnce(*mut PaContext, PaContextSuccessCb, *mut c_void) -> *mut PaOperation,
    {
        if self.address.verified().is_none() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotConnected).into());
        }
        let mut st = SuccessWaitState {
            ml: self.ml,
            done: false,
            ok: false,
        };
        // SAFETY: Lock mainloop before invoking `start`; `st` remains alive until `wait_op_locked` completes.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = start(self.ctx, on_success, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        if st.done {
            Ok(st.ok)
        } else {
            Err(AudioError::CommandFailed("missing Pulse acknowledgment".into()))
        }
    }
}

impl Drop for PulseSession {
    fn drop(&mut self) {
        // SAFETY: Strict lock ordering: lock -> clear callbacks/disconnect/unref -> unlock -> stop -> free.
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            pa_context_set_subscribe_callback(self.ctx, None, ptr::null_mut());
            pa_context_set_state_callback(self.ctx, None, ptr::null_mut());
            pa_context_disconnect(self.ctx);
            pa_context_unref(self.ctx);
            pa_threaded_mainloop_unlock(self.ml);
            pa_threaded_mainloop_stop(self.ml);
            pa_threaded_mainloop_free(self.ml);
        }
    }
}
