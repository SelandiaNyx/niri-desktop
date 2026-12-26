//! Unit and security tests for `niridesk_sys::audio_guard`.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::*;
use crate::system_ops::SystemOpsError;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn sample_sink(node_name: &str, rate_hz: u32, headroom: u32, period: u32) -> UsbAudioSinkGuardInfo {
    let (rec_headroom, rec_period) = compute_usb_headroom_for_rate(rate_hz).unwrap_or((1024, 512));
    UsbAudioSinkGuardInfo {
        node_name: node_name.to_string(),
        display_name: "Test USB DAC".to_string(),
        hardware_rate_hz: rate_hz,
        current_headroom: headroom,
        current_period_size: period,
        recommended_headroom: rec_headroom,
        recommended_period_size: rec_period,
        xrun_errors: 0,
    }
}

fn has_tmp_siblings(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains(".niridesk-tmp-"))
}

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-audio-guard-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    tmp
}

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
fn guard_conf_render_and_atomic_lifecycle_work_in_isolated_temp_xdg() {
    let tmp = unique_tmp_dir("lifecycle");

    let sink = UsbAudioSinkGuardInfo {
        node_name: "alsa_output.usb-Vendor_DAC-00.analog-stereo".into(),
        display_name: "Vendor DAC".into(),
        hardware_rate_hz: 192_000,
        current_headroom: 512,
        current_period_size: 512,
        recommended_headroom: 2048,
        recommended_period_size: 1024,
        xrun_errors: 42,
    };

    let (wp_w, pulse_w) = write_audio_xrun_guard_files_in(true, &tmp, &[sink]).unwrap();
    assert!(wp_w && pulse_w);

    let wp_txt = fs::read_to_string(tmp.join(WIREPLUMBER_USB_GUARD_REL)).unwrap();
    assert!(wp_txt.contains("monitor.alsa.rules = ["));
    assert!(wp_txt.contains("api.alsa.headroom = 2048"));
    assert!(wp_txt.contains("api.alsa.period-size = 1024"));
    assert!(!wp_txt.contains("disable-batch"));

    let pulse_txt = fs::read_to_string(tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL)).unwrap();
    assert!(pulse_txt.contains("pulse.min.req     = 512/48000"));
    assert!(pulse_txt.contains("pulse.min.quantum = 512/48000"));

    let (wp_off, pulse_off) = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap();
    assert!(!wp_off && !pulse_off);
    assert!(!tmp.join(WIREPLUMBER_USB_GUARD_REL).exists());
    assert!(!tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL).exists());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spa_json_escape_and_display_name_strip_controls_and_bidi() {
    let dump = r#"[
      {
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "media.class": "Audio/Sink",
            "device.api": "alsa",
            "device.bus": "usb",
            "node.name": "alsa_output.usb-\"evil\"\\DAC\t\u0007\u202E",
            "node.nick": "HiRes\t\nDAC\u0007\u202E Pro"
          },
          "params": {
            "Format": [ { "rate": 192000 } ]
          }
        }
      }
    ]"#;
    let sinks = parse_pw_dump_high_rate_usb_sinks(dump);
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].display_name, "HiRes DAC Pro");
    let rendered = render_wireplumber_usb_guard_conf(&sinks);
    assert!(rendered.contains("node.name = \"alsa_output.usb-\\\"evil\\\"\\\\DAC\""));
    assert!(!rendered.contains('\u{202E}'));
    assert!(!rendered.contains('\x07'));
}

#[test]
fn disable_guard_refuses_to_unlink_symlinked_drop_in() {
    let tmp = unique_tmp_dir("symlink");
    let wp_path = tmp.join(WIREPLUMBER_USB_GUARD_REL);
    fs::create_dir_all(wp_path.parent().unwrap()).unwrap();
    let victim = tmp.join("victim.conf");
    fs::write(&victim, b"keep-me").unwrap();
    std::os::unix::fs::symlink(&victim, &wp_path).unwrap();

    let err = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    assert!(wp_path.symlink_metadata().is_ok());
    assert!(victim.exists());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn proportional_usb_headroom_boundaries_and_guard_thresholds() {
    for low_rate in [0, 8_000, 44_100, 48_000, 88_200, 95_999] {
        assert_eq!(compute_usb_headroom_for_rate(low_rate), None, "rate={low_rate}");
    }
    assert_eq!(compute_usb_headroom_for_rate(96_000), Some((1024, 512)));
    assert_eq!(compute_usb_headroom_for_rate(176_400), Some((1024, 512)));
    assert_eq!(compute_usb_headroom_for_rate(176_401), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(192_000), Some((2048, 1024)));
    assert_eq!(compute_usb_headroom_for_rate(256_000), Some((2048, 1024)));
    for ultra_rate in [256_001, 352_800, 384_000, 768_000, u32::MAX] {
        assert_eq!(
            compute_usb_headroom_for_rate(ultra_rate),
            Some((4096, 2048)),
            "rate={ultra_rate}"
        );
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
        total_usb_xruns: 0,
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

fn usb_node(props: serde_json::Value, params: serde_json::Value) -> serde_json::Value {
    json!({ "type": "PipeWire:Interface:Node", "info": { "props": props, "params": params } })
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
    assert_eq!((sinks[0].current_headroom, sinks[0].current_period_size, sinks[0].xrun_errors), (512, 512, 0));
    assert_eq!(sinks[1].node_name, "alsa_output.usb-z_prefix_only");
    assert_eq!((sinks[1].current_headroom, sinks[1].current_period_size, sinks[1].xrun_errors), (256, 512, 0));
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

#[test]
fn render_wireplumber_handles_empty_and_multiple_sinks_formatting() {
    let empty = render_wireplumber_usb_guard_conf(&[]);
    assert!(empty.contains("monitor.alsa.rules = [\n]\n"));
    assert!(!empty.contains("disable-batch"));

    let s1 = sample_sink("alsa_output.usb-First", 96_000, 512, 512);
    let s2 = sample_sink("alsa_output.usb-Second", 384_000, 512, 512);
    let rendered = render_wireplumber_usb_guard_conf(&[s1, s2]);
    assert!(rendered.contains("  },\n  {\n"));
    assert!(!rendered.contains("  },\n]\n"));
    assert!(rendered.contains("  }\n]\n"));
    assert!(rendered.contains("node.name = \"alsa_output.usb-First\""));
    assert!(rendered.contains("api.alsa.period-size = 512"));
    assert!(rendered.contains("api.alsa.headroom = 1024"));
    assert!(rendered.contains("node.name = \"alsa_output.usb-Second\""));
    assert!(rendered.contains("api.alsa.period-size = 2048"));
    assert!(rendered.contains("api.alsa.headroom = 4096"));
    assert!(!rendered.contains("disable-batch"));
}

#[test]
fn render_pipewire_pulse_wine_guard_conf_exact_contract() {
    let expected = "\
# Managed by NiriDesk Studio — Universal Wine/Proton/Game PipeWire-Pulse Buffer Floor
# Prevents PulseAudio clients (e.g. Wine/Wwise) from requesting fragile 128/256 quanta
# under heavy GPU/shader compilation load while keeping latency at ~10.67 ms.
pulse.properties = {
pulse.min.req     = 512/48000
pulse.min.quantum = 512/48000
}
";
    let rendered = render_pipewire_pulse_wine_guard_conf();
    assert_eq!(rendered, expected);
    assert_eq!(rendered.matches('{').count(), rendered.matches('}').count());
    assert!(!rendered.contains("force-rate"));
    assert!(!rendered.contains("max.quantum"));
    assert!(!rendered.contains("disable-batch"));
}

#[test]
fn all_17_bidi_and_c0_c1_controls_stripped_in_renderer_and_display_name() {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);

    for ch in ALL_17_BIDI.into_iter().chain(controls) {
        let dump = json!([usb_node(
            json!({
                "media.class": "Audio/Sink", "device.api": "alsa", "device.bus": "usb",
                "node.name": format!("alsa_output.usb-\"q\"\\s{ch}x"),
                "node.nick": format!("HiRes{ch}Pro")
            }),
            json!({ "Format": [{ "rate": 192000 }] })
        )])
        .to_string();

        let sinks = parse_pw_dump_high_rate_usb_sinks(&dump);
        assert_eq!(sinks.len(), 1, "ch={ch:?}");
        let expected_nick = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "HiRes Pro"
        } else {
            "HiResPro"
        };
        assert_eq!(sinks[0].display_name, expected_nick, "ch={ch:?}");

        let rendered = render_wireplumber_usb_guard_conf(&sinks);
        let name_lines: Vec<&str> = rendered
            .lines()
            .filter(|l| l.contains("node.name ="))
            .collect();
        assert_eq!(
            name_lines,
            ["        node.name = \"alsa_output.usb-\\\"q\\\"\\\\sx\""],
            "ch={ch:?}"
        );
        assert!(!name_lines[0].contains(ch), "leaked ch={ch:?}");
    }
}

#[test]
fn enable_guard_with_only_48k_removes_stale_wp_and_writes_wine_pulse() {
    let tmp = unique_tmp_dir("only-48k");
    let wp_path = tmp.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL);
    fs::create_dir_all(wp_path.parent().unwrap()).unwrap();
    fs::write(&wp_path, b"stale-high-rate-rule").unwrap();

    // Enabling with no high-rate sinks removes stale WP cleanly and writes Wine/Pulse guard.
    assert_eq!(write_audio_xrun_guard_files_in(true, &tmp, &[]).unwrap(), (false, true));
    assert!(!wp_path.exists());
    assert!(pulse_path.is_file());
    assert_eq!(fs::metadata(&pulse_path).unwrap().permissions().mode() & 0o777, 0o644);
    assert_eq!(fs::read_to_string(&pulse_path).unwrap(), render_pipewire_pulse_wine_guard_conf());
    assert!(!has_tmp_siblings(pulse_path.parent().unwrap()));

    assert_eq!(write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap(), (false, false));
    assert_eq!(write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap(), (false, false));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn write_guard_refuses_symlink_targets_and_overwrites_regular_files() {
    let tmp = unique_tmp_dir("write-symlink");
    let wp_path = tmp.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL);
    fs::create_dir_all(wp_path.parent().unwrap()).unwrap();
    fs::create_dir_all(pulse_path.parent().unwrap()).unwrap();
    let victim = tmp.join("victim.conf");
    fs::write(&victim, b"do-not-clobber").unwrap();
    let sink = sample_sink("alsa_output.usb-DAC", 192_000, 512, 512);

    // 1. WirePlumber target symlink rejected during enable with high-rate sinks.
    std::os::unix::fs::symlink(&victim, &wp_path).unwrap();
    let err = write_audio_xrun_guard_files_in(true, &tmp, std::slice::from_ref(&sink)).unwrap_err();
    assert!(matches!(err, SystemOpsError::Io(ref e) if e.kind() == ErrorKind::PermissionDenied));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "do-not-clobber");
    assert!(!pulse_path.exists());

    // 2. WirePlumber target symlink also rejected during enable with empty sinks (stale removal path).
    let err = write_audio_xrun_guard_files_in(true, &tmp, &[]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "do-not-clobber");
    assert!(!pulse_path.exists());

    // 3. PipeWire-Pulse target symlink rejected during enable after replacing wp_path with regular file.
    fs::remove_file(&wp_path).unwrap();
    std::os::unix::fs::symlink(&victim, &pulse_path).unwrap();
    let err = write_audio_xrun_guard_files_in(true, &tmp, std::slice::from_ref(&sink)).unwrap_err();
    assert!(matches!(err, SystemOpsError::Io(ref e) if e.kind() == ErrorKind::PermissionDenied));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "do-not-clobber");

    // 4. Overwriting regular files succeeds with mode 0o644 and zero leftover temp siblings.
    fs::remove_file(&pulse_path).unwrap();
    fs::write(&pulse_path, b"old-pulse").unwrap();
    assert_eq!(write_audio_xrun_guard_files_in(true, &tmp, &[sink]).unwrap(), (true, true));
    assert_eq!(fs::metadata(&wp_path).unwrap().permissions().mode() & 0o777, 0o644);
    assert_eq!(fs::metadata(&pulse_path).unwrap().permissions().mode() & 0o777, 0o644);
    assert!(!has_tmp_siblings(wp_path.parent().unwrap()));
    assert!(!has_tmp_siblings(pulse_path.parent().unwrap()));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn disable_guard_refuses_pulse_symlink_dangling_symlink_and_directory() {
    let tmp = unique_tmp_dir("disable-special");
    let wp_path = tmp.join(WIREPLUMBER_USB_GUARD_REL);
    let pulse_path = tmp.join(PIPEWIRE_PULSE_WINE_GUARD_REL);
    fs::create_dir_all(wp_path.parent().unwrap()).unwrap();
    fs::create_dir_all(pulse_path.parent().unwrap()).unwrap();
    let victim = tmp.join("victim.conf");
    fs::write(&victim, b"keep-pulse").unwrap();

    // 1. PipeWire-Pulse symlink target refused.
    std::os::unix::fs::symlink(&victim, &pulse_path).unwrap();
    let err = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    assert!(pulse_path.symlink_metadata().is_ok());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep-pulse");
    fs::remove_file(&pulse_path).unwrap();

    // 2. Dangling WirePlumber symlink refused.
    std::os::unix::fs::symlink(tmp.join("missing.conf"), &wp_path).unwrap();
    let err = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    assert!(wp_path.symlink_metadata().is_ok());

    // 3. Directory at WirePlumber config path refused.
    fs::remove_file(&wp_path).unwrap();
    fs::create_dir(&wp_path).unwrap();
    let err = write_audio_xrun_guard_files_in(false, &tmp, &[]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));
    assert!(wp_path.is_dir());

    let _ = fs::remove_dir_all(&tmp);
}
