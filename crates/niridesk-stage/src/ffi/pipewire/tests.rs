//! Unit tests for `niridesk-stage::ffi::pipewire` ABI parsing, ring draining, and FFT.

use std::time::Duration;

use super::abi::{
    AudioFormatPod, SPA_AUDIO_FORMAT_F32_LE, SPA_AUDIO_FORMAT_F32P, SPA_FORMAT_AUDIO_CHANNELS,
    SPA_FORMAT_AUDIO_FORMAT, SPA_FORMAT_MEDIA_SUBTYPE, SPA_FORMAT_MEDIA_TYPE,
    SPA_MEDIA_SUBTYPE_RAW, SPA_MEDIA_TYPE_AUDIO, SPA_PARAM_ENUM_FORMAT, SPA_PARAM_FORMAT,
    SPA_TYPE_ID, SPA_TYPE_OBJECT, SPA_TYPE_OBJECT_FORMAT, build_f32le_enum_format_pod,
    parse_audio_format_pod_body, spa_pod_object_body, spa_pod_prop_id,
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

fn push_pod_prop_raw(out: &mut Vec<u8>, key: u32, value_type: u32, payload: &[u8]) {
    out.extend_from_slice(&key.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes()); // flags
    out.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    out.extend_from_slice(&value_type.to_ne_bytes());
    out.extend_from_slice(payload);
    let pad = (8 - (payload.len() % 8)) % 8;
    out.resize(out.len() + pad, 0);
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

    // All keys/values must be non-empty, unique-keyed, and CString-safe (no interior NUL).
    let mut seen = std::collections::HashSet::new();
    for &(k, v) in PASSIVE_MONITOR_PROPERTIES {
        assert!(!k.is_empty() && !v.is_empty());
        assert!(!k.contains('\0') && !v.contains('\0'));
        assert!(seen.insert(k), "duplicate PipeWire property key: {k}");
    }
}

#[test]
fn build_f32le_enum_format_pod_sets_aligned_spa_header_and_props() {
    assert_eq!(std::mem::align_of::<AudioFormatPod>(), 8);
    let pod = build_f32le_enum_format_pod();
    let expected_size =
        std::mem::size_of::<spa_pod_object_body>() + 3 * std::mem::size_of::<spa_pod_prop_id>();
    assert_eq!(pod.pod.size as usize, expected_size);
    assert_eq!(pod.pod.r#type, SPA_TYPE_OBJECT);
    assert_eq!(pod.body.r#type, SPA_TYPE_OBJECT_FORMAT);
    assert_eq!(pod.body.id, SPA_PARAM_ENUM_FORMAT);

    for (prop, key, id) in [
        (&pod.media_type, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO),
        (
            &pod.media_subtype,
            SPA_FORMAT_MEDIA_SUBTYPE,
            SPA_MEDIA_SUBTYPE_RAW,
        ),
        (
            &pod.audio_format,
            SPA_FORMAT_AUDIO_FORMAT,
            SPA_AUDIO_FORMAT_F32_LE,
        ),
    ] {
        assert_eq!(prop.key, key);
        assert_eq!(prop.flags, 0);
        assert_eq!(prop.value_size, 4);
        assert_eq!(prop.value_type, SPA_TYPE_ID);
        assert_eq!(prop.id, id);
        assert_eq!(prop._pad, 0);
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

    // Overflowing value_size near u32::MAX must terminate cleanly without panic or loop.
    for huge_size in [u32::MAX, u32::MAX - 6, u32::MAX - 7] {
        let mut bad_size = Vec::new();
        bad_size.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
        bad_size.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
        bad_size.extend_from_slice(&SPA_FORMAT_AUDIO_CHANNELS.to_ne_bytes());
        bad_size.extend_from_slice(&0u32.to_ne_bytes());
        bad_size.extend_from_slice(&huge_size.to_ne_bytes());
        bad_size.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
        bad_size.extend_from_slice(&2u32.to_ne_bytes());
        bad_size.extend_from_slice(&0u32.to_ne_bytes());
        assert_eq!(parse_audio_format_pod_body(&bad_size), (None, None));
    }
}

#[test]
fn parse_audio_format_pod_body_handles_short_body_and_channel_bounds() {
    assert_eq!(parse_audio_format_pod_body(&[]), (None, None));
    assert_eq!(parse_audio_format_pod_body(&[0u8; 7]), (None, None));
    assert_eq!(parse_audio_format_pod_body(&[0u8; 8]), (None, None));
    assert_eq!(parse_audio_format_pod_body(&[0u8; 23]), (None, None));

    let mut body = Vec::new();
    body.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    body.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 0);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 17);
    assert_eq!(parse_audio_format_pod_body(&body), (None, None));

    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 1);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(1), None));

    // Invalid out-of-range channel count after a valid one must not clobber the valid value.
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 99);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(1), None));

    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 16);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32_LE);
    assert_eq!(parse_audio_format_pod_body(&body), (Some(16), Some(false)));
}

#[test]
fn parse_audio_format_pod_body_skips_zero_and_unaligned_size_props_and_exact_end() {
    let mut body = Vec::new();
    body.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    body.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    // Zero-sized unknown property followed by 5-byte unknown property (padded to 8 bytes).
    push_pod_prop_raw(&mut body, 999, 0, &[]);
    push_pod_prop_raw(&mut body, 1000, 0, &[1, 2, 3, 4, 5]);
    push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 4);
    // Final property with NO trailing 4-byte alignment pad so payload_end == body.len().
    body.extend_from_slice(&SPA_FORMAT_AUDIO_FORMAT.to_ne_bytes());
    body.extend_from_slice(&0u32.to_ne_bytes());
    body.extend_from_slice(&4u32.to_ne_bytes());
    body.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    body.extend_from_slice(&SPA_AUDIO_FORMAT_F32P.to_ne_bytes());
    assert_eq!(parse_audio_format_pod_body(&body), (Some(4), Some(true)));

    // Non-`SPA_TYPE_ID` properties (e.g. a `Choice` pod) with `key == SPA_FORMAT_AUDIO_FORMAT`
    // must be ignored rather than misdecoded as a bare `u32` format ID.
    let mut non_id = Vec::new();
    non_id.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    non_id.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_raw(&mut non_id, SPA_FORMAT_AUDIO_FORMAT, 99, &0u32.to_ne_bytes());
    push_pod_prop_raw(
        &mut non_id,
        SPA_FORMAT_AUDIO_FORMAT,
        19, // SPA_TYPE_Choice
        &SPA_AUDIO_FORMAT_F32P.to_ne_bytes(),
    );
    assert_eq!(parse_audio_format_pod_body(&non_id), (None, None));

    // A valid `SPA_TYPE_ID` format property after non-ID ones still parses cleanly, and a
    // trailing non-ID property must not overwrite the previously decoded value.
    push_pod_prop_u32(&mut non_id, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32P);
    push_pod_prop_raw(
        &mut non_id,
        SPA_FORMAT_AUDIO_FORMAT,
        99,
        &SPA_AUDIO_FORMAT_F32_LE.to_ne_bytes(),
    );
    assert_eq!(parse_audio_format_pod_body(&non_id), (None, Some(true)));
}

#[test]
fn parse_audio_format_pod_body_rejects_wrong_object_type_or_param_id() {
    for (obj_type, obj_id) in [
        (0, SPA_PARAM_FORMAT),
        (SPA_TYPE_OBJECT, SPA_PARAM_FORMAT),
        (SPA_TYPE_OBJECT_FORMAT + 1, SPA_PARAM_FORMAT),
        (SPA_TYPE_OBJECT_FORMAT, 0),
        (SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT),
        (SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT + 1),
    ] {
        let mut body = Vec::new();
        body.extend_from_slice(&obj_type.to_ne_bytes());
        body.extend_from_slice(&obj_id.to_ne_bytes());
        push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_CHANNELS, 2);
        push_pod_prop_u32(&mut body, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32P);
        assert_eq!(
            parse_audio_format_pod_body(&body),
            (None, None),
            "expected rejection for ({obj_type}, {obj_id})"
        );
    }

    let mut valid = Vec::new();
    valid.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    valid.extend_from_slice(&SPA_PARAM_FORMAT.to_ne_bytes());
    push_pod_prop_u32(&mut valid, SPA_FORMAT_AUDIO_CHANNELS, 2);
    push_pod_prop_u32(&mut valid, SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_F32P);
    assert_eq!(parse_audio_format_pod_body(&valid), (Some(2), Some(true)));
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

    // Pop 1 slot, then attempt to push 2: only 1 slot must be accepted.
    let mut single = [0.0_f32; 1];
    assert_eq!(ring.pop(&mut single), 1);
    assert_eq!(single[0], 0.0);
    assert_eq!(ring.push(&[777.0, 888.0]), 1);
    assert_eq!(ring.len(), AUDIO_RING_CAPACITY);

    let mut drained = vec![0.0_f32; AUDIO_RING_CAPACITY + 16];
    assert_eq!(ring.pop(&mut drained), AUDIO_RING_CAPACITY);
    assert_eq!(drained[0], 1.0);
    assert_eq!(
        drained[AUDIO_RING_CAPACITY - 2],
        (AUDIO_RING_CAPACITY - 1) as f32
    );
    assert_eq!(drained[AUDIO_RING_CAPACITY - 1], 777.0);
    assert!(ring.is_empty());
}

#[test]
fn spsc_audio_ring_multi_lap_odd_chunks_preserve_bit_exact_fifo() {
    let ring = SpscAudioRing::new();
    let chunk_len = 137usize;
    let total_samples = AUDIO_RING_CAPACITY * 3 + 211;
    let mut next_write = 0usize;
    let mut next_read = 0usize;
    let mut out = vec![0.0_f32; chunk_len];

    while next_read < total_samples {
        if next_write < total_samples {
            let end = (next_write + chunk_len).min(total_samples);
            let batch: Vec<f32> = (next_write..end).map(|i| i as f32).collect();
            let pushed = ring.push(&batch);
            next_write += pushed;
        }
        let popped = ring.pop(&mut out);
        for (i, &val) in out[..popped].iter().enumerate() {
            assert_eq!(val.to_bits(), ((next_read + i) as f32).to_bits());
        }
        next_read += popped;
    }
    assert!(ring.is_empty());

    // Special float bit patterns must round-trip unmodified.
    let specials = [-0.0_f32, f32::MIN_POSITIVE, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
    assert_eq!(ring.push(&specials), specials.len());
    let mut got = [0.0_f32; 5];
    assert_eq!(ring.pop(&mut got), specials.len());
    for (a, b) in specials.iter().zip(got.iter()) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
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
    assert!(
        (peak - 0.42).abs() < 1e-6,
        "expected finite peak 0.42, got {peak}"
    );
    assert_eq!(window[0], expected_shifted_zero);
    assert_eq!(window[FFT_WINDOW_LEN - 17], initial_last);
    assert_eq!(window[FFT_WINDOW_LEN - 1], -0.42);
}

#[test]
fn drain_ring_into_window_handles_full_ring_and_only_non_finite_samples() {
    let ring = SpscAudioRing::new();
    let mut full = vec![0.0_f32; AUDIO_RING_CAPACITY];
    full[0] = -0.95; // Earliest sample in full 8192-sample ring must still contribute to peak.
    for (i, slot) in full[AUDIO_RING_CAPACITY - FFT_WINDOW_LEN..]
        .iter_mut()
        .enumerate()
    {
        *slot = (i as f32) * 1e-4;
    }
    assert_eq!(ring.push(&full), AUDIO_RING_CAPACITY);

    let mut window = [0.0_f32; FFT_WINDOW_LEN];
    let peak = drain_ring_into_window(&ring, &mut window);
    assert!(ring.is_empty());
    assert!((peak - 0.95).abs() < 1e-6, "got peak={peak}");
    assert_eq!(window, full[AUDIO_RING_CAPACITY - FFT_WINDOW_LEN..]);

    // Only non-finite samples yield a strictly finite 0.0 peak.
    assert_eq!(
        ring.push(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
        3
    );
    let nf_peak = drain_ring_into_window(&ring, &mut window);
    assert_eq!(nf_peak, 0.0);
    assert!(nf_peak.is_finite());

    // Exact FFT_WINDOW_LEN push replaces the entire window cleanly.
    let exact: Vec<f32> = (0..FFT_WINDOW_LEN).map(|i| -(i as f32) * 0.001).collect();
    assert_eq!(ring.push(&exact), FFT_WINDOW_LEN);
    let exact_peak = drain_ring_into_window(&ring, &mut window);
    assert!((exact_peak - ((FFT_WINDOW_LEN - 1) as f32 * 0.001)).abs() < 1e-5);
    assert_eq!(window[..], exact[..]);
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
fn silence_gate_handles_non_finite_and_exact_threshold_boundaries() {
    let mut gate = SilenceGate::new(Duration::from_millis(100));
    assert!(gate.is_paused());

    for amp in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -1.0, // `peak_amplitude` contract is non-negative magnitude.
        SILENCE_AMPLITUDE_EPS,
    ] {
        assert!(!gate.update(amp, Duration::from_millis(50)));
        assert!(gate.is_paused());
    }

    // Exact smallest float strictly above threshold resumes immediately.
    let just_above = SILENCE_AMPLITUDE_EPS.next_up();
    assert!(gate.update(just_above, Duration::from_millis(1)));
    assert!(!gate.is_paused());

    // Accumulated silence resets on every active update.
    assert!(gate.update(0.0, Duration::from_millis(99)));
    assert!(!gate.is_paused());
    assert!(gate.update(just_above, Duration::from_millis(1)));
    assert!(gate.update(0.0, Duration::from_millis(99)));
    assert!(!gate.is_paused());

    // Duration::MAX saturates safely and pauses without overflow.
    assert!(!gate.update(SILENCE_AMPLITUDE_EPS, Duration::MAX));
    assert!(gate.is_paused());

    // Zero-timeout gate pauses on the very first silent update with Duration::ZERO.
    let mut zero_gate = SilenceGate::new(Duration::ZERO);
    assert!(zero_gate.update(0.5, Duration::ZERO));
    assert!(!zero_gate.is_paused());
    assert!(!zero_gate.update(0.0, Duration::ZERO));
    assert!(zero_gate.is_paused());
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
    assert!(
        bands.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    );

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

    // Determinism check: identical input produces bit-identical output.
    let bands_again = compute_fft32_bands(&samples);
    for (a, b) in bands.iter().zip(bands_again.iter()) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
}

#[test]
fn fft32_bands_distinguishes_low_and_high_sine_frequencies() {
    let sample_rate = 48_000.0_f32;
    let make_sine = |freq: f32| {
        let mut buf = [0.0_f32; FFT_WINDOW_LEN];
        for (i, dst) in buf.iter_mut().enumerate() {
            *dst = (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin();
        }
        buf
    };
    let peak_idx = |bands: &[f32; FFT_BAND_COUNT]| {
        bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("non-empty bands")
            .0
    };

    let low = compute_fft32_bands(&make_sine(100.0));
    let high = compute_fft32_bands(&make_sine(12_000.0));
    assert!(peak_idx(&low) < 8, "100 Hz should peak in low bands");
    assert!(peak_idx(&high) > 24, "12 kHz should peak in high bands");
}

#[test]
fn fft32_bands_zero_dc_subnormal_and_extreme_inputs_stay_bounded() {
    let zeros = [0.0_f32; FFT_WINDOW_LEN];
    assert_eq!(compute_fft32_bands(&zeros), [0.0; FFT_BAND_COUNT]);

    let neg_zeros = [-0.0_f32; FFT_WINDOW_LEN];
    assert_eq!(compute_fft32_bands(&neg_zeros), [0.0; FFT_BAND_COUNT]);

    let dc = [1.0_f32; FFT_WINDOW_LEN];
    let dc_bands = compute_fft32_bands(&dc);
    assert!(
        dc_bands
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    );
    // Upper bands must be near zero for a pure DC signal even with Hann window leakage.
    assert!(dc_bands[8..].iter().all(|&v| v < 0.01));

    let subnormal = [f32::from_bits(1); FFT_WINDOW_LEN];
    let sub_bands = compute_fft32_bands(&subnormal);
    assert!(sub_bands.iter().all(|v| v.is_finite() && *v == 0.0));

    let mut hostile = [0.0_f32; FFT_WINDOW_LEN];
    for (i, dst) in hostile.iter_mut().enumerate() {
        *dst = match i % 5 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => f32::MAX,
            _ => -f32::MAX,
        };
    }
    let hostile_bands = compute_fft32_bands(&hostile);
    assert!(
        hostile_bands
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
        "FFT bands must remain finite in [0, 1] for hostile inputs"
    );
}
