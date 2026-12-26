//! Unit and live read-only tests for the native `libpulse` FFI audio engine.

use std::time::Duration;

use super::controller::{parse_average_volume_percent, parse_pactl_percent, parse_sinks_json};
use super::pulse_ffi::{
    PA_CHANNELS_MAX, PA_VOLUME_INVALID, PA_VOLUME_MAX, PA_VOLUME_NORM, PaCVolume, cvolume_avg_safe,
    pa_volume_to_percent, percent_to_pa_volume,
};
use super::*;

#[test]
fn libpulse_links_and_pactl_event_filter_blocks_client_feedback_loops() {
    let ver = pulse_library_version();
    assert!(!ver.is_empty() && ver != "unknown", "libpulse version: {ver}");

    assert!(is_relevant_pactl_event("Event 'change' on sink #62"));
    assert!(is_relevant_pactl_event("Event 'new' on sink-input #8800"));
    assert!(is_relevant_pactl_event("Event 'change' on source #63"));
    assert!(is_relevant_pactl_event("Event 'change' on server #0"));
    assert!(!is_relevant_pactl_event("Event 'new' on client #9336"));
    assert!(!is_relevant_pactl_event("Event 'remove' on client #9336"));
}

#[test]
fn pa_volume_percent_round_trip_covers_0_50_100_150() {
    for pct in [0_u16, 1, 25, 50, 75, 100, 125, 150] {
        let raw = percent_to_pa_volume(pct);
        assert_eq!(pa_volume_to_percent(raw), pct, "round-trip mismatch for {pct}%");
    }
}

#[test]
fn overamp_ceiling_switches_between_100_and_150_percent() {
    let ctrl = AudioController::new(false);
    assert_eq!(ctrl.max_volume_percent(), 100);
    ctrl.set_overamp_enabled(true);
    assert_eq!(ctrl.max_volume_percent(), 150);

    let clock = parse_pw_metadata_settings(
        "update: id:0 key:'clock.rate' value:'48000' type:''\n\
         update: id:0 key:'clock.quantum' value:'1024' type:''\n\
         update: id:0 key:'clock.force-quantum' value:'256' type:''\n",
    );
    assert_eq!(clock.rate, Some(48_000));
    assert_eq!(clock.quantum, Some(1024));
    assert_eq!(clock.force_quantum, Some(256));
}

#[tokio::test]
async fn queries_live_pipewire_pulse_sinks_and_streams_readonly() {
    let ctrl = AudioController::new(false);
    let Ok(snap) = ctrl.refresh_snapshot().await else {
        return;
    };
    assert!(!snap.server_name.is_empty());
    assert!(!snap.sinks.is_empty(), "expected at least 1 PipeWire output sink");
    let cached = ctrl.cached_snapshot().await;
    assert_eq!(cached.sinks.len(), snap.sinks.len());

    let probe = crate::audio_profiles::probe_audio_cards_status().await;
    assert!(probe.pipewire_online, "expected live PipeWire card probe via libpulse");
}

#[tokio::test]
async fn subscribe_stops_cleanly_on_supersede_and_receiver_drop() {
    let ctrl = AudioController::new(false);
    let (_rx1, handle1) = ctrl.subscribe();
    tokio::time::sleep(Duration::from_millis(60)).await;

    let (rx2, handle2) = ctrl.subscribe();
    tokio::time::timeout(Duration::from_millis(500), handle1)
        .await
        .expect("first native subscribe task did not stop when superseded")
        .expect("first native subscribe panicked");

    drop(rx2);
    tokio::time::timeout(Duration::from_millis(500), handle2)
        .await
        .expect("second native subscribe task did not stop when receiver dropped")
        .expect("second native subscribe panicked");
}

#[test]
fn audio_parsers_handle_malformed_volumes_and_unicode_descriptions() {
    assert_eq!(parse_pactl_percent("Volume: front-left: 65536 /  84% / -4.5 dB"), Some(84));
    assert_eq!(parse_pactl_percent("--% -inf dB bad"), None);
    assert_eq!(parse_pactl_percent(""), None);

    let extreme = serde_json::json!({
        "front-left": { "value_percent": "18446744073709551615%" },
        "front-right": { "value_percent": "50%" }
    });
    assert_eq!(parse_average_volume_percent(Some(&extreme)), u16::MAX);

    let sinks_json = serde_json::json!([
        {
            "index": 42,
            "name": "alsa_output.usb-dac",
            "description": "🎧 猫猫耳机 (USB-C DAC)",
            "mute": false,
            "state": "RUNNING",
            "volume": {
                "front-left": { "value_percent": "72%" },
                "front-right": { "value_percent": "74%" }
            }
        },
        {
            "index": 99,
            "name": "",
            "description": "should skip empty name"
        }
    ]);
    let sinks = parse_sinks_json(&sinks_json, Some("alsa_output.usb-dac"));
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].description, "🎧 猫猫耳机 (USB-C DAC)");
    assert_eq!(sinks[0].volume_percent, 73);
    assert!(sinks[0].is_default);
}

#[test]
fn next_sink_for_input_cycles_across_multiple_sinks() {
    let mk = |index: u32, name: &str| SinkInfo {
        index,
        name: name.to_string(),
        description: name.to_string(),
        volume_percent: 60,
        muted: false,
        is_default: index == 1,
        icon_name: None,
        active_port: None,
        state: "RUNNING".to_string(),
    };
    assert_eq!(AudioController::next_sink_for_input(&[], 1), None);
    assert_eq!(AudioController::next_sink_for_input(&[mk(1, "speakers")], 1), None);

    let two = [mk(10, "speakers"), mk(20, "headphones")];
    assert_eq!(
        AudioController::next_sink_for_input(&two, 10).map(|s| s.name.as_str()),
        Some("headphones")
    );
    assert_eq!(
        AudioController::next_sink_for_input(&two, 20).map(|s| s.name.as_str()),
        Some("speakers")
    );
    assert_eq!(
        AudioController::next_sink_for_input(&two, 99).map(|s| s.name.as_str()),
        Some("headphones")
    );
}

#[test]
fn volume_conversion_rejects_invalid_sentinels_and_bad_channel_counts() {
    assert_eq!(pa_volume_to_percent(PA_VOLUME_INVALID), 0);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_MAX.saturating_add(1)), 0);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_NORM), 100);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_MAX), u16::MAX);
    assert!(percent_to_pa_volume(u16::MAX) <= PA_VOLUME_MAX);

    let mk = |channels: u8, vals: &[u32]| {
        let mut values = [0_u32; PA_CHANNELS_MAX];
        for (dst, &src) in values.iter_mut().zip(vals.iter()) {
            *dst = src;
        }
        PaCVolume { channels, values }
    };
    assert_eq!(cvolume_avg_safe(&mk(0, &[PA_VOLUME_NORM])), 0);
    assert_eq!(cvolume_avg_safe(&mk(200, &[PA_VOLUME_NORM])), 0);
    assert_eq!(cvolume_avg_safe(&mk(2, &[PA_VOLUME_NORM, PA_VOLUME_NORM])), PA_VOLUME_NORM);
    assert_eq!(
        cvolume_avg_safe(&mk(2, &[PA_VOLUME_INVALID, PA_VOLUME_NORM])),
        PA_VOLUME_NORM
    );
    assert_eq!(
        cvolume_avg_safe(&mk(2, &[PA_VOLUME_INVALID, PA_VOLUME_MAX.saturating_add(1)])),
        0
    );
}
