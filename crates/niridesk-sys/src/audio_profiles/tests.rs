//! Unit tests for `niridesk_sys::audio_profiles`.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;

const SAMPLE_CARDS_JSON: &str = r#"[
  {
    "index": 54,
    "name": "alsa_card.pci-0000_04_00.0",
    "driver": "alsa",
    "properties": {
      "device.api": "alsa",
      "device.bus": "pci",
      "device.description": "HDA Intel PCH",
      "alsa.mixer_name": "Intel Battlemage HDMI",
      "device.icon_name": "audio-card-analog-pci"
    },
    "profiles": {
      "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
      "output:hdmi-stereo": { "description": "Digital Stereo (HDMI) Output", "sinks": 1, "sources": 0, "priority": 5900, "available": true },
      "output:hdmi-surround-extra1": { "description": "Digital Surround 5.1 (HDMI 2) Output", "sinks": 1, "sources": 0, "priority": 600, "available": false },
      "pro-audio": { "description": "Pro Audio", "sinks": 4, "sources": 0, "priority": 1, "available": true }
    },
    "active_profile": "output:hdmi-stereo"
  },
  {
    "index": 55,
    "name": "alsa_card.usb-Test_DAC_Audio-00",
    "driver": "alsa",
    "properties": {
      "device.api": "alsa",
      "device.bus": "usb",
      "device.description": "Reference USB DAC",
      "device.icon_name": "audio-card-analog-usb"
    },
    "profiles": {
      "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
      "output:analog-stereo+input:analog-stereo": { "description": "Analog Stereo Duplex", "sinks": 1, "sources": 1, "priority": 6565, "available": true },
      "pro-audio": { "description": "Pro Audio", "sinks": 2, "sources": 1, "priority": 1, "available": true }
    },
    "active_profile": "output:analog-stereo+input:analog-stereo"
  },
  {
    "index": 61,
    "name": "bluez_card.AA_BB_CC_11_22_33",
    "driver": "bluez5",
    "properties": {
      "device.api": "bluez5",
      "device.bus": "bluetooth",
      "device.description": "WH-1000XM5",
      "api.bluez5.address": "AA:BB:CC:11:22:33",
      "device.icon_name": "audio-headphones"
    },
    "profiles": {
      "off": { "description": "Off", "sinks": 0, "sources": 0, "priority": 0, "available": true },
      "a2dp-sink-ldac": { "description": "High Fidelity Playback (A2DP Sink, codec LDAC)", "sinks": 1, "sources": 0, "priority": 24, "available": true },
      "a2dp-sink-aac": { "description": "High Fidelity Playback (A2DP Sink, codec AAC)", "sinks": 1, "sources": 0, "priority": 20, "available": true },
      "a2dp-sink-sbc_xq": { "description": "High Fidelity Playback (A2DP Sink, codec SBC-XQ)", "sinks": 1, "sources": 0, "priority": 18, "available": true },
      "headset-head-unit": { "description": "Handsfree Head Unit (HFP)", "sinks": 1, "sources": 1, "priority": 1, "available": true }
    },
    "active_profile": "a2dp-sink-ldac"
  }
]"#;

#[test]
fn parses_cards_buses_bluetooth_codecs_and_sorts_deterministically() {
    let cards = parse_pactl_cards_json(SAMPLE_CARDS_JSON).unwrap();
    assert_eq!(cards.len(), 3);

    // Bluetooth card sorted first, then USB, then HDMI/DP
    assert_eq!(cards[0].bus, AudioCardBus::Bluetooth);
    assert_eq!(cards[0].name, "bluez_card.AA_BB_CC_11_22_33");
    assert_eq!(cards[0].description, "WH-1000XM5");
    assert_eq!(
        cards[0].bluetooth_address.as_deref(),
        Some("AA:BB:CC:11:22:33")
    );
    assert_eq!(cards[0].active_profile.as_deref(), Some("a2dp-sink-ldac"));
    assert_eq!(
        cards[0].active_profile_info().and_then(|p| p.bluetooth_codec),
        Some(BluetoothCodecKind::Ldac)
    );
    // Profiles sorted by availability + priority descending + `off` last
    let bt_names: Vec<&str> = cards[0].profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        bt_names,
        vec![
            "a2dp-sink-ldac",
            "a2dp-sink-aac",
            "a2dp-sink-sbc_xq",
            "headset-head-unit",
            "off"
        ]
    );

    assert_eq!(cards[1].bus, AudioCardBus::Usb);
    assert_eq!(cards[1].description, "Reference USB DAC");

    assert_eq!(cards[2].bus, AudioCardBus::HdmiDisplayPort);
    assert_eq!(cards[2].name, "alsa_card.pci-0000_04_00.0");
    // Unavailable HDMI profile appears after available ones and before `off` (or after `off` since `available` is primary sort)
    let hdmi_avail: Vec<&str> = cards[2]
        .profiles
        .iter()
        .filter(|p| p.available)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(hdmi_avail, vec!["output:hdmi-stereo", "pro-audio", "off"]);
}

#[test]
fn rejects_invalid_card_and_profile_identifiers() {
    assert!(build_set_card_profile_args("bluez_card.AA_BB", "a2dp-sink-ldac").is_ok());
    assert!(
        build_set_card_profile_args(
            "alsa_card.pci-0000_80_1f.3",
            "output:analog-stereo+input:analog-stereo"
        )
        .is_ok()
    );

    for bad in [
        "",
        " ",
        "card with spaces",
        "-flag-injection",
        "card;rm -rf /",
        "card\nnewline",
        "../etc/passwd",
        "a2dp-sink-ldac ",
    ] {
        assert!(
            validate_card_name(bad).is_err(),
            "expected invalid card rejected: {bad:?}"
        );
        assert!(
            validate_profile_name(bad).is_err(),
            "expected invalid profile rejected: {bad:?}"
        );
    }
}

#[test]
fn classifies_all_common_bluetooth_codecs() {
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-ldac"),
        Some(BluetoothCodecKind::Ldac)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-aptx_hd"),
        Some(BluetoothCodecKind::AptxHd)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-aptx"),
        Some(BluetoothCodecKind::Aptx)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-aac"),
        Some(BluetoothCodecKind::Aac)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-sbc_xq"),
        Some(BluetoothCodecKind::SbcXq)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-sbc"),
        Some(BluetoothCodecKind::Sbc)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("headset-head-unit-msbc"),
        Some(BluetoothCodecKind::HeadsetUnit)
    );
    assert_eq!(BluetoothCodecKind::from_profile_name("off"), None);
    assert_eq!(BluetoothCodecKind::from_profile_name("pro-audio"), None);
}

#[test]
fn echo_cancel_dropin_roundtrips_and_toggles_cleanly_in_temp_dir() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-echo-cancel-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let custom = EchoCancelOptions {
        noise_suppression: true,
        gain_control: false,
        high_pass_filter: true,
        voice_detection: false,
        monitor_mode: true,
    };

    let written = write_echo_cancel_conf_in(true, &tmp, &custom).unwrap();
    assert!(written);

    let conf_path = tmp.join(PIPEWIRE_ECHO_CANCEL_REL);
    let txt = fs::read_to_string(&conf_path).unwrap();
    assert!(txt.contains("libpipewire-module-echo-cancel"));
    assert!(txt.contains("flags = [ ifexists nofail ]"));
    assert!(txt.contains("library.name = aec/libspa-aec-webrtc"));
    assert!(txt.contains("webrtc.noise_suppression = true"));
    assert!(txt.contains("webrtc.gain_control = false"));

    let parsed = parse_echo_cancel_conf(&txt).unwrap();
    assert_eq!(parsed, custom);

    let status = probe_echo_cancel_status_in(
        &tmp,
        true,
        true,
        true,
        EasyEffectsStatus::default(),
    );
    assert!(status.conf_installed);
    assert!(status.is_supported());
    assert!(status.runtime_node_active);
    assert_eq!(status.options, custom);

    let disabled = write_echo_cancel_conf_in(false, &tmp, &custom).unwrap();
    assert!(!disabled);
    assert!(!conf_path.exists());

    // Idempotent disable when file already absent
    assert!(!write_echo_cancel_conf_in(false, &tmp, &custom).unwrap());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn detects_echo_cancel_modules_and_easyeffects_in_isolated_dirs() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-easyeffects-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let bin_dir = tmp.join("bin");
    let pw_dir = tmp.join("pw");
    let aec_dir = tmp.join("aec");
    let proc_dir = tmp.join("proc");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&pw_dir).unwrap();
    fs::create_dir_all(&aec_dir).unwrap();
    fs::create_dir_all(proc_dir.join("1234")).unwrap();

    let (m0, a0) = detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]);
    assert!(!m0 && !a0);

    fs::write(pw_dir.join("libpipewire-module-echo-cancel.so"), b"").unwrap();
    fs::write(aec_dir.join("libspa-aec-webrtc.so"), b"").unwrap();
    let (m1, a1) = detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]);
    assert!(m1 && a1);

    let ee_bin = bin_dir.join("easyeffects");
    fs::write(&ee_bin, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&ee_bin, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(proc_dir.join("1234/comm"), b"easyeffects\n").unwrap();

    let pv = OsString::from(bin_dir.as_os_str());
    let ee = detect_easyeffects_status_in(Some(&pv), &[], &proc_dir);
    assert!(ee.installed);
    assert_eq!(ee.binary_path, Some(ee_bin));
    assert!(ee.running);

    let flatpak_dir = tmp.join("flatpak/bin");
    fs::create_dir_all(&flatpak_dir).unwrap();
    fs::write(flatpak_dir.join("com.github.wwmm.easyeffects"), b"#!/bin/sh\n").unwrap();
    let ee_fp = detect_easyeffects_status_in(None, &[&flatpak_dir], &proc_dir);
    assert!(ee_fp.installed);
    assert!(ee_fp.flatpak_installed);
    assert!(ee_fp.binary_path.is_none());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn malformed_cards_json_and_monitor_false_roundtrip_handle_gracefully() {
    assert!(parse_pactl_cards_json("not json").is_err());
    assert!(parse_pactl_cards_json("{\"unexpected\": 1}").is_err());
    assert_eq!(parse_pactl_cards_json("[]").unwrap().len(), 0);

    let opts = EchoCancelOptions {
        noise_suppression: false,
        gain_control: true,
        high_pass_filter: false,
        voice_detection: true,
        monitor_mode: false,
    };
    let conf = render_echo_cancel_conf(&opts);
    assert_eq!(parse_echo_cancel_conf(&conf), Some(opts));
    assert_eq!(parse_echo_cancel_conf("# unrelated config\n"), None);
}

#[tokio::test]
async fn live_readonly_card_and_echo_cancel_probes_succeed_without_mutation() {
    let probe = probe_audio_cards_status().await;
    if probe.pactl_available && probe.pipewire_online {
        for card in &probe.cards {
            assert!(!card.name.is_empty());
            assert!(!card.description.is_empty());
            assert!(!card.profiles.is_empty());
        }
    }
    let ec = probe_echo_cancel_status().await;
    assert!(ec.conf_path.ends_with(PIPEWIRE_ECHO_CANCEL_REL));
}
