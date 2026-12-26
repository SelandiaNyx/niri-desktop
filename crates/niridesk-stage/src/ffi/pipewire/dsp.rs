//! Lock-free SPSC audio ring buffer, silence gate, zero-lag drainer, and 1024-pt radix-2 FFT.
//!
//! # Responsibilities
//! - Provides a 32 KiB [`SpscAudioRing`] (8,192 `f32` samples) written in the RT callback with
//!   zero heap allocations, locks, or syscalls.
//! - Drains queued ring samples into the rolling FFT window ([`drain_ring_into_window`]) without
//!   lag while capturing peak amplitude across every drained sample.
//! - Computes 32 log-spaced normalized FFT energy bands ([`compute_fft32_bands`]) and pauses
//!   computation after [`SILENCE_TIMEOUT`] via [`SilenceGate`].
//!
//! # Non-Responsibilities
//! - Does NOT call PipeWire APIs or perform `dlopen`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
            // Defensive zero-initialized fallback; `vec` is always allocated to exact length.
            Err(_) => Box::new(std::array::from_fn(|_| std::cell::UnsafeCell::new(0.0_f32))),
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
        self.write_idx
            .store(w.wrapping_add(count), Ordering::Release);
        count
    }

    /// Pop up to `out.len()` samples into `out` from the single consumer thread.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let r = self.read_idx.load(Ordering::Relaxed);
        let w = self.write_idx.load(Ordering::Acquire);
        let avail = w.wrapping_sub(r).min(AUDIO_RING_CAPACITY);
        let count = out.len().min(avail);
        for (i, dst) in out[..count].iter_mut().enumerate() {
            let slot = r.wrapping_add(i) & (AUDIO_RING_CAPACITY - 1);
            // SAFETY: Consumer reads slots strictly published via `write_idx` Release store.
            *dst = unsafe { *self.buf[slot].get() };
        }
        self.read_idx
            .store(r.wrapping_add(count), Ordering::Release);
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

/// Drain up to `AUDIO_RING_CAPACITY` queued samples into `rolling_window` so the FFT always
/// reflects the newest audio with zero FIFO lag while reporting the peak amplitude across all
/// drained samples.
pub(super) fn drain_ring_into_window(
    ring: &SpscAudioRing,
    rolling_window: &mut [f32; FFT_WINDOW_LEN],
) -> f32 {
    let mut temp = [0.0_f32; FFT_WINDOW_LEN];
    let mut remaining = AUDIO_RING_CAPACITY;
    let mut peak = 0.0_f32;
    while remaining > 0 {
        let take = remaining.min(FFT_WINDOW_LEN);
        let popped = ring.pop(&mut temp[..take]);
        if popped == 0 {
            break;
        }
        remaining = remaining.saturating_sub(popped);
        for &s in &temp[..popped] {
            if s.is_finite() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
        }
        if popped >= FFT_WINDOW_LEN {
            rolling_window.copy_from_slice(&temp[popped - FFT_WINDOW_LEN..popped]);
        } else {
            let keep = FFT_WINDOW_LEN - popped;
            rolling_window.copy_within(popped..FFT_WINDOW_LEN, 0);
            rolling_window[keep..].copy_from_slice(&temp[..popped]);
        }
    }
    peak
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
        let s = if samples[i].is_finite() {
            // Bound extreme finite samples so butterfly squares cannot overflow to Inf/NaN.
            samples[i].clamp(-1.0e6, 1.0e6)
        } else {
            0.0
        };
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
        let b0 = ((log_min + (log_max - log_min) * t0).exp().floor() as usize)
            .clamp(1, nyquist_bins - 1);
        let b1 = ((log_min + (log_max - log_min) * t1).exp().ceil() as usize)
            .clamp(b0 + 1, nyquist_bins);

        let mut peak = 0.0_f32;
        for k in b0..b1 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * norm;
            if mag.is_finite() && mag > peak {
                peak = mag;
            }
        }
        // Soft logarithmic compression keeps subtle music reactive without saturating on peaks.
        let shaped = (1.0 + peak * 12.0).ln() / (1.0 + 12.0_f32).ln();
        *band_out = if shaped.is_finite() {
            shaped.clamp(0.0, 1.0)
        } else {
            0.0
        };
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
