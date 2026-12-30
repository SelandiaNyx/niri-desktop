//! Runtime `dlopen("libpipewire-0.3.so.0")` passive monitor stream and RT callbacks.
//!
//! # Responsibilities
//! - Declares passive monitor stream properties ([`PASSIVE_MONITOR_PROPERTIES`]) strictly omitting
//!   `node.latency`, `node.force-quantum`, `node.rate`, and `node.force-rate`.
//! - Stores the active `pw_stream*` inside an [`AtomicPtr`] (`Release`/`Acquire`) so RT callbacks
//!   never race against stream initialization.
//! - Downmixes both interleaved `F32_LE` and multi-plane `F32P` buffers across all valid planes.
//! - Stops `pw_thread_loop` strictly before destroying the stream and loop on `Drop`.
//!
//! # Non-Responsibilities
//! - Does NOT create playback streams or alter PipeWire graph quantum/rate settings.

use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::Duration;

use super::super::DynLib;
use super::abi::{
    PW_DIRECTION_INPUT, PW_ID_ANY, PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_MAP_BUFFERS,
    PW_STREAM_FLAG_RT_PROCESS, PW_VERSION_STREAM_EVENTS, SPA_DATA_MEM_FD, SPA_DATA_MEM_PTR,
    SPA_PARAM_FORMAT, SPA_TYPE_OBJECT, build_f32le_enum_format_pod, parse_audio_format_pod_body,
    pw_buffer, pw_stream_events, spa_dict, spa_dict_item, spa_pod,
};
use super::dsp::{
    FFT_BAND_COUNT, FFT_WINDOW_LEN, SILENCE_TIMEOUT, SilenceGate, compute_fft32_bands,
    drain_ring_into_window,
};
use super::inbox::AudioInbox;

/// Required passive monitor properties sent to PipeWire.
///
/// Crucially **omits** `node.latency`, `node.force-quantum`, `node.rate`, and `node.force-rate`.
pub const PASSIVE_MONITOR_PROPERTIES: &[(&str, &str)] = &[
    ("media.type", "Audio"),
    ("media.category", "Capture"),
    ("media.role", "DSP"),
    ("node.passive", "true"),
    ("stream.capture.sink", "true"),
    ("node.name", "niridesk-stage-fft"),
    ("node.description", "NiriDesk Stage Passive FFT Monitor"),
];

struct PwVtable {
    _lib: DynLib,
    pw_init: unsafe extern "C" fn(argc: *mut c_int, argv: *mut *mut *mut c_char),
    pw_thread_loop_new:
        unsafe extern "C" fn(name: *const c_char, props: *const spa_dict) -> *mut c_void,
    pw_thread_loop_destroy: unsafe extern "C" fn(loop_ptr: *mut c_void),
    pw_thread_loop_get_loop: unsafe extern "C" fn(loop_ptr: *mut c_void) -> *mut c_void,
    pw_thread_loop_start: unsafe extern "C" fn(loop_ptr: *mut c_void) -> c_int,
    pw_thread_loop_stop: unsafe extern "C" fn(loop_ptr: *mut c_void),
    pw_properties_new_dict: unsafe extern "C" fn(dict: *const spa_dict) -> *mut c_void,
    pw_stream_new_simple: unsafe extern "C" fn(
        loop_ptr: *mut c_void,
        name: *const c_char,
        props: *mut c_void,
        events: *const pw_stream_events,
        data: *mut c_void,
    ) -> *mut c_void,
    pw_stream_destroy: unsafe extern "C" fn(stream: *mut c_void),
    pw_stream_connect: unsafe extern "C" fn(
        stream: *mut c_void,
        direction: c_int,
        target_id: u32,
        flags: u32,
        params: *mut *const spa_pod,
        n_params: u32,
    ) -> c_int,
    pw_stream_dequeue_buffer: unsafe extern "C" fn(stream: *mut c_void) -> *mut pw_buffer,
    pw_stream_queue_buffer:
        unsafe extern "C" fn(stream: *mut c_void, buffer: *mut pw_buffer) -> c_int,
}

impl PwVtable {
    fn load() -> Result<Self, String> {
        let lib = DynLib::open("libpipewire-0.3.so.0")?;
        // SAFETY: Function signatures match `/usr/include/pipewire-0.3/pipewire/*.h` on x86_64
        // Linux and `_lib` stays alive for the lifetime of `PwVtable`.
        unsafe {
            Ok(Self {
                pw_init: lib.symbol_fn("pw_init")?,
                pw_thread_loop_new: lib.symbol_fn("pw_thread_loop_new")?,
                pw_thread_loop_destroy: lib.symbol_fn("pw_thread_loop_destroy")?,
                pw_thread_loop_get_loop: lib.symbol_fn("pw_thread_loop_get_loop")?,
                pw_thread_loop_start: lib.symbol_fn("pw_thread_loop_start")?,
                pw_thread_loop_stop: lib.symbol_fn("pw_thread_loop_stop")?,
                pw_properties_new_dict: lib.symbol_fn("pw_properties_new_dict")?,
                pw_stream_new_simple: lib.symbol_fn("pw_stream_new_simple")?,
                pw_stream_destroy: lib.symbol_fn("pw_stream_destroy")?,
                pw_stream_connect: lib.symbol_fn("pw_stream_connect")?,
                pw_stream_dequeue_buffer: lib.symbol_fn("pw_stream_dequeue_buffer")?,
                pw_stream_queue_buffer: lib.symbol_fn("pw_stream_queue_buffer")?,
                _lib: lib,
            })
        }
    }
}

struct CallbackState {
    inbox: AudioInbox,
    channels: AtomicU32,
    planar: AtomicBool,
    stream: AtomicPtr<c_void>,
    dequeue_buffer: unsafe extern "C" fn(stream: *mut c_void) -> *mut pw_buffer,
    queue_buffer: unsafe extern "C" fn(stream: *mut c_void, buffer: *mut pw_buffer) -> c_int,
}

// SAFETY: `CallbackState` is owned by `PipewireMonitor` on a `Box` whose address stays pinned
// for the entire lifetime of the PipeWire stream; `stream` is synchronized via `AtomicPtr` and
// function pointers are only used on PipeWire's RT thread inside `process`.
unsafe impl Send for CallbackState {}

/// # Safety
/// Invoked by PipeWire with `data` pointing to the pinned `CallbackState` and `param` pointing to
/// a valid `spa_pod` object for the duration of the callback.
unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const spa_pod) {
    if data.is_null() || param.is_null() || id != SPA_PARAM_FORMAT {
        return;
    }
    // SAFETY: PipeWire guarantees `data` points to our pinned `CallbackState` and `param` points
    // to a valid `spa_pod` object for the duration of the callback.
    let state = unsafe { &*(data as *const CallbackState) };
    // SAFETY: `param` is non-null and aligned per SPA pod ABI.
    let pod = unsafe { &*param };
    if pod.r#type != SPA_TYPE_OBJECT {
        return;
    }
    // SAFETY: Per SPA pod ABI, `pod.size` contiguous bytes follow the 8-byte `spa_pod` header.
    let body = unsafe {
        let body_ptr = (param as *const u8).add(std::mem::size_of::<spa_pod>());
        std::slice::from_raw_parts(body_ptr, pod.size as usize)
    };
    let (channels, planar) = parse_audio_format_pod_body(body);
    if let Some(ch) = channels {
        state.channels.store(ch, Ordering::Release);
    }
    if let Some(is_planar) = planar {
        state.planar.store(is_planar, Ordering::Release);
    }
}

/// # Safety
/// Invoked by PipeWire's real-time thread loop with `data` pointing to the pinned `CallbackState`
/// while the stream and thread loop remain alive.
unsafe extern "C" fn on_process(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` points to our pinned `CallbackState` while the thread loop is running.
    let state = unsafe { &*(data as *const CallbackState) };
    let stream = state.stream.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }
    // SAFETY: `pw_stream_dequeue_buffer` is explicitly RT-safe inside `on_process`.
    let pw_buf = unsafe { (state.dequeue_buffer)(stream) };
    if pw_buf.is_null() {
        return;
    }
    // SAFETY: Non-null `pw_buf` returned by PipeWire.
    let spa_buf = unsafe { (*pw_buf).buffer };
    if state.inbox.enabled() && !spa_buf.is_null() {
        // SAFETY: Non-null `spa_buf` owned until `pw_stream_queue_buffer`.
        let (n_datas, datas) = unsafe { ((*spa_buf).n_datas as usize, (*spa_buf).datas) };
        if n_datas > 0 && !datas.is_null() {
            let channels = state.channels.load(Ordering::Acquire).max(1) as usize;
            let planar = state.planar.load(Ordering::Acquire);
            let mut mono_stack = [0.0_f32; 512];

            if planar {
                let plane_count = n_datas.min(channels);
                let mut valid_planes = 0usize;
                let mut frames = mono_stack.len();
                for ch in 0..plane_count {
                    // SAFETY: `ch < n_datas` checked via `plane_count = n_datas.min(channels)`.
                    let plane = unsafe { &*datas.add(ch) };
                    if (plane.r#type != SPA_DATA_MEM_PTR && plane.r#type != SPA_DATA_MEM_FD)
                        || plane.data.is_null()
                        || plane.chunk.is_null()
                    {
                        continue;
                    }
                    // SAFETY: Valid chunk pointer inside mapped plane buffer.
                    let chunk = unsafe { &*plane.chunk };
                    let max_sz = plane.maxsize as usize;
                    let off = (chunk.offset as usize).min(max_sz);
                    let sz = (chunk.size as usize).min(max_sz.saturating_sub(off));
                    frames = frames.min(sz / std::mem::size_of::<f32>());
                    valid_planes += 1;
                }
                if valid_planes > 0 && frames > 0 {
                    for slot in mono_stack.iter_mut().take(frames) {
                        *slot = 0.0;
                    }
                    for ch in 0..plane_count {
                        // SAFETY: `ch < n_datas` checked above.
                        let plane = unsafe { &*datas.add(ch) };
                        if (plane.r#type != SPA_DATA_MEM_PTR && plane.r#type != SPA_DATA_MEM_FD)
                            || plane.data.is_null()
                            || plane.chunk.is_null()
                        {
                            continue;
                        }
                        // SAFETY: Valid chunk pointer inside mapped plane buffer.
                        let chunk = unsafe { &*plane.chunk };
                        let off = (chunk.offset as usize).min(plane.maxsize as usize);
                        for (i, dst) in mono_stack[..frames].iter_mut().enumerate() {
                            // SAFETY: `frames` was clamped to the minimum valid sample count across
                            // all included planes so `off + i * 4 + 4 <= plane.maxsize`.
                            *dst += unsafe {
                                ((plane.data as *const u8).add(off + i * 4) as *const f32)
                                    .read_unaligned()
                            };
                        }
                    }
                    let inv = 1.0 / valid_planes as f32;
                    for dst in mono_stack[..frames].iter_mut() {
                        *dst *= inv;
                    }
                    state.inbox.publish(&mono_stack[..frames]);
                }
            } else {
                // SAFETY: `n_datas > 0` checked above.
                let d0 = unsafe { &*datas };
                if (d0.r#type == SPA_DATA_MEM_PTR || d0.r#type == SPA_DATA_MEM_FD)
                    && !d0.data.is_null()
                    && !d0.chunk.is_null()
                {
                    // SAFETY: Valid chunk pointer inside mapped buffer.
                    let chunk = unsafe { &*d0.chunk };
                    let max_sz = d0.maxsize as usize;
                    let off = (chunk.offset as usize).min(max_sz);
                    let sz = (chunk.size as usize).min(max_sz.saturating_sub(off));
                    let sample_count = sz / std::mem::size_of::<f32>();
                    let frames = (sample_count / channels).min(mono_stack.len());
                    let inv_ch = 1.0 / channels as f32;
                    for (f, dst) in mono_stack.iter_mut().enumerate().take(frames) {
                        let mut sum = 0.0_f32;
                        for ch in 0..channels {
                            let idx = (f * channels + ch) * 4;
                            // SAFETY: Bounds checked against `sample_count * 4 <= sz`.
                            sum += unsafe {
                                ((d0.data as *const u8).add(off + idx) as *const f32)
                                    .read_unaligned()
                            };
                        }
                        *dst = sum * inv_ch;
                    }
                    state.inbox.publish(&mono_stack[..frames]);
                }
            }
        }
    }
    // SAFETY: Returns the dequeued buffer back to PipeWire inside `on_process`.
    let _ = unsafe { (state.queue_buffer)(stream, pw_buf) };
}

/// Live passive PipeWire FFT monitor (degrades cleanly when PipeWire is unavailable).
pub struct PipewireMonitor {
    vtable: PwVtable,
    thread_loop: *mut c_void,
    stream: *mut c_void,
    _events: Box<pw_stream_events>,
    callback_state: Box<CallbackState>,
    rolling_window: [f32; FFT_WINDOW_LEN],
    silence_gate: SilenceGate,
    last_bands: [f32; FFT_BAND_COUNT],
}

// SAFETY: Owns all PipeWire handles; teardown stops the thread loop before freeing handles.
unsafe impl Send for PipewireMonitor {}

impl PipewireMonitor {
    /// Attempt to start a passive PipeWire monitor stream using `dlopen("libpipewire-0.3.so.0")`.
    pub fn try_start() -> Result<Self, String> {
        let inbox = AudioInbox::new().map_err(|err| format!("audio wakeup unavailable: {err}"))?;
        let vtable = PwVtable::load()?;
        // SAFETY: `pw_init(NULL, NULL)` is ref-counted and safe in PipeWire 0.3.
        unsafe {
            (vtable.pw_init)(std::ptr::null_mut(), std::ptr::null_mut());
        }

        let loop_name = c"niridesk-stage-fft-loop";
        // SAFETY: Valid NUL-terminated loop name and NULL props dict.
        let thread_loop =
            unsafe { (vtable.pw_thread_loop_new)(loop_name.as_ptr(), std::ptr::null()) };
        if thread_loop.is_null() {
            return Err("pw_thread_loop_new returned null".to_string());
        }

        // SAFETY: `thread_loop` is valid and non-null.
        let pw_loop = unsafe { (vtable.pw_thread_loop_get_loop)(thread_loop) };
        if pw_loop.is_null() {
            // SAFETY: Cleaning up the loop we just created.
            unsafe { (vtable.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_thread_loop_get_loop returned null".to_string());
        }

        let owned_kv: Vec<(CString, CString)> = PASSIVE_MONITOR_PROPERTIES
            .iter()
            .map(|(k, v)| Ok((CString::new(*k)?, CString::new(*v)?)))
            .collect::<Result<_, std::ffi::NulError>>()
            .map_err(|e| format!("invalid PipeWire monitor property: {e}"))?;
        let dict_items: Vec<spa_dict_item> = owned_kv
            .iter()
            .map(|(k, v)| spa_dict_item {
                key: k.as_ptr(),
                value: v.as_ptr(),
            })
            .collect();
        let dict = spa_dict {
            flags: 0,
            n_items: dict_items.len() as u32,
            items: dict_items.as_ptr(),
        };

        // SAFETY: `dict` and its string storage remain valid for the duration of this call;
        // PipeWire copies all keys and values internally.
        let props = unsafe { (vtable.pw_properties_new_dict)(&dict) };
        if props.is_null() {
            // SAFETY: Cleaning up `thread_loop` before early return on allocation error.
            unsafe { (vtable.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_properties_new_dict returned null".to_string());
        }

        let mut callback_state = Box::new(CallbackState {
            inbox,
            channels: AtomicU32::new(2),
            planar: AtomicBool::new(false),
            stream: AtomicPtr::new(std::ptr::null_mut()),
            dequeue_buffer: vtable.pw_stream_dequeue_buffer,
            queue_buffer: vtable.pw_stream_queue_buffer,
        });
        let events = Box::new(pw_stream_events {
            version: PW_VERSION_STREAM_EVENTS,
            destroy: None,
            state_changed: None,
            control_info: None,
            io_changed: None,
            param_changed: Some(on_param_changed),
            add_buffer: None,
            remove_buffer: None,
            process: Some(on_process),
            drained: None,
            command: None,
            trigger_done: None,
        });

        let stream_name = c"niridesk-stage-fft";
        let state_ptr = (&mut *callback_state as *mut CallbackState).cast::<c_void>();
        // SAFETY: `pw_loop`, `props`, `events`, and `callback_state` are valid; `events` and
        // `callback_state` are boxed so their addresses remain stable until `Drop`.
        let stream = unsafe {
            (vtable.pw_stream_new_simple)(pw_loop, stream_name.as_ptr(), props, &*events, state_ptr)
        };
        if stream.is_null() {
            // SAFETY: `pw_stream_new_simple` took ownership of `props`; destroy `thread_loop`.
            unsafe { (vtable.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_stream_new_simple returned null".to_string());
        }
        callback_state.stream.store(stream, Ordering::Release);

        let pod = build_f32le_enum_format_pod();
        let mut params = [&pod.pod as *const spa_pod];
        let flags =
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS;
        // SAFETY: `pod` is 8-byte aligned and remains live for `pw_stream_connect`.
        let rc = unsafe {
            (vtable.pw_stream_connect)(
                stream,
                PW_DIRECTION_INPUT,
                PW_ID_ANY,
                flags,
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        if rc < 0 {
            // SAFETY: Thread loop has not started yet; destroy stream before thread loop.
            unsafe {
                (vtable.pw_stream_destroy)(stream);
                (vtable.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!("pw_stream_connect failed with code {rc}"));
        }

        // SAFETY: Stream is connected prior to launching the PipeWire thread loop.
        let start_rc = unsafe { (vtable.pw_thread_loop_start)(thread_loop) };
        if start_rc < 0 {
            // SAFETY: Thread loop failed to start; destroy stream before thread loop.
            unsafe {
                (vtable.pw_stream_destroy)(stream);
                (vtable.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!("pw_thread_loop_start failed with code {start_rc}"));
        }

        Ok(Self {
            vtable,
            thread_loop,
            stream,
            _events: events,
            callback_state,
            rolling_window: [0.0; FFT_WINDOW_LEN],
            silence_gate: SilenceGate::default(),
            last_bands: [0.0; FFT_BAND_COUNT],
        })
    }

    /// Hidden or reduced-motion rails consume no FFT input. Flush old
    /// samples when enabling too, in case one callback was still in flight.
    pub(crate) fn set_visualization_enabled(&mut self, enabled: bool) {
        if self.callback_state.inbox.set_enabled(enabled) {
            let _ =
                drain_ring_into_window(&self.callback_state.inbox.ring, &mut self.rolling_window);
            self.rolling_window.fill(0.0);
            self.last_bands.fill(0.0);
            self.silence_gate = SilenceGate::default();
        }
    }

    pub(crate) fn prepare_poll(&self, frame_pending: bool) -> Option<std::os::fd::BorrowedFd<'_>> {
        self.callback_state.inbox.prepare_poll(frame_pending)
    }

    /// Drain new samples from the lock-free ring and return the current 32 FFT bands.
    ///
    /// Returns zeros and skips FFT math once [`SilenceGate`] pauses after 500 ms of silence.
    pub fn poll_fft32(&mut self, elapsed: Duration) -> [f32; FFT_BAND_COUNT] {
        if !self.callback_state.inbox.enabled() {
            return [0.0; FFT_BAND_COUNT];
        }
        if elapsed >= SILENCE_TIMEOUT {
            self.rolling_window.fill(0.0);
        }
        let peak =
            drain_ring_into_window(&self.callback_state.inbox.ring, &mut self.rolling_window);
        if !self.silence_gate.update(peak, elapsed) {
            self.last_bands = [0.0; FFT_BAND_COUNT];
            return self.last_bands;
        }

        let raw = compute_fft32_bands(&self.rolling_window);
        // Gentle attack/decay smoothing to keep visual glow calm and responsive.
        for (dst, &target) in self.last_bands.iter_mut().zip(raw.iter()) {
            let alpha = if target > *dst { 0.55 } else { 0.22 };
            *dst += (target - *dst) * alpha;
        }
        self.last_bands
    }
}

impl Drop for PipewireMonitor {
    fn drop(&mut self) {
        // SAFETY: Stop the thread loop BEFORE destroying the stream and loop so callbacks can
        // never race with deallocation of `_events` or `callback_state`.
        unsafe {
            (self.vtable.pw_thread_loop_stop)(self.thread_loop);
            (self.vtable.pw_stream_destroy)(self.stream);
            (self.vtable.pw_thread_loop_destroy)(self.thread_loop);
        }
    }
}
