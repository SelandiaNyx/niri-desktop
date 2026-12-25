//! Unit tests for `niridesk_sys::audio_profiles::cards` internal helpers and data models.
//!
//! End-to-end card JSON roundtrip and live read-only daemon probes live in
//! `audio_profiles/tests.rs`.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::{Map, json};

use super::parse::{classify_card_bus, json_u32, parse_bool_or_availability};
use super::validate::validate_pactl_identifier;
use super::*;

fn sample_profile(name: &str) -> AudioCardProfileInfo {
    AudioCardProfileInfo {
        name: name.to_string(),
        description: String::new(),
        sinks: 1,
        sources: 0,
        priority: 10,
        available: true,
        active: false,
        bluetooth_codec: None,
    }
}

#[test]
fn bus_labels_and_icons_respect_single_language() {
    assert_eq!(AudioCardBus::Bluetooth.label(true), "Bluetooth 蓝牙");
    assert_eq!(AudioCardBus::Bluetooth.label(false), "Bluetooth");
    assert_eq!(AudioCardBus::Pci.label(true), "PCIe 主板");
    assert_eq!(AudioCardBus::Pci.label(false), "PCIe / Onboard");
    assert_eq!(AudioCardBus::HdmiDisplayPort.label(true), "HDMI/DP");
    assert_eq!(AudioCardBus::HdmiDisplayPort.label(false), "HDMI / DP");
    assert_eq!(AudioCardBus::Other.label(true), "其他设备");
    assert_eq!(AudioCardBus::Other.label(false), "Other");
    assert_eq!(AudioCardBus::Usb.icon_name(), "audio-headphones-symbolic");
}

#[test]
fn codec_labels_and_a2dp_classification() {
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-aptx-hd"),
        Some(BluetoothCodecKind::AptxHd)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp_sink"),
        Some(BluetoothCodecKind::Sbc)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("a2dp-sink-opus"),
        Some(BluetoothCodecKind::Other)
    );
    assert_eq!(
        BluetoothCodecKind::from_profile_name("handsfree-head-unit"),
        Some(BluetoothCodecKind::HeadsetUnit)
    );
    assert_eq!(BluetoothCodecKind::Ldac.short_label(), "LDAC");
    assert!(BluetoothCodecKind::AptxHd.is_a2dp_playback());
    assert!(!BluetoothCodecKind::HeadsetUnit.is_a2dp_playback());
}

#[test]
fn json_helper_parsers_handle_mixed_types() {
    let v_true = json!(true);
    let v_avail = json!("available");
    let v_no = json!("no");
    let v_zero = json!(0);
    let v_one = json!(1);
    assert!(parse_bool_or_availability(Some(&v_true)));
    assert!(parse_bool_or_availability(Some(&v_avail)));
    assert!(!parse_bool_or_availability(Some(&v_no)));
    assert!(!parse_bool_or_availability(Some(&v_zero)));
    assert!(parse_bool_or_availability(Some(&v_one)));
    assert!(parse_bool_or_availability(None));

    let v_num = json!(42);
    let v_str = json!("6565");
    let v_bad = json!("abc");
    let v_huge = json!(u64::MAX);
    assert_eq!(json_u32(Some(&v_num)), 42);
    assert_eq!(json_u32(Some(&v_str)), 6565);
    assert_eq!(json_u32(Some(&v_bad)), 0);
    assert_eq!(json_u32(Some(&v_huge)), 0);
}

#[test]
fn classify_card_bus_covers_all_variants() {
    let mut props = Map::new();
    props.insert("device.bus".to_string(), json!("pci"));
    let hdmi = [sample_profile("output:hdmi-stereo")];
    let analog = [sample_profile("output:analog-stereo")];

    assert_eq!(
        classify_card_bus("bluez_card.11_22", "bluez5", None, &[]),
        (AudioCardBus::Bluetooth, None)
    );
    assert_eq!(
        classify_card_bus("alsa_card.usb-DAC-00", "alsa", None, &[]),
        (AudioCardBus::Usb, None)
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-0000_03_00.0", "alsa", Some(&props), &hdmi),
        (AudioCardBus::HdmiDisplayPort, Some("pci".to_string()))
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-0000_00_1f.3", "alsa", Some(&props), &analog),
        (AudioCardBus::Pci, Some("pci".to_string()))
    );
    assert_eq!(
        classify_card_bus("virtual_sink", "pipewire", None, &[]),
        (AudioCardBus::Other, None)
    );
}

#[test]
fn validate_pactl_identifier_enforces_length_and_charset() {
    let max_ok = "a".repeat(256);
    let too_long = "a".repeat(257);
    assert_eq!(
        validate_pactl_identifier(&max_ok, "card name").ok(),
        Some(max_ok.as_str())
    );
    assert!(validate_pactl_identifier(&too_long, "card name").is_err());
    assert!(validate_pactl_identifier("card+1:2_3.4-5", "profile name").is_ok());
    assert!(validate_pactl_identifier("-bad", "card name").is_err());
    assert!(validate_pactl_identifier("bad/slash", "card name").is_err());
}

#[test]
fn command_exists_in_path_checks_executable_bit() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-cards-path-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    assert!(fs::create_dir_all(&tmp).is_ok());

    let bin = tmp.join("mock-audio-bin");
    assert!(fs::write(&bin, b"#!/bin/sh\n").is_ok());
    assert!(fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).is_ok());

    let pv = OsString::from(tmp.as_os_str());
    assert_eq!(command_exists_in_path("mock-audio-bin", Some(&pv)), None);

    assert!(fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).is_ok());
    assert_eq!(
        command_exists_in_path("mock-audio-bin", Some(&pv)),
        Some(bin)
    );
    assert_eq!(command_exists_in_path("mock-audio-bin", None), None);

    let _ = fs::remove_dir_all(&tmp);
}
