//! High-rate USB headroom scaling, `pw-dump` sink discovery, and `pw-top` XRUN snapshot tests.

use std::path::Path;

use serde_json::json;

use super::super::{
    AudioGuardStatus, UsbAudioSinkGuardInfo, compute_usb_headroom_for_rate,
    parse_pw_dump_high_rate_usb_sinks, parse_pw_top_xrun_errors,
};
use super::{sample_sink, usb_node};

#[test]
fn proportional_usb_headroom_scales_across_all_sample_rates() {
    assert_eq!(compute_usb_headroom_for_rate(44_100), None);
    assert_eq!(compute_usb_headroom_for_rate(48_000), None);
    assert_eq!(compute_usb_headroom_for_rate(96_000), Some((1024, 512)));
    assert_eq!(compute_usb_headroom_for_rate(192_000), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(384_000), Some((4096, 2048)));
}

#[test]
fn pw_dump_parser_detects_high_rate_usb_sinks_and_ignores_48k_or_pci() {
    let sample = r#"[
      {
        "id": 34,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "media.class": "Audio/Sink",
            "device.api": "alsa",
            "device.bus": "usb",
            "node.name": "alsa_output.usb-Generic_HiRes_DAC-00.analog-stereo",
            "node.nick": "Generic HiRes DAC",
            "api.alsa.headroom": 512,
            "api.alsa.period-size": 512,
            "node.max-latency": "16384/192000"
          },
          "params": {
            "EnumFormat": [
              { "mediaType": "audio", "rate": 192000 }
            ]
          }
        }
      },
      {
        "id": 35,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "media.class": "Audio/Sink",
            "device.api": "alsa",
            "device.bus": "usb",
            "node.name": "alsa_output.usb-Standard_48k_Headset-00.analog-stereo",
            "node.nick": "Standard 48k Headset",
            "api.alsa.headroom": 512,
            "api.alsa.period-size": 512
          },
          "params": {
            "EnumFormat": [
              { "mediaType": "audio", "rate": { "min": 44100, "max": 192000 } }
            ]
          }
        }
      },
      {
        "id": 43,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "media.class": "Audio/Sink",
            "device.api": "alsa",
            "device.bus": "pci",
            "node.name": "alsa_output.pci-0000_04_00.0.hdmi-stereo"
          },
          "params": {
            "EnumFormat": [
              { "mediaType": "audio", "rate": 192000 }
            ]
          }
        }
      }
    ]"#;

    let sinks = parse_pw_dump_high_rate_usb_sinks(sample);
    assert_eq!(sinks.len(), 1);
    assert_eq!(
        sinks[0].node_name,
        "alsa_output.usb-Generic_HiRes_DAC-00.analog-stereo"
    );
    assert_eq!(sinks[0].hardware_rate_hz, 192_000);
    assert_eq!(sinks[0].recommended_headroom, 2048);
    assert_eq!(sinks[0].recommended_period_size, 1024);
    assert!(sinks[0].needs_headroom_guard());
    assert!((sinks[0].current_headroom_ms() - 2.666).abs() < 0.05);
}

#[test]
fn pw_top_parser_uses_latest_batch_snapshot_only() {
    let sample = "\
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
R   34    256  48000  21.2us  13.4us  0.00  0.00   12   S32LE 2 192000 alsa_output.usb-Test-00.analog-stereo
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
R   34    512  48000  18.0us  11.0us  0.00  0.00  597   S32LE 2 192000 alsa_output.usb-Test-00.analog-stereo
R   78    512  48000   8.6us   9.4us  0.00  0.00    0    S16LE 2 48000  + Waydroid
";
    let errs = parse_pw_top_xrun_errors(sample);
    assert_eq!(
        errs.get("alsa_output.usb-Test-00.analog-stereo").copied(),
        Some(597)
    );
    assert_eq!(errs.get("Waydroid").copied(), Some(0));
}

#[test]
fn proportional_usb_headroom_boundaries_and_guard_thresholds() {
    for low_rate in [0, 8_000, 44_100, 48_000, 88_200, 95_999] {
        assert_eq!(compute_usb_headroom_for_rate(low_rate), None, "rate={low_rate}");
    }
    assert_eq!(compute_usb_headroom_for_rate(96_000), Some((1024, 512)));
    assert_eq!(compute_usb_headroom_for_rate(128_000), Some((1024, 512)));
    assert_eq!(compute_usb_headroom_for_rate(128_001), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(176_400), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(176_401), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(192_000), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(256_000), Some((2048, 1024)));
    for ultra_rate in [256_001, 352_800, 384_000, 512_000] {
        assert_eq!(
            compute_usb_headroom_for_rate(ultra_rate),
            Some((4096, 2048)),
            "rate={ultra_rate}"
        );
    }
    for rate in [512_001, 768_000, 1_024_000] {
        assert_eq!(compute_usb_headroom_for_rate(rate), Some((8192, 4096)));
    }
    for rate in [1_024_001, u32::MAX] {
        assert_eq!(compute_usb_headroom_for_rate(rate), None);
    }
    for rate in [
        96_000, 128_000, 128_001, 176_400, 256_000, 256_001, 512_000, 512_001, 1_024_000,
    ] {
        let (head, period) = compute_usb_headroom_for_rate(rate).unwrap();
        let sink = sample_sink("alsa_output.usb-check", rate, head, period);
        assert!(sink.current_headroom_ms() >= 8.0);
    }

    // Zero sample rate avoids division by zero and never asks for a high-rate guard.
    let zero_rate = sample_sink("alsa_output.usb-zero", 0, 5, 5);
    assert!((zero_rate.current_headroom_ms() - 5000.0).abs() < 1e-9);
    assert!(!zero_rate.needs_headroom_guard());

    // Standard 48 kHz headsets are never flagged as underbuffered by the high-rate USB guard.
    let std_48k = sample_sink("alsa_output.usb-48k", 48_000, 0, 512);
    assert_eq!(std_48k.current_headroom_ms(), 0.0);
    assert!(!std_48k.needs_headroom_guard());

    // Exact 8.0 ms boundary across 96 / 192 / 384 kHz tiers.
    assert!(sample_sink("s96-under", 96_000, 767, 512).needs_headroom_guard());
    assert!(!sample_sink("s96-exact", 96_000, 768, 512).needs_headroom_guard());
    assert!(!sample_sink("s96-rec", 96_000, 1024, 512).needs_headroom_guard());

    assert!(sample_sink("s192-under", 192_000, 1535, 512).needs_headroom_guard());
    assert!(!sample_sink("s192-exact", 192_000, 1536, 1024).needs_headroom_guard());
    assert!(!sample_sink("s192-rec", 192_000, 2048, 1024).needs_headroom_guard());

    assert!(sample_sink("s384-under", 384_000, 3071, 512).needs_headroom_guard());
    assert!(!sample_sink("s384-exact", 384_000, 3072, 2048).needs_headroom_guard());
    assert!(!sample_sink("s384-rec", 384_000, 4096, 2048).needs_headroom_guard());

    let mk_status = |wp: bool, pulse: bool, sinks: Vec<UsbAudioSinkGuardInfo>| AudioGuardStatus {
        wireplumber_guard_installed: wp,
        pulse_wine_guard_installed: pulse,
        wireplumber_conf_path: Path::new("/tmp/wp.conf").to_path_buf(),
        pipewire_pulse_conf_path: Path::new("/tmp/pulse.conf").to_path_buf(),
        high_rate_usb_sinks: sinks,
        total_usb_xruns: None,
    };
    assert!(!mk_status(false, false, vec![]).is_enabled());
    assert!(mk_status(true, false, vec![]).is_enabled());
    assert!(mk_status(false, true, vec![]).is_enabled());
    assert!(mk_status(true, true, vec![]).is_enabled());
    assert!(!mk_status(false, false, vec![]).has_underbuffered_high_rate_usb());
    assert!(
        !mk_status(
            true,
            true,
            vec![std_48k, sample_sink("s192-ok", 192_000, 2048, 1024)]
        )
        .has_underbuffered_high_rate_usb()
    );
    assert!(
        mk_status(
            true,
            true,
            vec![
                sample_sink("s192-ok", 192_000, 2048, 1024),
                sample_sink("s384-low", 384_000, 512, 512),
            ]
        )
        .has_underbuffered_high_rate_usb()
    );
}

#[test]
fn pw_dump_rate_precedence_and_fallback_sources() {
    let dump = json!([
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-skip_active_48k",
                "node.max-latency": "16384/192000"
            }),
            json!({ "Format": [{ "rate": 48000 }], "EnumFormat": [{ "rate": 192000 }] })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-a_fmt_overrides_enum"
            }),
            json!({
                "Format": [{ "rate": 192000 }],
                "EnumFormat": [{ "rate": { "min": 44100, "max": 192000 } }]
            })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-b_enum_min_96k"
            }),
            json!({ "EnumFormat": [{ "rate": { "min": 96000, "max": 192000 } }] })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-c_enum_default_only"
            }),
            json!({ "EnumFormat": [{ "rate": { "default": 256000 } }] })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-d_multi_enum_min_wins"
            }),
            json!({ "EnumFormat": [{ "rate": 192000 }, { "rate": 48000 }] })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-e_invalid_format_falls_to_latency",
                "node.max-latency": "16384/ 384000 "
            }),
            json!({
                "Format": [{ "rate": 0 }, { "rate": "192000" }, { "rate": 5_000_000_000_u64 }],
                "EnumFormat": [{ "rate": { "min": 0 } }]
            })
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-f_bad_latency_skipped",
                "node.max-latency": "8192/0"
            }),
            json!({})
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-g_non_fraction_latency_skipped",
                "node.max-latency": "192000"
            }),
            json!({})
        ),
        usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": "alsa_output.usb-h_48k_latency_skipped",
                "node.max-latency": "1024/48000"
            }),
            json!({})
        )
    ])
    .to_string();

    let summary: Vec<(String, u32, u32, u32)> = parse_pw_dump_high_rate_usb_sinks(&dump)
        .into_iter()
        .map(|s| {
            (
                s.node_name,
                s.hardware_rate_hz,
                s.recommended_headroom,
                s.recommended_period_size,
            )
        })
        .collect();
    let expected = vec![
        ("alsa_output.usb-a_fmt_overrides_enum".into(), 192_000, 2048, 1024),
        ("alsa_output.usb-b_enum_min_96k".into(), 96_000, 1024, 512),
        ("alsa_output.usb-c_enum_default_only".into(), 256_000, 2048, 1024),
        ("alsa_output.usb-e_invalid_format_falls_to_latency".into(), 384_000, 4096, 2048),
    ];
    assert_eq!(summary, expected);
}

#[test]
fn pw_dump_filters_non_usb_non_sink_invalid_json_and_sorts_output() {
    for invalid in ["", "not-json", "{}", "null", "42", "[]"] {
        assert!(parse_pw_dump_high_rate_usb_sinks(invalid).is_empty(), "input={invalid}");
    }

    let fmt_192k = json!({ "Format": [{ "rate": 192000 }] });
    let dump = json!([
        {
            "type": "PipeWire:Interface:Device",
            "info": { "props": { "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_output.usb-wrong_type" }, "params": fmt_192k }
        },
        { "type": "PipeWire:Interface:Node" },
        { "type": "PipeWire:Interface:Node", "info": {} },
        usb_node(json!({ "media.class": "Audio/Source", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_input.usb-mic" }), fmt_192k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "bluez5", "device.bus": "usb", "node.name": "bluez_output.usb-fake" }), fmt_192k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "   \t  " }), fmt_192k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "node.name": "alsa_output.usb-z_prefix_only", "api.alsa.headroom": "256", "api.alsa.period-size": "invalid" }), json!({ "Format": [{ "rate": 96000 }] })),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "  alsa_output.usb-a_trimmed  " }), fmt_192k)
    ])
    .to_string();

    let sinks = parse_pw_dump_high_rate_usb_sinks(&dump);
    assert_eq!(sinks.len(), 2);
    assert_eq!(sinks[0].node_name, "alsa_output.usb-a_trimmed");
    assert_eq!((sinks[0].current_headroom, sinks[0].current_period_size, sinks[0].xrun_errors), (512, 512, None));
    assert_eq!(sinks[1].node_name, "alsa_output.usb-z_prefix_only");
    assert_eq!((sinks[1].current_headroom, sinks[1].current_period_size, sinks[1].xrun_errors), (256, 512, None));
}

#[test]
fn pw_dump_display_name_fallback_chain_and_empty_nick() {
    let fmt_96k = json!({ "Format": [{ "rate": 96000 }] });
    let dump = json!([
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_output.usb-a_card", "alsa.card_name": "Card Name", "node.description": "Desc" }), fmt_96k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_output.usb-b_desc", "node.description": "Desc Only" }), fmt_96k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_output.usb-c_empty_nick", "node.nick": "\u{202E}\u{200B} \t\n", "alsa.card_name": "Ignored Card", "node.description": "Ignored Desc" }), fmt_96k.clone()),
        usb_node(json!({ "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb", "node.name": "alsa_output.usb-d_nick", "node.nick": "  Nick\r\nPro  ", "alsa.card_name": "Card" }), fmt_96k)
    ])
    .to_string();

    let names: Vec<String> = parse_pw_dump_high_rate_usb_sinks(&dump)
        .into_iter()
        .map(|s| s.display_name)
        .collect();
    assert_eq!(names, ["Card Name", "Desc Only", "alsa_output.usb-c_empty_nick", "Nick Pro"]);
}

#[test]
fn pw_top_parser_handles_empty_headers_malformed_rows_and_overwrites() {
    assert!(parse_pw_top_xrun_errors("").is_empty());

    let cleared = "\
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
R   34    512  48000  18.0us  11.0us  0.00  0.00   99   S32LE 2 192000 alsa_output.usb-Test
S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME
";
    assert!(parse_pw_top_xrun_errors(cleared).is_empty());

    let mixed = "\
R   10    512  48000  short_row
R   11    512  48000   1.0us   1.0us  0.00  0.00  ---   S32LE 2 192000 alsa_output.usb-BadErr
R   12    512  48000   1.0us   1.0us  0.00  0.00    7   S32LE 2 192000 alsa_output.usb-Dup
R   12    512  48000   1.0us   1.0us  0.00  0.00   19   S32LE 2 192000 alsa_output.usb-Dup
";
    let errs = parse_pw_top_xrun_errors(mixed);
    assert_eq!(errs.len(), 1);
    assert_eq!(errs.get("alsa_output.usb-Dup").copied(), Some(19));
}
