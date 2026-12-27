//! SPA-JSON rendering, Wine/Pulse floor contract, sanitization, and symlink-safe rollback tests.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;

use serde_json::json;

use super::super::{
    PIPEWIRE_PULSE_WINE_GUARD_REL, UsbAudioSinkGuardInfo, WIREPLUMBER_USB_GUARD_REL,
    parse_pw_dump_high_rate_usb_sinks, render_pipewire_pulse_wine_guard_conf,
    render_wireplumber_usb_guard_conf, write_audio_xrun_guard_files_in,
};
use super::{ALL_17_BIDI, has_tmp_siblings, sample_sink, unique_tmp_dir, usb_node};
use crate::system_ops::SystemOpsError;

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
