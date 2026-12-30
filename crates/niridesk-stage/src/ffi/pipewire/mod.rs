//! Optional runtime `dlopen("libpipewire-0.3.so.0")` passive monitor FFT engine.
//!
//! # Responsibilities
//! - Declares ABI-verified PipeWire/SPA structs and bounds-checked pod parsing in [`abi`].
//! - Provides a lock-free 32 KiB [`SpscAudioRing`], [`SilenceGate`], zero-lag ring draining, and
//!   1024-point Hann-windowed radix-2 Cooley-Tukey FFT in [`dsp`].
//! - Hosts the passive monitor stream with `AtomicPtr` stream handle and multi-channel planar
//!   downmix in [`monitor`].
//!
//! # Non-Responsibilities
//! - Does NOT initialize GTK4, GDK4, `tokio`, or create playback streams.
//! - Does NOT force `node.latency`, `node.force-quantum`, `node.rate`, or `node.force-rate`.

// C ABI PipeWire/SPA structs and constants mirror system headers for runtime `dlopen` loading.
#![allow(non_camel_case_types, dead_code)]

mod abi;
mod dsp;
mod inbox;
mod monitor;

#[cfg(test)]
mod tests;

pub use dsp::{
    AUDIO_RING_CAPACITY, FFT_BAND_COUNT, FFT_WINDOW_LEN, SILENCE_AMPLITUDE_EPS, SILENCE_TIMEOUT,
    SilenceGate, SpscAudioRing, compute_fft32_bands,
};
pub use monitor::{PASSIVE_MONITOR_PROPERTIES, PipewireMonitor};
