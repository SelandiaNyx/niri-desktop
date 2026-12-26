//! Unit tests for `niridesk-stage::ffi::pipewire` ABI parsing, ring draining, and FFT.

use std::time::Duration;

use super::abi::{
    SPA_AUDIO_FORMAT_F32_LE, SPA_AUDIO_FORMAT_F32P, SPA_FORMAT_AUDIO_CHANNELS,
    SPA_FORMAT_AUDIO_FORMAT, SPA_PARAM_FORMAT, SPA_TYPE_ID, SPA_TYPE_OBJECT_FORMAT,
    parse_audio_format_pod_body,
};
use super::dsp::drain_ring_into_window;
use super::*;

fn push_pod_prop_u32(out: &mut Vec<u8>, key: u32, val: u32) {
    out.extend_from_slice(&key.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes()); // flags
    out.extend_from_slice(&4u32.to_ne_bytes()); // value_size
    out.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes()); // value_type
    out.extend_from_slice(&val.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes()); // 8-byte alignment pad
}

#[test]
fn passive_monitor_properties_omit_latency_and_rate_forcing() {
    let keys: Vec<&str> = PASSIVE_MONITOR_PROPERTIES.iter().map(|(k, _)| *k).collect();
    assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("node.passive", "true")));
    assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.type", "Audio")));
    assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.category", "Capture")));
    assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("media.role", "DSP")));
    assert!(PASSIVE_MONITOR_PROPERTIES.contains(&("stream.capture.sink", "true")));

    for forbidden in [
        "node.latency",
        "node.force-quantum",
        "node.rate",
        "node.force-rate",
    ] {
        assert!(
            !keys.contains(&forbidden),
            "passive FFT monitor must NOT set {forbidden}"
        );
    }
}

#[test]
fn parse_audio_format_pod_body_reads_channels_and_planar_and_rejects_malformed_props() {
    let mut body = Vec::new();
    body.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    body.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 2);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32P);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(2), Some(true)));

    let mut body6 = Vec::new();
    body6.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    body6.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_u32(&mut body6, SPA_FORMAT_AUDIO_CHANNELS, 6);
    push_pod_prop_u32(&mut body6, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32_LE);
    assert_eq!(parse_audio_format_pod_body(&body6), (Some(6), Some(false)));

    // Truncated value_size=2 must be ignored cleanly.
    let mut short_val = Vec::new();
    short_val.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    short_val.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    short_val.extend_from_slice(&SPA_FORMAT_AUDIO_CHANNELS.to_ne_bytes());
    short_val.extend_from_slice(&0u32.to_ne_bytes());
    short_val.extend_from_slice(&2u32.to_ne_bytes()); // < 4 bytes
    short_val.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    short_val.extend_from_slice(&4u32.to_ne_bytes());
    short_val.extend_from_slice(&0u32.to_ne_bytes());
    assert_eq!(parse_audio_format_pod_body(&short_val), (None, None));

    // Overflowing value_size=u32::MAX must terminate cleanly without panic or infinite loop.
    let mut bad_size = Vec::new();
    bad_size.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    bad_size.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    bad_size.extend_from_slice(&SPA_FORMAT_AUDIO_CHANNELS.to_ne_bytes());
    bad_size.extend_from_slice(&0u32.to_ne_bytes());
    bad_size.extend_from_slice(&u32::MAX.to_ne_bytes());
    bad_size.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    bad_size.extend_from_slice(&2u32.to_ne_bytes());
    bad_size.extend_from_slice(&0u32.to_ne_bytes());
    assert_eq!(parse_audio_format_pod_body(&bad_size), (None, None));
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
fn drain_ring_into_window_keeps_latest_samples_and_full_peak_without_lag() {
    let ring = SpscAudioRing::new();
    let mut samples = vec![0.0_f32; 2500];
    samples[100] = 0.9;
    for (i, slot) in samples[2500 - FFT_WINDOW_LEN..].iter_mut().enumerate() {
        *slot = (i + 1) as f32 * 0.0005;
    }
    assert_eq!(ring.push(&samples), 2500);

    let mut window = [0.0_f32; FFT_WINDOW_LEN];
    let peak = drain_ring_into_window(&ring, &mut window);
    assert!(ring.is_empty());
    assert!(peak >= 0.89, "expected impulse peak >= 0.89, got {peak}");
    assert_eq!(window, samples[2500 - FFT_WINDOW_LEN..]);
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
    let expected_band =
        (FFT_BAND_COUNT as f32 * expected_bin.ln() / (FFT_WINDOW_LEN as f32 * 0.5).ln()).round()
            as isize;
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

#[test]
fn fft32_bands_scrubs_non_finite_and_extreme_samples() {
    let mut samples = [0.0_f32; FFT_WINDOW_LEN];
    for (i, dst) in samples.iter_mut().enumerate() {
        *dst = match i % 5 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => f32::MAX,
            _ => -f32::MAX,
        };
    }
    let bands = compute_fft32_bands(&samples);
    assert!(
        bands.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
        "FFT bands must remain finite in [0, 1] for hostile inputs"
    );
}

#[test]
fn spsc_audio_ring_full_empty_and_zero_length_boundaries() {
    let ring = SpscAudioRing::default();
    assert!(ring.is_empty());
    assert_eq!(ring.len(), 0);
    assert_eq!(ring.push(&[]), 0);

    let mut empty_out = [0.0_f32; 8];
    assert_eq!(ring.pop(&mut empty_out), 0);
    assert_eq!(ring.pop(&mut []), 0);

    let overflow_input: Vec<f32> = (0..(AUDIO_RING_CAPACITY + 128)).map(|i| i as f32).collect();
    assert_eq!(ring.push(&overflow_input), AUDIO_RING_CAPACITY);
    assert_eq!(ring.len(), AUDIO_RING_CAPACITY);
    assert!(!ring.is_empty());
    assert_eq!(ring.push(&[999.0]), 0);

    let mut drained = vec![0.0_f32; AUDIO_RING_CAPACITY + 16];
    assert_eq!(ring.pop(&mut drained), AUDIO_RING_CAPACITY);
    assert_eq!(drained[0], 0.0);
    assert_eq!(drained[AUDIO_RING_CAPACITY - 1], (AUDIO_RING_CAPACITY - 1) as f32);
    assert!(ring.is_empty());
}

#[test]
fn drain_ring_into_window_handles_empty_partial_shift_and_non_finite_peak() {
    let ring = SpscAudioRing::new();
    let mut window = [0.0_f32; FFT_WINDOW_LEN];
    for (i, slot) in window.iter_mut().enumerate() {
        *slot = i as f32;
    }
    let initial_last = window[FFT_WINDOW_LEN - 1];
    let expected_shifted_zero = window[16];

    assert_eq!(drain_ring_into_window(&ring, &mut window), 0.0);
    assert_eq!(window[FFT_WINDOW_LEN - 1], initial_last);

    let mut partial = [0.0_f32; 16];
    partial[0] = f32::NAN;
    partial[1] = f32::INFINITY;
    partial[2] = f32::NEG_INFINITY;
    partial[15] = -0.42;
    assert_eq!(ring.push(&partial), 16);

    let peak = drain_ring_into_window(&ring, &mut window);
    assert!(ring.is_empty());
    assert!((peak - 0.42).abs() < 1e-6, "expected finite peak 0.42, got {peak}");
    assert_eq!(window[0], expected_shifted_zero);
    assert_eq!(window[FFT_WINDOW_LEN - 17], initial_last);
    assert_eq!(window[FFT_WINDOW_LEN - 1], -0.42);
}

#[test]
fn silence_gate_handles_non_finite_and_exact_threshold_boundaries() {
    let mut gate = SilenceGate::new(Duration::from_millis(100));
    assert!(gate.is_paused());

    for amp in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, SILENCE_AMPLITUDE_EPS] {
        assert!(!gate.update(amp, Duration::from_millis(50)));
        assert!(gate.is_paused());
    }

    assert!(gate.update(SILENCE_AMPLITUDE_EPS * 2.0, Duration::from_millis(1)));
    assert!(!gate.is_paused());

    assert!(gate.update(SILENCE_AMPLITUDE_EPS, Duration::from_millis(99)));
    assert!(!gate.is_paused());
    assert!(!gate.update(SILENCE_AMPLITUDE_EPS, Duration::from_millis(1)));
    assert!(gate.is_paused());
}

#[test]
fn parse_audio_format_pod_body_handles_short_body_and_channel_bounds() {
    assert_eq!(parse_audio_format_pod_body(&[]), (None, None));
    assert_eq!(parse_audio_format_pod_body(&[0u8; 7]), (None, None));

    let mut body = Vec::new();
    body.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    body.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 0);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 17);
    assert_eq!(parse_audio_format_pod_body(&body), (None, None));

    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 1);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(1), None));

    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 16);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32_LE);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(16), Some(false)));
}
