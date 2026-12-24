//! Optional runtime `dlopen("libpipewire-0.3.so.0")` passive monitor FFT engine.
//!
//! # Responsibilities
//! - Dynamically loads `libpipewire-0.3.so.0` at runtime with zero hard link-time dependency so
//!   systems without PipeWire (or headless CI) degrade gracefully without failing startup.
//! - Declares passive monitor stream properties ([`PASSIVE_MONITOR_PROPERTIES`]) that **strictly
//!   omit** `node.latency`, `node.force-quantum`, `node.rate`, and `node.force-rate` so this
//!   visualizer never forces graph resampling or increases audio latency.
//! - Provides a lock-free 32 KiB [`SpscAudioRing`] (8,192 `f32` samples) written in the RT
//!   callback with zero heap allocations, locks, or syscalls.
//! - Provides a pure-Rust 1024-point Hann-windowed radix-2 Cooley-Tukey FFT
//!   ([`compute_fft32_bands`]) and a 500 ms [`SilenceGate`] to skip FFT work during silence.
//!
//! # Non-Responsibilities
//! - Does NOT create playback streams, modify PipeWire quantum/rate, or touch GPU uniforms.
//!
//! # Safety & Invariants
//! - Struct layouts and SPA constants verified directly against `/usr/include/pipewire-0.3/`
//!   and `/usr/include/spa-0.2/` via `const` size assertions.
//! - Teardown strictly stops the thread loop before destroying the stream and loop.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use super::DynLib;

/// Power-of-two capacity: 8,192 `f32` samples = 32 KiB lock-free ring buffer.
pub const AUDIO_RING_CAPACITY: usize = 8192;
/// Fixed FFT window size (radix-2).
pub const FFT_WINDOW_LEN: usize = 1024;
/// Number of logarithmically spaced output energy bands uploaded to `u_fft[32]`.
pub const FFT_BAND_COUNT: usize = 32;
/// Silence duration after which FFT computation pauses until non-silent audio resumes.
pub const SILENCE_TIMEOUT: Duration = Duration::from_millis(500);
/// Amplitude threshold below which a sample frame is considered silence.
pub const SILENCE_AMPLITUDE_EPS: f32 = 1e-4;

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

// SPA / PipeWire ABI constants verified against `/usr/include/pipewire-0.3/` and `/usr/include/spa-0.2/`.
const PW_ID_ANY: u32 = 0xFFFF_FFFF;
const PW_DIRECTION_INPUT: c_int = 0;
const PW_VERSION_STREAM_EVENTS: u32 = 2;
const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
const PW_STREAM_FLAG_RT_PROCESS: u32 = 1 << 4;

const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_OBJECT_FORMAT: u32 = 262_147;
const SPA_PARAM_ENUM_FORMAT: u32 = 3;
const SPA_PARAM_FORMAT: u32 = 4;
const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_AUDIO_FORMAT: u32 = 65_537;
const SPA_FORMAT_AUDIO_CHANNELS: u32 = 65_540;
const SPA_AUDIO_FORMAT_F32_LE: u32 = 283;
const SPA_AUDIO_FORMAT_F32P: u32 = 518;
const SPA_DATA_MEM_PTR: u32 = 1;
const SPA_DATA_MEM_FD: u32 = 2;

#[repr(C)]
struct spa_dict_item {
    key: *const c_char,
    value: *const c_char,
}

#[repr(C)]
struct spa_dict {
    flags: u32,
    n_items: u32,
    items: *const spa_dict_item,
}

#[repr(C)]
struct spa_chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct spa_data {
    r#type: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut spa_chunk,
}

#[repr(C)]
struct spa_buffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut spa_data,
}

#[repr(C)]
struct pw_buffer {
    buffer: *mut spa_buffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
    time: u64,
}

#[repr(C)]
struct pw_stream_events {
    version: u32,
    destroy: Option<unsafe extern "C" fn(data: *mut c_void)>,
    state_changed:
        Option<unsafe extern "C" fn(data: *mut c_void, old: c_int, state: c_int, error: *const c_char)>,
    control_info: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, control: *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, area: *mut c_void, size: u32)>,
    param_changed: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, param: *const spa_pod)>,
    add_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    remove_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    process: Option<unsafe extern "C" fn(data: *mut c_void)>,
    drained: Option<unsafe extern "C" fn(data: *mut c_void)>,
    command: Option<unsafe extern "C" fn(data: *mut c_void, command: *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(data: *mut c_void)>,
}

#[repr(C)]
struct spa_pod {
    size: u32,
    r#type: u32,
}

#[repr(C)]
struct spa_pod_object_body {
    r#type: u32,
    id: u32,
}

#[repr(C)]
struct spa_pod_prop_id {
    key: u32,
    flags: u32,
    value_size: u32,
    value_type: u32,
    id: u32,
    _pad: u32,
}

#[repr(C, align(8))]
struct AudioFormatPod {
    pod: spa_pod,
    body: spa_pod_object_body,
    media_type: spa_pod_prop_id,
    media_subtype: spa_pod_prop_id,
    audio_format: spa_pod_prop_id,
}

const _: () = assert!(std::mem::size_of::<spa_dict_item>() == 16);
const _: () = assert!(std::mem::size_of::<spa_dict>() == 16);
const _: () = assert!(std::mem::size_of::<spa_chunk>() == 16);
const _: () = assert!(std::mem::size_of::<spa_data>() == 40);
const _: () = assert!(std::mem::size_of::<spa_buffer>() == 24);
const _: () = assert!(std::mem::size_of::<pw_buffer>() == 40);
const _: () = assert!(std::mem::size_of::<pw_stream_events>() == 96);
const _: () = assert!(std::mem::offset_of!(pw_stream_events, param_changed) == 40);
const _: () = assert!(std::mem::offset_of!(pw_stream_events, process) == 64);

fn build_f32le_enum_format_pod() -> AudioFormatPod {
    AudioFormatPod {
        pod: spa_pod {
            size: (std::mem::size_of::<spa_pod_object_body>()
                + 3 * std::mem::size_of::<spa_pod_prop_id>()) as u32,
            r#type: SPA_TYPE_OBJECT,
        },
        body: spa_pod_object_body {
            r#type: SPA_TYPE_OBJECT_FORMAT,
            id: SPA_PARAM_ENUM_FORMAT,
        },
        media_type: spa_pod_prop_id {
            key: SPA_FORMAT_MEDIA_TYPE,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_MEDIA_TYPE_AUDIO,
            _pad: 0,
        },
        media_subtype: spa_pod_prop_id {
            key: SPA_FORMAT_MEDIA_SUBTYPE,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_MEDIA_SUBTYPE_RAW,
            _pad: 0,
        },
        audio_format: spa_pod_prop_id {
            key: SPA_FORMAT_AUDIO_FORMAT,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_AUDIO_FORMAT_F32_LE,
            _pad: 0,
        },
    }
}

/// Lock-free single-producer single-consumer audio ring buffer (8,192 `f32` = 32 KiB).
///
/// The producer (PipeWire RT `process` callback) writes mono-downmixed samples without locks,
/// allocations, or syscalls; the consumer (Stage render thread) drains latest samples safely.
pub struct SpscAudioRing {
    buf: Box<[std::cell::UnsafeCell<f32>; AUDIO_RING_CAPACITY]>,
    write_idx: AtomicUsize,
    read_idx: AtomicUsize,
}

// SAFETY: `SpscAudioRing` enforces strict SPSC ownership: only the producer writes `buf[w]`
// before publishing `write_idx` with `Release`, and only the consumer reads slots strictly
// behind `Acquire`-loaded `write_idx` before publishing `read_idx` with `Release`.
unsafe impl Sync for SpscAudioRing {}
// SAFETY: Owns heap buffer of `f32` values with atomic indices.
unsafe impl Send for SpscAudioRing {}

impl Default for SpscAudioRing {
    fn default() -> Self {
        Self::new()
    }
}

impl SpscAudioRing {
    pub fn new() -> Self {
        let mut vec = Vec::with_capacity(AUDIO_RING_CAPACITY);
        for _ in 0..AUDIO_RING_CAPACITY {
            vec.push(std::cell::UnsafeCell::new(0.0_f32));
        }
        let boxed: Box<[std::cell::UnsafeCell<f32>; AUDIO_RING_CAPACITY]> = match vec.try_into() {
            Ok(arr) => arr,
            Err(_) => unreachable!("exact capacity allocated"),
        };
        Self {
            buf: boxed,
            write_idx: AtomicUsize::new(0),
            read_idx: AtomicUsize::new(0),
        }
    }

    /// Push samples from the single producer thread. When the ring is full, drops trailing
    /// incoming samples rather than advancing `read_idx` so strict SPSC ownership is preserved
    /// and the RT callback never contends with the consumer thread.
    pub fn push(&self, samples: &[f32]) -> usize {
        let w = self.write_idx.load(Ordering::Relaxed);
        let r = self.read_idx.load(Ordering::Acquire);
        let avail = AUDIO_RING_CAPACITY.saturating_sub(w.wrapping_sub(r));
        let count = samples.len().min(avail);
        for (i, &sample) in samples[..count].iter().enumerate() {
            let slot = w.wrapping_add(i) & (AUDIO_RING_CAPACITY - 1);
            // SAFETY: Single producer owns slots in `[w, w + count)`, disjoint from consumer's
            // `[r, w)` region.
            unsafe {
                *self.buf[slot].get() = sample;
            }
        }
        self.write_idx.store(w.wrapping_add(count), Ordering::Release);
        count
    }

    /// Pop up to `out.len()` samples into `out` from the single consumer thread.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let r = self.read_idx.load(Ordering::Relaxed);
        let w = self.write_idx.load(Ordering::Acquire);
        let avail = w.wrapping_sub(r);
        let count = out.len().min(avail);
        for (i, dst) in out[..count].iter_mut().enumerate() {
            let slot = r.wrapping_add(i) & (AUDIO_RING_CAPACITY - 1);
            // SAFETY: Consumer reads slots strictly published via `write_idx` Release store.
            *dst = unsafe { *self.buf[slot].get() };
        }
        self.read_idx.store(r.wrapping_add(count), Ordering::Release);
        count
    }

    pub fn len(&self) -> usize {
        let w = self.write_idx.load(Ordering::Acquire);
        let r = self.read_idx.load(Ordering::Acquire);
        w.wrapping_sub(r)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Pauses FFT computation after [`SILENCE_TIMEOUT`] (500 ms) of continuous silence.
#[derive(Debug, Clone, Copy)]
pub struct SilenceGate {
    timeout: Duration,
    elapsed_silence: Duration,
    is_paused: bool,
}

impl Default for SilenceGate {
    fn default() -> Self {
        Self::new(SILENCE_TIMEOUT)
    }
}

impl SilenceGate {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            elapsed_silence: Duration::ZERO,
            is_paused: true,
        }
    }

    /// Update the gate with the peak absolute sample amplitude observed during `elapsed`.
    /// Returns `true` when FFT computation should run (audio is active), or `false` when paused.
    pub fn update(&mut self, peak_amplitude: f32, elapsed: Duration) -> bool {
        if peak_amplitude.is_finite() && peak_amplitude > SILENCE_AMPLITUDE_EPS {
            self.elapsed_silence = Duration::ZERO;
            self.is_paused = false;
            return true;
        }
        self.elapsed_silence = self.elapsed_silence.saturating_add(elapsed);
        if self.elapsed_silence >= self.timeout {
            self.is_paused = true;
        }
        !self.is_paused
    }

    pub fn is_paused(&self) -> bool {
        self.is_paused
    }
}

/// Compute 32 normalized logarithmically-spaced FFT energy bands from a 1024-sample window.
///
/// Applies a Hann window followed by an in-place radix-2 Cooley-Tukey FFT and maps bins
/// `1..=512` across 32 log-spaced bands clamped to `0.0..=1.0`.
pub fn compute_fft32_bands(samples: &[f32; FFT_WINDOW_LEN]) -> [f32; FFT_BAND_COUNT] {
    let mut re = [0.0_f32; FFT_WINDOW_LEN];
    let mut im = [0.0_f32; FFT_WINDOW_LEN];
    let denom = (FFT_WINDOW_LEN - 1) as f32;
    for i in 0..FFT_WINDOW_LEN {
        let w = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / denom).cos());
        let s = if samples[i].is_finite() { samples[i] } else { 0.0 };
        re[i] = s * w;
    }

    fft_radix2_in_place(&mut re, &mut im);

    let nyquist_bins = FFT_WINDOW_LEN / 2;
    let mut bands = [0.0_f32; FFT_BAND_COUNT];
    let log_min = 1.0_f32.ln();
    let log_max = (nyquist_bins as f32).ln();
    let norm = 2.0 / (FFT_WINDOW_LEN as f32);

    for (band_idx, band_out) in bands.iter_mut().enumerate() {
        let t0 = band_idx as f32 / FFT_BAND_COUNT as f32;
        let t1 = (band_idx + 1) as f32 / FFT_BAND_COUNT as f32;
        let b0 = ((log_min + (log_max - log_min) * t0).exp().floor() as usize).clamp(1, nyquist_bins - 1);
        let b1 = ((log_min + (log_max - log_min) * t1).exp().ceil() as usize).clamp(b0 + 1, nyquist_bins);

        let mut peak = 0.0_f32;
        for k in b0..b1 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * norm;
            if mag > peak {
                peak = mag;
            }
        }
        // Soft logarithmic compression keeps subtle music reactive without saturating on peaks.
        let shaped = (1.0 + peak * 12.0).ln() / (1.0 + 12.0_f32).ln();
        *band_out = shaped.clamp(0.0, 1.0);
    }
    bands
}

fn fft_radix2_in_place(re: &mut [f32; FFT_WINDOW_LEN], im: &mut [f32; FFT_WINDOW_LEN]) {
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..FFT_WINDOW_LEN {
        let mut bit = FFT_WINDOW_LEN >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // Cooley-Tukey butterfly stages.
    let mut len = 2usize;
    while len <= FFT_WINDOW_LEN {
        let half = len >> 1;
        let angle = -std::f32::consts::TAU / len as f32;
        let w_step_re = angle.cos();
        let w_step_im = angle.sin();
        let mut start = 0usize;
        while start < FFT_WINDOW_LEN {
            let mut wr = 1.0_f32;
            let mut wi = 0.0_f32;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let tr = wr * re[v_idx] - wi * im[v_idx];
                let ti = wr * im[v_idx] + wi * re[v_idx];
                re[v_idx] = re[u_idx] - tr;
                im[v_idx] = im[u_idx] - ti;
                re[u_idx] += tr;
                im[u_idx] += ti;

                let next_wr = wr * w_step_re - wi * w_step_im;
                wi = wr * w_step_im + wi * w_step_re;
                wr = next_wr;
            }
            start += len;
        }
        len <<= 1;
    }
}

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
    ring: SpscAudioRing,
    channels: AtomicU32,
    planar: AtomicBool,
    stream: *mut c_void,
    dequeue_buffer: unsafe extern "C" fn(stream: *mut c_void) -> *mut pw_buffer,
    queue_buffer: unsafe extern "C" fn(stream: *mut c_void, buffer: *mut pw_buffer) -> c_int,
}

// SAFETY: `CallbackState` is owned by `PipewireMonitor` on a `Box` whose address stays pinned
// for the entire lifetime of the PipeWire stream; `stream` and fn pointers are only used on
// PipeWire's RT thread inside `process`.
unsafe impl Send for CallbackState {}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const spa_pod) {
    if data.is_null() || param.is_null() || id != SPA_PARAM_FORMAT {
        return;
    }
    // SAFETY: PipeWire guarantees `data` points to our pinned `CallbackState` and `param` points
    // to a valid `spa_pod` object for the duration of the callback.
    let state = unsafe { &*(data as *const CallbackState) };
    // SAFETY: `param` is non-null and aligned per SPA pod ABI.
    let pod = unsafe { &*param };
    if pod.r#type != SPA_TYPE_OBJECT || (pod.size as usize) < std::mem::size_of::<spa_pod_object_body>() {
        return;
    }
    let body_bytes = (param as *const u8).wrapping_add(std::mem::size_of::<spa_pod>());
    let total = pod.size as usize;
    let mut offset = std::mem::size_of::<spa_pod_object_body>();
    while offset + 16 <= total {
        // SAFETY: Bounds checked against `pod.size`.
        let key = unsafe { (body_bytes.add(offset) as *const u32).read_unaligned() };
        // SAFETY: Bounds checked against `pod.size`.
        let val_size = unsafe { (body_bytes.add(offset + 8) as *const u32).read_unaligned() } as usize;
        let payload_off = offset + 16;
        if payload_off + 4 <= total {
            // SAFETY: Bounds checked above.
            let val = unsafe { (body_bytes.add(payload_off) as *const u32).read_unaligned() };
            if key == SPA_FORMAT_AUDIO_CHANNELS && (1..=16).contains(&val) {
                state.channels.store(val, Ordering::Release);
            } else if key == SPA_FORMAT_AUDIO_FORMAT {
                state.planar.store(val == SPA_AUDIO_FORMAT_F32P, Ordering::Release);
            }
        }
        let padded = (val_size + 7) & !7;
        offset = payload_off.saturating_add(padded);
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
    if state.stream.is_null() {
        return;
    }
    // SAFETY: `pw_stream_dequeue_buffer` is explicitly RT-safe inside `on_process`.
    let pw_buf = unsafe { (state.dequeue_buffer)(state.stream) };
    if pw_buf.is_null() {
        return;
    }
    // SAFETY: Non-null `pw_buf` returned by PipeWire.
    let spa_buf = unsafe { (*pw_buf).buffer };
    if !spa_buf.is_null() {
        // SAFETY: Non-null `spa_buf` owned until `pw_stream_queue_buffer`.
        let (n_datas, datas) = unsafe { ((*spa_buf).n_datas as usize, (*spa_buf).datas) };
        if n_datas > 0 && !datas.is_null() {
            let channels = state.channels.load(Ordering::Acquire).max(1) as usize;
            let planar = state.planar.load(Ordering::Acquire);
            let mut mono_stack = [0.0_f32; 512];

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

                if planar {
                    let frames = sample_count.min(mono_stack.len());
                    for (i, dst) in mono_stack[..frames].iter_mut().enumerate() {
                        // SAFETY: Bounds checked against `sz` and `maxsize`.
                        *dst = unsafe {
                            ((d0.data as *const u8).add(off + i * 4) as *const f32).read_unaligned()
                        };
                    }
                    state.ring.push(&mono_stack[..frames]);
                } else {
                    let frames = (sample_count / channels).min(mono_stack.len());
                    let inv_ch = 1.0 / channels as f32;
                    for (f, dst) in mono_stack.iter_mut().enumerate().take(frames) {
                        let mut sum = 0.0_f32;
                        for ch in 0..channels {
                            let idx = (f * channels + ch) * 4;
                            // SAFETY: Bounds checked against `sample_count * 4 <= sz`.
                            sum += unsafe {
                                ((d0.data as *const u8).add(off + idx) as *const f32).read_unaligned()
                            };
                        }
                        *dst = sum * inv_ch;
                    }
                    state.ring.push(&mono_stack[..frames]);
                }
            }
        }
    }
    // SAFETY: Returns the dequeued buffer back to PipeWire inside `on_process`.
    let _ = unsafe { (state.queue_buffer)(state.stream, pw_buf) };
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
        let vtable = PwVtable::load()?;
        // SAFETY: `pw_init(NULL, NULL)` is ref-counted and safe in PipeWire 0.3.
        unsafe {
            (vtable.pw_init)(std::ptr::null_mut(), std::ptr::null_mut());
        }

        let loop_name = c"niridesk-stage-fft-loop";
        // SAFETY: Valid NUL-terminated loop name and NULL props dict.
        let thread_loop = unsafe { (vtable.pw_thread_loop_new)(loop_name.as_ptr(), std::ptr::null()) };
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
            .map(|(k, v)| {
                (
                    CString::new(*k).expect("static prop key"),
                    CString::new(*v).expect("static prop val"),
                )
            })
            .collect();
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
            unsafe { (vtable.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_properties_new_dict returned null".to_string());
        }

        let mut callback_state = Box::new(CallbackState {
            ring: SpscAudioRing::new(),
            channels: AtomicU32::new(2),
            planar: AtomicBool::new(false),
            stream: std::ptr::null_mut(),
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
            unsafe { (vtable.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_stream_new_simple returned null".to_string());
        }
        callback_state.stream = stream;

        let pod = build_f32le_enum_format_pod();
        let mut params = [&pod.pod as *const spa_pod];
        let flags = PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS;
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
            unsafe {
                (vtable.pw_stream_destroy)(stream);
                (vtable.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!("pw_stream_connect failed with code {rc}"));
        }

        // SAFETY: Stream is connected prior to launching the PipeWire thread loop.
        let start_rc = unsafe { (vtable.pw_thread_loop_start)(thread_loop) };
        if start_rc < 0 {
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

    /// Drain new samples from the lock-free ring and return the current 32 FFT bands.
    ///
    /// Returns zeros and skips FFT math once [`SilenceGate`] pauses after 500 ms of silence.
    pub fn poll_fft32(&mut self, elapsed: Duration) -> [f32; FFT_BAND_COUNT] {
        let mut temp = [0.0_f32; FFT_WINDOW_LEN];
        let popped = self.callback_state.ring.pop(&mut temp);

        let mut peak = 0.0_f32;
        if popped > 0 {
            for &s in &temp[..popped] {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
            if popped >= FFT_WINDOW_LEN {
                self.rolling_window.copy_from_slice(&temp[popped - FFT_WINDOW_LEN..popped]);
            } else {
                let keep = FFT_WINDOW_LEN - popped;
                self.rolling_window.copy_within(popped..FFT_WINDOW_LEN, 0);
                self.rolling_window[keep..].copy_from_slice(&temp[..popped]);
            }
        }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_monitor_properties_omit_latency_and_rate_forcing() {
        let keys: Vec<&str> = PASSIVE_MONITOR_PROPERTIES.iter().map(|(k, _)| *k).collect();
        assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("node.passive", "true")));
        assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.type", "Audio")));
        assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.category", "Capture")));
        assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.role", "DSP")));
        assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("stream.capture.sink", "true")));

        for forbidden in ["node.latency", "node.force-quantum", "node.rate", "node.force-rate"] {
            assert!(
                !keys.contains(&forbidden),
                "passive FFT monitor must NOT set {forbidden}"
            );
        }
    }

    #[test]
    fn spsc_audio_ring_handles_wrap_around_and_exact_fifo() {
        let ring = SpscAudioRing::new();
        assert!(ring.is_empty());

        let chunk: Vec<f32> = (0..6000).map(|i| i as f32).collect();
        assert_eq!(ring.push(&chunk), 6000);
        assert_eq!(ring.len(), 6000);

        let mut out = vec![0.0_f32; 5000];
        assert_eq!(ring.pop(&mut out), 5000);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[4999], 4999.0);
        assert_eq!(ring.len(), 1000);

        // Second push wraps across the 8,192 boundary cleanly.
        let chunk2: Vec<f32> = (10_000..15_000).map(|i| i as f32).collect();
        assert_eq!(ring.push(&chunk2), 5000);
        let mut out2 = vec![0.0_f32; 6000];
        assert_eq!(ring.pop(&mut out2), 6000);
        assert_eq!(out2[0], 5000.0);
        assert_eq!(out2[999], 5999.0);
        assert_eq!(out2[1000], 10_000.0);
        assert_eq!(out2[5999], 14_999.0);
        assert!(ring.is_empty());
    }

    #[test]
    fn fft32_bands_detects_440hz_sine_bin_accurately() {
        let sample_rate = 48_000.0_f32;
        let freq = 440.0_f32;
        let mut samples = [0.0_f32; FFT_WINDOW_LEN];
        for (i, dst) in samples.iter_mut().enumerate() {
            *dst = (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin();
        }
        let bands = compute_fft32_bands(&samples);
        assert!(bands.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));

        let (peak_band, &peak_val) = bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("non-empty bands");
        assert!(peak_val > 0.6, "expected strong 440 Hz peak, got {peak_val}");

        // Expected FFT bin for 440 Hz at 48 kHz / 1024 pts is ~9.39; log mapping over [1, 512]
        // places bin 9 in band floor(32 * ln(9) / ln(512)) = 11.
        let expected_bin = freq * FFT_WINDOW_LEN as f32 / sample_rate;
        let expected_band = (FFT_BAND_COUNT as f32 * expected_bin.ln() / (FFT_WINDOW_LEN as f32 * 0.5).ln())
            .round() as isize;
        assert!(
            (peak_band as isize - expected_band).abs() <= 1,
            "peak_band={peak_band} expected~={expected_band} (bin={expected_bin:.2})"
        );
    }

    #[test]
    fn silence_gate_pauses_after_500ms_and_resumes_immediately() {
        let mut gate = SilenceGate::default();
        assert!(gate.is_paused());
        assert!(gate.update(0.25, Duration::from_millis(16)));
        assert!(!gate.is_paused());

        assert!(gate.update(0.0, Duration::from_millis(250)));
        assert!(gate.update(0.0, Duration::from_millis(249)));
        assert!(!gate.is_paused());

        assert!(!gate.update(0.0, Duration::from_millis(1)));
        assert!(gate.is_paused());

        assert!(gate.update(0.01, Duration::from_millis(16)));
        assert!(!gate.is_paused());
    }
}
