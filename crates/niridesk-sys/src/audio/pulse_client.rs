//! Safe RAII `libpulse` threaded-mainloop session replacing all `pactl` subprocess spawns.
//!
//! - **What this file owns**:
//!   - [`PulseSession`]: lock-ordered RAII wrapper around `pa_threaded_mainloop` + `pa_context`
//!     and its `Drop` teardown.
//!   - Low-level FFI query callbacks (`server_info`, `list_sinks_internal`, `list_sources_internal`,
//!     `list_sink_inputs_internal`, `sink_volume_meta`, `source_volume_meta`, `list_cards`).
//! - **Explicitly does NOT own**: Raw FFI declarations (`pulse_ffi.rs`), one-shot blocking ops
//!   and subscription loop (`pulse_ops.rs`), or Tokio wrapper (`controller.rs`).
//! - **Safety & lock-ordering invariants**: Every `pa_context_*` / `pa_operation_*` call runs while
//!   holding `pa_threaded_mainloop_lock`; `Drop` unlocks before calling `pa_threaded_mainloop_stop`
//!   and `pa_threaded_mainloop_free` so shutdown can never deadlock.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::time::{Duration, Instant};

use crate::audio_profiles::{AudioCardBus, AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind};

use super::pulse_ffi::*;
use super::{AudioError, SinkInfo, SinkInputInfo, SourceInfo};

const PULSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const PULSE_OP_TIMEOUT: Duration = Duration::from_secs(4);
const DEFAULT_SINK_SENTINEL: &str = "@DEFAULT_SINK@";
const DEFAULT_SOURCE_SENTINEL: &str = "@DEFAULT_SOURCE@";

unsafe fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: Caller guarantees non-null `ptr` is NUL-terminated for the callback duration.
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

unsafe fn cstr_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Caller guarantees non-null `ptr` is NUL-terminated for the callback duration.
        let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        (!s.is_empty()).then_some(s)
    }
}

unsafe fn proplist_get(p: *const PaProplist, key: &CStr) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: Non-null `PaProplist` and valid NUL-terminated `key`.
    let raw = unsafe { pa_proplist_gets(p, key.as_ptr()) };
    unsafe { cstr_opt(raw) }
}

pub(super) fn cstring_checked(raw: &str, label: &str) -> Result<CString, AudioError> {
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

pub(super) extern "C" fn on_success(_c: *mut PaContext, success: c_int, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` points to `(ml, &mut bool)` stack state kept alive until op finishes.
    let state = unsafe { &mut *(userdata as *mut SuccessWaitState) };
    state.ok = success != 0;
    state.done = true;
    unsafe { pa_threaded_mainloop_signal(state.ml, 0) };
}

pub(super) struct SuccessWaitState {
    pub(super) ml: *mut PaThreadedMainloop,
    pub(super) done: bool,
    pub(super) ok: bool,
}

pub(super) struct CollectState<T> {
    pub(super) ml: *mut PaThreadedMainloop,
    pub(super) done: bool,
    pub(super) items: Vec<T>,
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
    pub(super) ml: *mut PaThreadedMainloop,
    pub(super) ctx: *mut PaContext,
}

// SAFETY: Access to `ml` and `ctx` is strictly serialized via `pa_threaded_mainloop_lock` / `&mut self`.
unsafe impl Send for PulseSession {}

impl PulseSession {
    pub(crate) fn connect(app_name: &str) -> Result<Self, AudioError> {
        let name_c = cstring_checked(app_name, "app_name")?;
        // SAFETY: `pa_threaded_mainloop_new()` allocates an owned mainloop.
        let ml = unsafe { pa_threaded_mainloop_new() };
        if ml.is_null() {
            return Err(AudioError::CommandFailed(
                "pa_threaded_mainloop_new failed".into(),
            ));
        }
        // SAFETY: `ml` is valid and non-null.
        let api = unsafe { pa_threaded_mainloop_get_api(ml) };
        let ctx = unsafe { pa_context_new(api, name_c.as_ptr()) };
        if ctx.is_null() {
            unsafe { pa_threaded_mainloop_free(ml) };
            return Err(AudioError::CommandFailed("pa_context_new failed".into()));
        }

        let session = Self { ml, ctx };
        unsafe {
            pa_context_set_state_callback(session.ctx, Some(on_context_state), session.ml as *mut c_void);
            pa_threaded_mainloop_lock(session.ml);
            if pa_threaded_mainloop_start(session.ml) < 0 {
                pa_threaded_mainloop_unlock(session.ml);
                return Err(AudioError::CommandFailed(
                    "pa_threaded_mainloop_start failed".into(),
                ));
            }
            if pa_context_connect(session.ctx, ptr::null(), 0, ptr::null()) < 0 {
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
        Ok(session)
    }

    /// Wait for an in-flight `pa_operation*` while holding the mainloop lock.
    pub(super) unsafe fn wait_op_locked(&self, op: *mut PaOperation) -> Result<(), AudioError> {
        if op.is_null() {
            return Err(AudioError::CommandFailed("libpulse returned null operation".into()));
        }
        let deadline = Instant::now() + PULSE_OP_TIMEOUT;
        let res = loop {
            // SAFETY: Caller holds mainloop lock and owns `op`.
            let st = unsafe { pa_operation_get_state(op) };
            if st == PA_OPERATION_DONE {
                break Ok(());
            }
            if st == PA_OPERATION_CANCELLED {
                break Err(AudioError::CommandFailed("libpulse operation cancelled".into()));
            }
            if Instant::now() >= deadline {
                unsafe { pa_operation_cancel(op) };
                break Err(AudioError::CommandFailed("libpulse operation timed out".into()));
            }
            unsafe {
                pa_threaded_mainloop_unlock(self.ml);
                std::thread::sleep(Duration::from_millis(2));
                pa_threaded_mainloop_lock(self.ml);
            }
        };
        unsafe { pa_operation_unref(op) };
        res
    }

    pub(crate) fn server_info(&self) -> Result<(String, Option<String>, Option<String>), AudioError> {
        extern "C" fn cb(_c: *mut PaContext, info: *const PaServerInfo, userdata: *mut c_void) {
            let st = unsafe { &mut *(userdata as *mut ServerInfoState) };
            if !info.is_null() {
                // SAFETY: `info` is valid for the duration of this callback.
                let i = unsafe { &*info };
                let sname = unsafe { cstr_to_string(i.server_name) };
                st.server_name = if sname.is_empty() {
                    "PipeWire".to_string()
                } else {
                    sname
                };
                st.default_sink = unsafe { cstr_opt(i.default_sink_name) };
                st.default_source = unsafe { cstr_opt(i.default_source_name) };
            }
            st.done = true;
            unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
        }

        let mut st = ServerInfoState {
            ml: self.ml,
            done: false,
            server_name: "PipeWire".to_string(),
            default_sink: None,
            default_source: None,
        };
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_server_info(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        Ok((st.server_name, st.default_sink, st.default_source))
    }

    pub(super) fn resolve_sink_name(&self, name: Option<&str>) -> Result<String, AudioError> {
        match name {
            Some(n) if !n.is_empty() && n != DEFAULT_SINK_SENTINEL => Ok(n.to_string()),
            _ => {
                let (_, def_sink, _) = self.server_info()?;
                def_sink.ok_or_else(|| AudioError::CommandFailed("no default audio sink".into()))
            }
        }
    }

    pub(super) fn resolve_source_name(&self, name: Option<&str>) -> Result<String, AudioError> {
        match name {
            Some(n) if !n.is_empty() && n != DEFAULT_SOURCE_SENTINEL => Ok(n.to_string()),
            _ => {
                let (_, _, def_src) = self.server_info()?;
                def_src.ok_or_else(|| AudioError::CommandFailed("no default audio source".into()))
            }
        }
    }

    pub(super) fn list_sinks_internal(&self, default_sink: Option<&str>) -> Result<Vec<SinkInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<SinkInfo>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let name = unsafe { cstr_to_string(i.name) };
            if !name.is_empty() {
                let desc = unsafe { cstr_opt(i.description) }.unwrap_or_else(|| name.clone());
                let icon_name = unsafe { proplist_get(i.proplist, c"device.icon_name") };
                let active_port = if i.active_port.is_null() {
                    None
                } else {
                    unsafe { cstr_opt((*i.active_port).name) }
                };
                let state = match i.state {
                    PA_SINK_RUNNING => "RUNNING",
                    PA_SINK_IDLE => "IDLE",
                    PA_SINK_SUSPENDED => "SUSPENDED",
                    _ => "UNKNOWN",
                }
                .to_string();
                let avg = unsafe { pa_cvolume_avg(&i.volume) };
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

        let mut st = CollectState::<SinkInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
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

    pub(super) fn list_sources_internal(&self, default_source: Option<&str>) -> Result<Vec<SourceInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<SourceInfo>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let name = unsafe { cstr_to_string(i.name) };
            if !name.is_empty() {
                let desc = unsafe { cstr_opt(i.description) }.unwrap_or_else(|| name.clone());
                let dev_class = unsafe { proplist_get(i.proplist, c"device.class") };
                let is_monitor = name.ends_with(".monitor")
                    || i.monitor_of_sink != PA_INVALID_INDEX
                    || dev_class.as_deref() == Some("monitor");
                let icon_name = unsafe { proplist_get(i.proplist, c"device.icon_name") };
                let avg = unsafe { pa_cvolume_avg(&i.volume) };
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

        let mut st = CollectState::<SourceInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = pa_context_get_source_info_list(self.ctx, cb, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        for s in &mut st.items {
            s.is_default = default_source.is_some_and(|d| d == s.name);
        }
        Ok(st.items)
    }

    pub(super) fn list_sink_inputs_internal(&self) -> Result<Vec<SinkInputInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInputInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<SinkInputInfo>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let binary_name = unsafe { proplist_get(i.proplist, c"application.process.binary") };
            let app_name = unsafe { proplist_get(i.proplist, c"application.name") }
                .or_else(|| binary_name.clone())
                .unwrap_or_else(|| format!("Stream #{}", i.index));
            let media_name = unsafe { proplist_get(i.proplist, c"media.name") };
            let icon_name = unsafe {
                proplist_get(i.proplist, c"application.icon_name")
                    .or_else(|| proplist_get(i.proplist, c"media.icon_name"))
            };
            let pid = unsafe { proplist_get(i.proplist, c"application.process.id") }
                .and_then(|s| s.parse::<u32>().ok());
            let avg = unsafe { pa_cvolume_avg(&i.volume) };
            st.items.push(SinkInputInfo {
                index: i.index,
                sink_index: i.sink,
                app_name,
                binary_name,
                media_name,
                icon_name,
                pid,
                volume_percent: pa_volume_to_percent(avg),
                muted: i.mute != 0,
                corked: i.corked != 0,
            });
        }

        let mut st = CollectState::<SinkInputInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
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

    pub(super) fn sink_volume_meta(&self, name: &str) -> Result<(u8, u16, bool), AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSinkInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<(u8, u16, bool)>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let avg = unsafe { pa_cvolume_avg(&i.volume) };
            st.items.push((i.volume.channels.max(1), pa_volume_to_percent(avg), i.mute != 0));
        }

        let name_c = cstring_checked(name, "sink_name")?;
        let mut st = CollectState::<(u8, u16, bool)> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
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

    pub(super) fn source_volume_meta(&self, name: &str) -> Result<(u8, u16, bool), AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaSourceInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<(u8, u16, bool)>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let avg = unsafe { pa_cvolume_avg(&i.volume) };
            st.items.push((i.volume.channels.max(1), pa_volume_to_percent(avg), i.mute != 0));
        }

        let name_c = cstring_checked(name, "source_name")?;
        let mut st = CollectState::<(u8, u16, bool)> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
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

    pub(super) fn run_success_op<F>(&self, op_name: &str, start: F) -> Result<(), AudioError>
    where
        F: FnOnce(*mut PaContext, PaContextSuccessCb, *mut c_void) -> *mut PaOperation,
    {
        let mut st = SuccessWaitState {
            ml: self.ml,
            done: false,
            ok: false,
        };
        unsafe {
            pa_threaded_mainloop_lock(self.ml);
            let op = start(self.ctx, on_success, &mut st as *mut _ as *mut c_void);
            let res = self.wait_op_locked(op);
            pa_threaded_mainloop_unlock(self.ml);
            res?;
        }
        if st.ok {
            Ok(())
        } else {
            Err(AudioError::CommandFailed(format!("{op_name} failed")))
        }
    }

    pub(crate) fn list_cards(&self) -> Result<Vec<AudioCardInfo>, AudioError> {
        extern "C" fn cb(
            _c: *mut PaContext,
            info: *const PaCardInfo,
            eol: c_int,
            userdata: *mut c_void,
        ) {
            let st = unsafe { &mut *(userdata as *mut CollectState<AudioCardInfo>) };
            if eol != 0 || info.is_null() {
                st.done = true;
                unsafe { pa_threaded_mainloop_signal(st.ml, 0) };
                return;
            }
            let i = unsafe { &*info };
            let name = unsafe { cstr_to_string(i.name) };
            if name.is_empty() {
                return;
            }
            let driver = unsafe { cstr_to_string(i.driver) };
            let description = unsafe { proplist_get(i.proplist, c"device.description") }
                .or_else(|| unsafe { proplist_get(i.proplist, c"device.product.name") })
                .unwrap_or_else(|| name.clone());
            let bus_raw = unsafe { proplist_get(i.proplist, c"device.bus") };
            let bus_prop = bus_raw.as_deref().unwrap_or("");
            let icon_name = unsafe { proplist_get(i.proplist, c"device.icon_name") };
            let bluetooth_address = if name.starts_with("bluez_card.") {
                unsafe { proplist_get(i.proplist, c"device.string") }
            } else {
                None
            };
            let desc_low = description.to_ascii_lowercase();
            let bus = if name.starts_with("bluez_card.")
                || bus_prop.eq_ignore_ascii_case("bluetooth")
            {
                AudioCardBus::Bluetooth
            } else if bus_prop.eq_ignore_ascii_case("usb") {
                AudioCardBus::Usb
            } else if desc_low.contains("hdmi") || desc_low.contains("displayport") {
                AudioCardBus::HdmiDisplayPort
            } else if bus_prop.eq_ignore_ascii_case("pci") {
                AudioCardBus::Pci
            } else {
                AudioCardBus::Other
            };
            let active_profile = if i.active_profile2.is_null() {
                None
            } else {
                unsafe { cstr_opt((*i.active_profile2).name) }
            };
            let mut profiles = Vec::new();
            if !i.profiles2.is_null() {
                let mut p_ptr = i.profiles2;
                while unsafe { !(*p_ptr).is_null() } {
                    let p = unsafe { &*(*p_ptr) };
                    let pname = unsafe { cstr_to_string(p.name) };
                    if !pname.is_empty() && pname != "off" {
                        let pdesc =
                            unsafe { cstr_opt(p.description) }.unwrap_or_else(|| pname.clone());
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
                    p_ptr = unsafe { p_ptr.add(1) };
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

        let mut st = CollectState::<AudioCardInfo> {
            ml: self.ml,
            done: false,
            items: Vec::new(),
        };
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
