//! Unit and security tests for `niridesk_sys::audio_guard`.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::system_ops::SystemOpsError;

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
