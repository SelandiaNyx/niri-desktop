//! Offline unit tests for the native `libpulse` FFI audio engine.
//!
//! Covers pure-Rust conversion math, volume-average guards,
//! `sanitize_audio_text` Unicode/Bidi/control matrices,
//! legacy JSON/percent parsers, snapshot selection, round-robin routing, and
//! cancellation using an isolated worker. No real service, account or display.

use std::time::Duration;

use super::controller::{parse_average_volume_percent, parse_pactl_percent, parse_sinks_json};
use super::pulse_client::{MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::pulse_ffi::{
    PA_CHANNELS_MAX, PA_VOLUME_INVALID, PA_VOLUME_MAX, PA_VOLUME_NORM, PaCVolume, cvolume_avg_safe,
    pa_volume_to_percent, percent_to_pa_volume,
};
use super::*;

type SanitizeCase = (&'static str, usize, Option<&'static str>);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WS: [char; 14] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00_u32..=0x1F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out.push('\u{007F}');
    for cp in 0x80_u32..=0x9F {
        if let Some(ch) = char::from_u32(cp) {
            out.push(ch);
        }
    }
    out
}

pub(super) fn mk_sink(index: u32, name: &str, is_default: bool) -> SinkInfo {
    SinkInfo {
        index,
        name: name.to_string(),
        description: name.to_string(),
        volume_percent: 60,
        muted: false,
        is_default,
        icon_name: None,
        active_port: None,
        state: "RUNNING".to_string(),
    }
}

pub(super) fn mk_source(index: u32, name: &str, is_default: bool, is_monitor: bool) -> SourceInfo {
    SourceInfo {
        index,
        name: name.to_string(),
        description: name.to_string(),
        volume_percent: 70,
        muted: false,
        is_default,
        is_monitor,
        icon_name: None,
    }
}

pub(super) fn mk_cvolume(channels: u8, vals: &[u32]) -> PaCVolume {
    let mut values = [0_u32; PA_CHANNELS_MAX];
    for (dst, &src) in values.iter_mut().zip(vals.iter()) {
        *dst = src;
    }
    PaCVolume { channels, values }
}

#[test]
fn audio_constants_satisfy_compile_time_invariants() {
    const {
        assert!(PA_CHANNELS_MAX == 32);
        assert!(PA_VOLUME_NORM == 0x1_0000);
        assert!(PA_VOLUME_MAX > PA_VOLUME_NORM);
        assert!(PA_VOLUME_INVALID > PA_VOLUME_MAX);
        assert!(MAX_AUDIO_META_CHARS > 0);
        assert!(ALL_17_BIDI.len() == 17);
        assert!(UNICODE_WS.len() == 14);
    }
    assert_eq!(all_65_c0_del_c1().len(), 65);
}

#[test]
fn libpulse_runtime_version_is_readable() {
    let ver = pulse_library_version();
    assert!(!ver.is_empty() && ver != "unknown", "libpulse version: {ver}");
}

#[test]
fn pa_volume_percent_round_trip_and_rounding_boundaries() {
    for pct in [0_u16, 1, 25, 50, 75, 100, 125, 150, 200, 500] {
        let raw = percent_to_pa_volume(pct);
        assert_eq!(pa_volume_to_percent(raw), pct, "round-trip mismatch for {pct}%");
    }

    // Half-up rounding boundary around 0.5% of PA_VOLUME_NORM (65536 / 200 = 327.68).
    assert_eq!(pa_volume_to_percent(0), 0);
    assert_eq!(pa_volume_to_percent(327), 0);
    assert_eq!(pa_volume_to_percent(328), 1);

    // Extreme values and sentinels.
    assert_eq!(pa_volume_to_percent(PA_VOLUME_NORM), 100);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_MAX), u16::MAX);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_MAX.saturating_add(1)), 0);
    assert_eq!(pa_volume_to_percent(PA_VOLUME_INVALID), 0);
    assert!(percent_to_pa_volume(u16::MAX) <= PA_VOLUME_MAX);
}

#[test]
fn overamp_ceiling_and_cached_snapshot_track_live_toggle() {
    let def_ctrl = AudioController::default();
    assert!(!def_ctrl.is_overamp_enabled());
    assert_eq!(def_ctrl.max_volume_percent(), 100);

    let ctrl = AudioController::new(false);
    assert_eq!(ctrl.max_volume_percent(), 100);
    ctrl.set_overamp_enabled(true);
    assert!(ctrl.is_overamp_enabled());
    assert_eq!(ctrl.max_volume_percent(), 150);

    let on_ctrl = AudioController::new(true);
    assert!(on_ctrl.is_overamp_enabled());
    assert_eq!(on_ctrl.max_volume_percent(), 150);
}

#[tokio::test]
async fn cached_snapshot_reflects_live_overamp_flag() {
    let ctrl = AudioController::new(false);
    assert!(!ctrl.cached_snapshot().await.overamp_enabled);
    ctrl.set_overamp_enabled(true);
    assert!(ctrl.cached_snapshot().await.overamp_enabled);
}

#[test]
fn sanitize_audio_text_strips_17_bidi_65_controls_and_collapses_unicode_ws() {
    for ch in ALL_17_BIDI {
        let only = ch.to_string();
        assert_eq!(sanitize_audio_text(&only, MAX_AUDIO_META_CHARS), None);
        let embedded = format!("USB{ch}DAC");
        assert_eq!(
            sanitize_audio_text(&embedded, MAX_AUDIO_META_CHARS).as_deref(),
            Some("USBDAC"),
            "failed to strip Bidi char U+{:04X}",
            u32::from(ch)
        );
    }

    for ch in all_65_c0_del_c1() {
        let raw = format!("A{ch}B");
        let sanitized = sanitize_audio_text(&raw, MAX_AUDIO_META_CHARS);
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(
            sanitized.as_deref(),
            Some(expected),
            "control char U+{:04X}",
            u32::from(ch)
        );
    }

    for ch in UNICODE_WS {
        let raw = format!("{ch}Head{ch}{ch}Phones{ch}");
        assert_eq!(
            sanitize_audio_text(&raw, MAX_AUDIO_META_CHARS).as_deref(),
            Some("Head Phones"),
            "unicode ws U+{:04X}",
            u32::from(ch)
        );
    }

    let cases: &[SanitizeCase] = &[
        ("", 32, None),
        ("   \t\r\n  ", 32, None),
        ("abc", 0, None),
        ("a b", 2, Some("a")),
        ("🎧猫猫耳机", 3, Some("🎧猫猫")),
        ("  foo\t\nbar  ", 32, Some("foo bar")),
    ];
    for &(input, limit, expected) in cases {
        assert_eq!(
            sanitize_audio_text(input, limit).as_deref(),
            expected,
            "input={input:?} limit={limit}"
        );
    }
}

#[tokio::test]
async fn cache_keeps_newest_graph_and_invalidates_unreachable_devices() {
    let ctrl = AudioController::new(false);
    let ready = AudioSnapshot {
        server_name: "fixture".into(),
        sinks: vec![mk_sink(1, "first", true)],
        default_sink: Some("first".into()),
        ..AudioSnapshot::default()
    };
    let snap = ctrl.publish(2, Ok(ready)).await.unwrap();
    assert_eq!(snap.active_sink().unwrap().index, 1);
    assert_eq!(
        ctrl.publish(1, Ok(AudioSnapshot::default())).await.unwrap(),
        snap
    );
    assert_eq!(ctrl.cached_snapshot().await, snap);
    assert!(
        ctrl.publish(3, Err(super::AudioError::CommandFailed("offline".into())))
            .await
            .is_err()
    );
    let empty = ctrl.cached_snapshot().await;
    assert!(snap.older_than(&empty));
    assert!(empty.sinks.is_empty() && empty.active_source().is_none());
}

#[tokio::test]
async fn subscribe_stops_cleanly_on_supersede_and_receiver_drop() {
    let ctrl = AudioController::new(false);
    let offline = |_, stopped: std::sync::mpsc::Receiver<()>, events, _| {
        let _ = stopped.recv_timeout(Duration::from_secs(2));
        drop(events);
        Ok(())
    };
    let (_rx1, handle1) = ctrl.subscribe_with(offline);
    tokio::time::sleep(Duration::from_millis(60)).await;

    let (rx2, handle2) = ctrl.subscribe_with(offline);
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
fn audio_parsers_handle_malformed_volumes_overflow_and_unicode_descriptions() {
    assert_eq!(parse_pactl_percent("Volume: front-left: 65536 /  84% / -4.5 dB"), Some(84));
    assert_eq!(parse_pactl_percent("\u{3000}42%\u{00A0}"), Some(42));
    assert_eq!(parse_pactl_percent("bad% 65536% -5% 12.5% % 19%"), Some(19));
    assert_eq!(parse_pactl_percent("\u{202E}50%"), None);
    assert_eq!(parse_pactl_percent("--% -inf dB bad"), None);
    assert_eq!(parse_pactl_percent(""), None);

    assert_eq!(parse_average_volume_percent(None), 0);
    assert_eq!(parse_average_volume_percent(Some(&serde_json::json!([]))), 0);
    assert_eq!(parse_average_volume_percent(Some(&serde_json::json!({}))), 0);
    assert_eq!(
        parse_average_volume_percent(Some(&serde_json::json!({
            "front-left": { "value_percent": "1%" },
            "front-right": { "value_percent": "2%" },
            "bad": { "value_percent": "NaN%" },
            "missing": {}
        }))),
        2
    );

    let extreme = serde_json::json!({
        "front-left": { "value_percent": "18446744073709551615%" },
        "front-right": { "value_percent": "50%" }
    });
    assert_eq!(parse_average_volume_percent(Some(&extreme)), u16::MAX);

    assert!(parse_sinks_json(&serde_json::json!({"not": "array"}), None).is_empty());

    let sinks_json = serde_json::json!([
        {
            "index": 42,
            "name": "alsa_output.usb-dac",
            "description": "🎧 猫猫耳机 (USB-C DAC)",
            "mute": false,
            "state": "RUNNING",
            "active_port": "analog-output-headphones",
            "properties": { "device.icon_name": "audio-headphones" },
            "volume": {
                "front-left": { "value_percent": "72%" },
                "front-right": { "value_percent": "74%" }
            }
        },
        {
            "index": 7,
            "name": "alsa_output.fallback",
            "description": "",
            "active_port": 123,
            "properties": { "device.icon_name": null }
        },
        {
            "index": 99,
            "name": "",
            "description": "should skip empty name"
        },
        {
            "index": 100,
            "description": "missing name"
        }
    ]);
    let sinks = parse_sinks_json(&sinks_json, Some("alsa_output.usb-dac"));
    assert_eq!(sinks.len(), 2);
    assert_eq!(sinks[0].description, "🎧 猫猫耳机 (USB-C DAC)");
    assert_eq!(sinks[0].volume_percent, 73);
    assert!(sinks[0].is_default);
    assert_eq!(sinks[0].active_port.as_deref(), Some("analog-output-headphones"));
    assert_eq!(sinks[0].icon_name.as_deref(), Some("audio-headphones"));

    assert_eq!(sinks[1].description, "alsa_output.fallback");
    assert_eq!(sinks[1].state, "IDLE");
    assert!(!sinks[1].muted);
    assert!(!sinks[1].is_default);
    assert_eq!(sinks[1].volume_percent, 0);
    assert_eq!(sinks[1].active_port, None);
    assert_eq!(sinks[1].icon_name, None);
}

#[test]
fn snapshot_active_sink_and_source_selection_prefers_default_and_non_monitor() {
    let empty = AudioSnapshot::default();
    assert_eq!(empty.active_sink(), None);
    assert_eq!(empty.active_source(), None);

    let fallback_snap = AudioSnapshot {
        sinks: vec![mk_sink(1, "first", false), mk_sink(2, "second", false)],
        sources: vec![mk_source(10, "mon", true, true), mk_source(11, "mic", false, false)],
        ..AudioSnapshot::default()
    };
    assert_eq!(fallback_snap.active_sink(), None);
    assert_eq!(fallback_snap.active_source(), None);

    let monitor_only = AudioSnapshot {
        sinks: vec![mk_sink(1, "first", false), mk_sink(2, "default", true)],
        default_sink: Some("default".into()),
        default_source: Some("mon".into()),
        sources: vec![mk_source(10, "mon", true, true)],
        ..AudioSnapshot::default()
    };
    assert_eq!(monitor_only.active_sink().map(|s| s.index), Some(2));
    assert_eq!(monitor_only.active_source(), None);

    let default_mic = AudioSnapshot {
        default_source: Some("mic2".into()),
        sources: vec![mk_source(10, "mic1", false, false), mk_source(11, "mic2", true, false)],
        ..AudioSnapshot::default()
    };
    assert_eq!(default_mic.active_source().map(|s| s.index), Some(11));
}

#[test]
fn next_sink_for_input_cycles_across_multiple_sinks_and_handles_duplicates() {
    assert_eq!(AudioController::next_sink_for_input(&[], 1), None);
    assert_eq!(AudioController::next_sink_for_input(&[mk_sink(1, "sp", true)], 1), None);

    let two = [mk_sink(10, "speakers", true), mk_sink(20, "headphones", false)];
    assert_eq!(AudioController::next_sink_for_input(&two, 10).map(|s| s.name.as_str()), Some("headphones"));
    assert_eq!(AudioController::next_sink_for_input(&two, 20).map(|s| s.name.as_str()), Some("speakers"));
    assert_eq!(AudioController::next_sink_for_input(&two, 99), None);

    let three = [
        mk_sink(1, "a", true),
        mk_sink(2, "b", false),
        mk_sink(3, "c", false),
    ];
    assert_eq!(AudioController::next_sink_for_input(&three, 1).map(|s| s.index), Some(2));
    assert_eq!(AudioController::next_sink_for_input(&three, 2).map(|s| s.index), Some(3));
    assert_eq!(AudioController::next_sink_for_input(&three, 3).map(|s| s.index), Some(1));

    let dup = [mk_sink(10, "a", true), mk_sink(10, "b", false)];
    assert_eq!(AudioController::next_sink_for_input(&dup, 10), None);
}

#[test]
fn volume_conversion_rejects_invalid_sentinels_and_bad_channel_counts() {
    assert_eq!(cvolume_avg_safe(&mk_cvolume(0, &[PA_VOLUME_NORM])), 0);
    assert_eq!(cvolume_avg_safe(&mk_cvolume(33, &[PA_VOLUME_NORM])), 0);
    assert_eq!(cvolume_avg_safe(&mk_cvolume(200, &[PA_VOLUME_NORM])), 0);
    assert_eq!(cvolume_avg_safe(&mk_cvolume(2, &[PA_VOLUME_NORM, PA_VOLUME_NORM])), PA_VOLUME_NORM);
    assert_eq!(
        cvolume_avg_safe(&mk_cvolume(2, &[PA_VOLUME_INVALID, PA_VOLUME_NORM])),
        PA_VOLUME_NORM
    );
    assert_eq!(
        cvolume_avg_safe(&mk_cvolume(3, &[PA_VOLUME_INVALID, PA_VOLUME_NORM, 0])),
        PA_VOLUME_NORM / 2
    );
    assert_eq!(
        cvolume_avg_safe(&mk_cvolume(2, &[PA_VOLUME_INVALID, PA_VOLUME_MAX.saturating_add(1)])),
        0
    );

    // Trailing garbage past `channels` must be ignored.
    let mut trailing = mk_cvolume(1, &[PA_VOLUME_NORM]);
    trailing.values[1] = PA_VOLUME_INVALID;
    assert_eq!(cvolume_avg_safe(&trailing), PA_VOLUME_NORM);

    // Full 32-channel max volume must not overflow.
    let full_max = PaCVolume {
        channels: PA_CHANNELS_MAX as u8,
        values: [PA_VOLUME_MAX; PA_CHANNELS_MAX],
    };
    assert_eq!(cvolume_avg_safe(&full_max), PA_VOLUME_MAX);
}
