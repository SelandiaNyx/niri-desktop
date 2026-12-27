//! Unit tests for `niridesk_sys::audio_profiles` (cards integration and echo-cancel drop-in).
//!
//! - **Coverage**: Card JSON parsing, 5-bus deterministic sorting, `u32` saturation, identifier
//!   validation (including 17 Bidi / 65 C0+DEL+C1 controls / 18 non-control Unicode whitespace),
//!   Bluetooth codec classification, single-language bus labels, `echo_cancel` 32-combo roundtrip,
//!   malformed/oversized/symlink drop-in boundaries, and isolated PipeWire / EasyEffects detection.
//! - **Safety boundaries**: Offline pure-Rust fixtures use an RAII `TempDir` with PID + atomic
//!   counter cleanup; zero `env::set_var`, zero GTK display, zero hardcoded host paths.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::audio::AudioError;

use super::*;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalars (excluding ASCII `' '`).
const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory guard preventing leaked fixtures on panic or parallel test runs.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x3000..=0x303F | 0xFF00..=0xFFEF
        )
    })
}

const SAMPLE_CARDS_JSON: &str = r#"[
  {"index":54,"name":"alsa_card.pci-0000_04_00.0","driver":"alsa",
   "properties":{"device.api":"alsa","device.bus":"pci","device.description":"HDA Intel PCH","alsa.mixer_name":"Intel Battlemage HDMI","device.icon_name":"audio-card-analog-pci"},
   "profiles":{"off":{"description":"Off","sinks":0,"sources":0,"priority":0,"available":true},"output:hdmi-stereo":{"description":"Digital Stereo (HDMI) Output","sinks":1,"sources":0,"priority":5900,"available":true},"output:hdmi-surround-extra1":{"description":"Digital Surround 5.1 (HDMI 2) Output","sinks":1,"sources":0,"priority":600,"available":false},"pro-audio":{"description":"Pro Audio","sinks":4,"sources":0,"priority":1,"available":true}},
   "active_profile":"output:hdmi-stereo"},
  {"index":55,"name":"alsa_card.usb-Test_DAC_Audio-00","driver":"alsa",
   "properties":{"device.api":"alsa","device.bus":"usb","device.description":"Reference USB DAC","device.icon_name":"audio-card-analog-usb"},
   "profiles":{"off":{"description":"Off","sinks":0,"sources":0,"priority":0,"available":true},"output:analog-stereo+input:analog-stereo":{"description":"Analog Stereo Duplex","sinks":1,"sources":1,"priority":6565,"available":true},"pro-audio":{"description":"Pro Audio","sinks":2,"sources":1,"priority":1,"available":true}},
   "active_profile":"output:analog-stereo+input:analog-stereo"},
  {"index":61,"name":"bluez_card.AA_BB_CC_11_22_33","driver":"bluez5",
   "properties":{"device.api":"bluez5","device.bus":"bluetooth","device.description":"WH-1000XM5","api.bluez5.address":"AA:BB:CC:11:22:33","device.icon_name":"audio-headphones"},
   "profiles":{"off":{"description":"Off","sinks":0,"sources":0,"priority":0,"available":true},"a2dp-sink-ldac":{"description":"High Fidelity Playback (A2DP Sink, codec LDAC)","sinks":1,"sources":0,"priority":24,"available":true},"a2dp-sink-aac":{"description":"High Fidelity Playback (A2DP Sink, codec AAC)","sinks":1,"sources":0,"priority":20,"available":true},"a2dp-sink-sbc_xq":{"description":"High Fidelity Playback (A2DP Sink, codec SBC-XQ)","sinks":1,"sources":0,"priority":18,"available":true},"headset-head-unit":{"description":"Handsfree Head Unit (HFP)","sinks":1,"sources":1,"priority":1,"available":true}},
   "active_profile":"a2dp-sink-ldac"}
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
    assert!(cards[0].is_bluetooth());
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
    assert!(!cards[1].is_bluetooth());

    assert_eq!(cards[2].bus, AudioCardBus::HdmiDisplayPort);
    assert_eq!(cards[2].name, "alsa_card.pci-0000_04_00.0");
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
    let args = build_set_card_profile_args(
        "alsa_card.pci-0000_80_1f.3",
        "output:analog-stereo+input:analog-stereo",
    )
    .unwrap();
    assert_eq!(args[0], "set-card-profile");
    assert_eq!(args[1], "alsa_card.pci-0000_80_1f.3");
    assert_eq!(args[2], "output:analog-stereo+input:analog-stereo");

    // Boundary lengths: 256 bytes accepted, 257 bytes rejected.
    let max_ok = "a".repeat(256);
    let over_max = "a".repeat(257);
    assert_eq!(validate_card_name(&max_ok).unwrap(), max_ok);
    assert_eq!(validate_profile_name(&max_ok).unwrap(), max_ok);
    assert!(validate_card_name(&over_max).is_err());
    assert!(validate_profile_name(&over_max).is_err());

    // Internal hyphen allowed; leading hyphen, '.', and '..' rejected.
    assert!(validate_card_name("card-0").is_ok());
    assert!(build_set_card_profile_args("bad card", "a2dp-sink-ldac").is_err());
    assert!(build_set_card_profile_args("bluez_card.AA_BB", "-flag").is_err());

    for bad in [
        "",
        " ",
        ".",
        "..",
        "card with spaces",
        "-flag-injection",
        "card;rm -rf /",
        "card\nnewline",
        "../etc/passwd",
        "a2dp-sink-ldac ",
        " a2dp-sink-ldac",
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
fn validates_identifiers_against_bidi_controls_and_unicode_whitespace() {
    for ch in ALL_17_BIDI {
        let injected = format!("card{ch}name");
        assert!(validate_card_name(&injected).is_err(), "bidi {ch:?}");
        assert!(validate_profile_name(&injected).is_err(), "bidi {ch:?}");
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut ctrl_count = 0_usize;
    for ch in controls {
        ctrl_count += 1;
        let injected = format!("card{ch}name");
        assert!(validate_card_name(&injected).is_err(), "ctrl {ch:?}");
        assert!(validate_profile_name(&injected).is_err(), "ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    for ws in NON_CONTROL_UNICODE_WS {
        let injected = format!("card{ws}name");
        assert!(validate_card_name(&injected).is_err(), "ws {ws:?}");
        assert!(validate_profile_name(&injected).is_err(), "ws {ws:?}");
    }
}

#[test]
fn classifies_all_common_bluetooth_codecs_and_strips_bidi() {
    let cases = [
        ("a2dp-sink-ldac", Some(BluetoothCodecKind::Ldac)),
        ("a2dp-sink-aptx_hd", Some(BluetoothCodecKind::AptxHd)),
        ("a2dp-sink-aptx-hd", Some(BluetoothCodecKind::AptxHd)),
        ("a2dp-sink-aptx", Some(BluetoothCodecKind::Aptx)),
        ("a2dp-sink-aac", Some(BluetoothCodecKind::Aac)),
        ("bap-sink-aac", Some(BluetoothCodecKind::Aac)),
        ("a2dp-sink-sbc_xq", Some(BluetoothCodecKind::SbcXq)),
        ("a2dp-sink-sbc-xq", Some(BluetoothCodecKind::SbcXq)),
        ("a2dp-sink-sbc", Some(BluetoothCodecKind::Sbc)),
        ("a2dp-sink", Some(BluetoothCodecKind::Sbc)),
        ("a2dp-sink-unknown", Some(BluetoothCodecKind::Other)),
        (
            "headset-head-unit-msbc",
            Some(BluetoothCodecKind::HeadsetUnit),
        ),
        (
            "handsfree-head-unit",
            Some(BluetoothCodecKind::HeadsetUnit),
        ),
        ("off", None),
        ("pro-audio", None),
        ("", None),
    ];
    for (name, expected) in cases {
        assert_eq!(
            BluetoothCodecKind::from_profile_name(name),
            expected,
            "profile={name:?}"
        );
    }

    for ch in ALL_17_BIDI {
        let dirty = format!("{ch}A2DP{ch}-sink-LDAC{ch}");
        assert_eq!(
            BluetoothCodecKind::from_profile_name(&dirty),
            Some(BluetoothCodecKind::Ldac),
            "bidi={ch:?}"
        );
    }

    assert!(!BluetoothCodecKind::HeadsetUnit.is_a2dp_playback());
    assert!(BluetoothCodecKind::Ldac.is_a2dp_playback());
    assert!(BluetoothCodecKind::Other.is_a2dp_playback());
    assert_eq!(BluetoothCodecKind::AptxHd.short_label(), "aptX HD");
    assert_eq!(BluetoothCodecKind::HeadsetUnit.short_label(), "HFP");
}

#[test]
fn audio_card_bus_labels_respect_single_language_purity() {
    let buses = [
        AudioCardBus::Bluetooth,
        AudioCardBus::Usb,
        AudioCardBus::Pci,
        AudioCardBus::HdmiDisplayPort,
        AudioCardBus::Other,
    ];
    let mut icons = HashSet::new();
    for bus in buses {
        let zh = bus.label(true);
        let en = bus.label(false);
        assert!(!zh.is_empty() && !en.is_empty());
        assert!(!contains_cjk(en), "en label contains CJK: {en:?}");
        assert!(icons.insert(bus.icon_name()), "duplicate icon for {bus:?}");
    }
}

#[test]
fn parse_pactl_cards_json_handles_fallbacks_saturation_and_five_bus_order() {
    let raw = r#"[
      {"index":999999999999,"name":"   "},
      {"index":10,"name":"virtual_sink_card","properties":{"device.product.name":"  Fallback Product  "},
       "profiles":{" ":{"description":"blank"},"custom":{"sinks":"4294967296","sources":-5,"priority":4294967296,"available":"yes"}},
       "active_profile":"missing-profile"},
      {"index":2,"name":"alsa_card.pci-0000_00_02.0","driver":"alsa",
       "properties":{"alsa.mixer_name":"HDMI DisplayPort"},"profiles":{"output:hdmi-stereo":{"available":"available"}}},
      {"index":1,"name":"alsa_card.pci-0000_00_1f.3","driver":"alsa",
       "properties":{"device.string":"front:CARD=PCH","device.nick":"Onboard Nick"},"profiles":{"output:analog-stereo":{"available":1}}},
      {"index":5,"name":"alsa_card.usb-DAC-00",
       "properties":{"alsa.card_name":"ALSA USB Card"},"profiles":{"off":{"available":0}}},
      {"index":9,"name":"bluez_card.11_22_33_44_55_66",
       "properties":{"device.string":"short:addr","api.bluez5.address":"11:22:33:44:55:66"},"profiles":{"a2dp-sink-ldac":{}}}
    ]"#;
    let cards = parse_pactl_cards_json(raw).unwrap();
    assert_eq!(cards.len(), 5);
    assert_eq!(
        cards.iter().map(|c| c.bus).collect::<Vec<_>>(),
        vec![
            AudioCardBus::Bluetooth,
            AudioCardBus::Usb,
            AudioCardBus::Pci,
            AudioCardBus::HdmiDisplayPort,
            AudioCardBus::Other,
        ]
    );

    assert_eq!(
        cards[0].bluetooth_address.as_deref(),
        Some("11:22:33:44:55:66")
    );
    assert_eq!(cards[1].description, "ALSA USB Card");
    assert_eq!(cards[2].description, "Onboard Nick");
    assert!(cards[2].bluetooth_address.is_none());
    assert_eq!(cards[4].description, "Fallback Product");
    assert!(cards[4].active_profile_info().is_none());
    // u32 overflow values saturate/fallback to 0 rather than panicking or wrapping.
    assert_eq!(cards[4].profiles[0].sinks, 0);
    assert_eq!(cards[4].profiles[0].sources, 0);
    assert_eq!(cards[4].profiles[0].priority, 0);
    assert!(cards[4].profiles[0].available);
}

#[test]
fn echo_cancel_support_truth_table_and_all_32_combinations_roundtrip() {
    assert_eq!(
        EchoCancelOptions::default(),
        EchoCancelOptions {
            noise_suppression: true,
            gain_control: true,
            high_pass_filter: true,
            voice_detection: true,
            monitor_mode: true,
        }
    );

    for (mod_ok, aec_ok, expected) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let st = EchoCancelStatus {
            conf_installed: false,
            conf_path: PathBuf::from(PIPEWIRE_ECHO_CANCEL_REL),
            module_available: mod_ok,
            webrtc_aec_available: aec_ok,
            runtime_node_active: false,
            options: EchoCancelOptions::default(),
            easyeffects: EasyEffectsStatus::default(),
        };
        assert_eq!(st.is_supported(), expected);
    }

    for mask in 0_u8..32 {
        let opts = EchoCancelOptions {
            noise_suppression: (mask & 1) != 0,
            gain_control: (mask & 2) != 0,
            high_pass_filter: (mask & 4) != 0,
            voice_detection: (mask & 8) != 0,
            monitor_mode: (mask & 16) != 0,
        };
        let rendered = render_echo_cancel_conf(&opts);
        assert!(rendered.contains("flags = [ ifexists nofail ]"));
        assert!(rendered.contains("library.name = aec/libspa-aec-webrtc"));
        assert!(rendered.contains(NIRIDESK_ECHO_CANCEL_SOURCE_NAME));
        assert!(rendered.contains(NIRIDESK_ECHO_CANCEL_SINK_NAME));
        assert!(!rendered.contains("aec.method"));
        assert_eq!(parse_echo_cancel_conf(&rendered), Some(opts));
    }
}

#[test]
fn parse_echo_cancel_conf_handles_comments_duplicates_and_malformed_values() {
    assert_eq!(parse_echo_cancel_conf(""), None);
    assert_eq!(parse_echo_cancel_conf("   \n\t  "), None);
    assert_eq!(parse_echo_cancel_conf("# unrelated config\n"), None);

    // Comment-only mentions of `libpipewire-module-echo-cancel` must be ignored; inline comments keep prefix.
    assert_eq!(
        parse_echo_cancel_conf("# disabled libpipewire-module-echo-cancel\n"),
        None
    );
    assert_eq!(
        parse_echo_cancel_conf("name = libpipewire-module-echo-cancel # active\n"),
        Some(EchoCancelOptions::default())
    );

    let tricky = "\
        # webrtc.noise_suppression = false\n\
        name = libpipewire-module-echo-cancel\n\
        my.webrtc.noise_suppression = false\n\
        webrtc.noise_suppression_extra = false\n\
        webrtc.noise_suppression\t=\tfalse, # inline comment\n\
        webrtc.noise_suppression = true\n\
        webrtc.gain_control = yes\n\
        webrtc.high_pass_filter = \u{202E}false\n\
        webrtc.voice_detection = false,\n\
        monitor.mode = \u{00A0}false\u{3000}\n\
    ";
    let parsed = parse_echo_cancel_conf(tricky).unwrap();
    assert!(!parsed.noise_suppression); // first match wins, trailing comma + comment ignored
    assert!(parsed.gain_control); // non-bool literal falls back to default `true`
    assert!(parsed.high_pass_filter); // Bidi prefix breaks exact "false" match -> default `true`
    assert!(!parsed.voice_detection);
    assert!(!parsed.monitor_mode); // Unicode whitespace trimmed by `str::trim()`

    for ch in ALL_17_BIDI {
        let raw = format!("libpipewire-module-echo-cancel\nmonitor.mode = {ch}false\n");
        assert!(parse_echo_cancel_conf(&raw).unwrap().monitor_mode);
    }
    for ws in NON_CONTROL_UNICODE_WS {
        let raw = format!("libpipewire-module-echo-cancel\nmonitor.mode = {ws}false{ws}\n");
        assert!(!parse_echo_cancel_conf(&raw).unwrap().monitor_mode);
    }
}

#[test]
fn echo_cancel_dropin_roundtrips_and_toggles_cleanly_in_temp_dir() {
    let tmp = TempDir::new("niridesk-echo-cancel-test");
    let custom = EchoCancelOptions {
        noise_suppression: true,
        gain_control: false,
        high_pass_filter: true,
        voice_detection: false,
        monitor_mode: true,
    };

    assert!(write_echo_cancel_conf_in(true, tmp.path(), &custom).unwrap());
    let conf_path = tmp.path().join(PIPEWIRE_ECHO_CANCEL_REL);
    assert_eq!(
        fs::metadata(&conf_path).unwrap().permissions().mode() & 0o777,
        0o644
    );

    let txt = fs::read_to_string(&conf_path).unwrap();
    assert_eq!(parse_echo_cancel_conf(&txt), Some(custom));

    let status = probe_echo_cancel_status_in(
        tmp.path(),
        true,
        true,
        true,
        EasyEffectsStatus::default(),
    );
    assert!(status.conf_installed);
    assert!(status.is_supported());
    assert!(status.runtime_node_active);
    assert_eq!(status.options, custom);

    // Overwriting existing drop-in persists updated options atomically.
    let updated = EchoCancelOptions {
        noise_suppression: false,
        ..custom
    };
    assert!(write_echo_cancel_conf_in(true, tmp.path(), &updated).unwrap());
    assert_eq!(
        probe_echo_cancel_status_in(
            tmp.path(),
            false,
            true,
            true,
            EasyEffectsStatus::default(),
        )
        .options,
        updated
    );

    assert!(!write_echo_cancel_conf_in(false, tmp.path(), &custom).unwrap());
    assert!(!conf_path.exists());
    // Idempotent disable when file already absent.
    assert!(!write_echo_cancel_conf_in(false, tmp.path(), &custom).unwrap());
}

#[test]
fn echo_cancel_write_and_probe_handle_corrupt_oversized_and_blocked_paths() {
    let tmp = TempDir::new("niridesk-echo-cancel-edge");
    let conf_path = tmp.path().join(PIPEWIRE_ECHO_CANCEL_REL);

    // Absent drop-in yields default options.
    let absent = probe_echo_cancel_status_in(
        tmp.path(),
        false,
        false,
        false,
        EasyEffectsStatus::default(),
    );
    assert!(!absent.conf_installed);
    assert!(!absent.is_supported());
    assert_eq!(absent.options, EchoCancelOptions::default());

    // Corrupt / unrelated drop-in stays marked installed and falls back to defaults.
    fs::create_dir_all(conf_path.parent().unwrap()).unwrap();
    fs::write(&conf_path, "# corrupt content\n").unwrap();
    let corrupt = probe_echo_cancel_status_in(
        tmp.path(),
        false,
        true,
        true,
        EasyEffectsStatus::default(),
    );
    assert!(corrupt.conf_installed);
    assert_eq!(corrupt.options, EchoCancelOptions::default());

    // Oversized drop-in (> 256 KiB) triggers bounded read fallback to defaults.
    let mut huge = String::from("libpipewire-module-echo-cancel\nmonitor.mode = false\n");
    huge.push_str(&"#".repeat(260 * 1024));
    fs::write(&conf_path, huge).unwrap();
    let oversized = probe_echo_cancel_status_in(
        tmp.path(),
        false,
        true,
        true,
        EasyEffectsStatus::default(),
    );
    assert!(oversized.conf_installed);
    assert_eq!(oversized.options, EchoCancelOptions::default());

    // Dangling and live symlinks at conf_path must be rejected by both write and probe.
    fs::remove_file(&conf_path).unwrap();
    let missing_target = tmp.path().join("does-not-exist.conf");
    symlink(&missing_target, &conf_path).unwrap();
    let err = write_echo_cancel_conf_in(false, tmp.path(), &EchoCancelOptions::default()).unwrap_err();
    assert!(matches!(err, AudioError::Io(ref e) if e.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(fs::symlink_metadata(&conf_path).is_ok());
    assert!(!probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default()).conf_installed);
    let real_target = tmp.path().join("real-target.conf");
    fs::write(&real_target, "libpipewire-module-echo-cancel\nmonitor.mode = false\n").unwrap();
    fs::remove_file(&conf_path).unwrap();
    symlink(&real_target, &conf_path).unwrap();
    let sym_st = probe_echo_cancel_status_in(tmp.path(), false, true, true, EasyEffectsStatus::default());
    assert!(!sym_st.conf_installed);
    assert_eq!(sym_st.options, EchoCancelOptions::default());

    // Parent path blocked by regular file must return Err on enable.
    let blocked = TempDir::new("niridesk-echo-cancel-blocked");
    fs::write(blocked.path().join("pipewire"), b"not-a-dir").unwrap();
    assert!(write_echo_cancel_conf_in(true, blocked.path(), &EchoCancelOptions::default()).is_err());
}

#[test]
fn detects_echo_cancel_modules_and_easyeffects_in_isolated_dirs() {
    let tmp = TempDir::new("niridesk-easyeffects-test");
    let bin_dir = tmp.path().join("bin");
    let bin_dir_2 = tmp.path().join("bin2");
    let pw_dir = tmp.path().join("pw");
    let aec_dir = tmp.path().join("aec");
    let proc_dir = tmp.path().join("proc");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::create_dir_all(&bin_dir_2).unwrap();
    fs::create_dir_all(&pw_dir).unwrap();
    fs::create_dir_all(&aec_dir).unwrap();
    fs::create_dir_all(proc_dir.join("1234")).unwrap();
    fs::create_dir_all(proc_dir.join("5678")).unwrap(); // missing comm file
    fs::create_dir_all(proc_dir.join("easyeffects")).unwrap(); // non-digit dir ignored

    assert_eq!(detect_pipewire_echo_cancel_modules_in(&[], &[]), (false, false));
    assert_eq!(
        detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]),
        (false, false)
    );

    // Directory with matching .so name must not be treated as a regular file.
    fs::create_dir_all(pw_dir.join("libpipewire-module-echo-cancel.so")).unwrap();
    assert_eq!(
        detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]),
        (false, false)
    );
    fs::remove_dir(pw_dir.join("libpipewire-module-echo-cancel.so")).unwrap();

    fs::write(pw_dir.join("libpipewire-module-echo-cancel.so"), b"").unwrap();
    assert_eq!(
        detect_pipewire_echo_cancel_modules_in(&[&pw_dir], &[&aec_dir]),
        (true, false)
    );
    fs::write(aec_dir.join("libspa-aec-webrtc.so"), b"").unwrap();
    let missing_dir = tmp.path().join("missing");
    assert_eq!(
        detect_pipewire_echo_cancel_modules_in(&[&missing_dir, &pw_dir], &[&aec_dir]),
        (true, true)
    );

    // Non-executable file in first PATH dir must be skipped; executable in second dir is found.
    let non_exec = bin_dir.join("easyeffects");
    fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
    let ee_bin = bin_dir_2.join("easyeffects");
    fs::write(&ee_bin, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&ee_bin, fs::Permissions::from_mode(0o755)).unwrap();

    fs::write(proc_dir.join("easyeffects/comm"), b"easyeffects\n").unwrap();
    let not_running = detect_easyeffects_status_in(None, &[], &proc_dir);
    assert!(!not_running.installed);
    assert!(!not_running.running);

    fs::write(proc_dir.join("1234/comm"), b"EasyEffects\n").unwrap();
    let pv = std::env::join_paths([Path::new("relative/bin"), &bin_dir, &bin_dir_2]).unwrap();
    let ee = detect_easyeffects_status_in(Some(&pv), &[], &proc_dir);
    assert!(ee.installed);
    assert_eq!(ee.binary_path, Some(ee_bin));
    assert!(!ee.flatpak_installed);
    assert!(ee.running);

    // Flatpak export detection requires executable mode bits.
    let flatpak_dir = tmp.path().join("flatpak/bin");
    fs::create_dir_all(&flatpak_dir).unwrap();
    let fp_bin = flatpak_dir.join("com.github.wwmm.easyeffects");
    fs::write(&fp_bin, b"#!/bin/sh\n").unwrap();
    fs::set_permissions(&fp_bin, fs::Permissions::from_mode(0o644)).unwrap();
    let empty_pv = OsString::from("");
    let no_proc = tmp.path().join("no-proc");
    assert!(!detect_easyeffects_status_in(Some(&empty_pv), &[&flatpak_dir], &no_proc).flatpak_installed);
    fs::set_permissions(&fp_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let ee_fp = detect_easyeffects_status_in(Some(&empty_pv), &[&flatpak_dir], &no_proc);
    assert!(ee_fp.installed);
    assert!(ee_fp.flatpak_installed);
    assert!(ee_fp.binary_path.is_none());
    assert!(!ee_fp.running);
}

#[test]
fn malformed_cards_json_and_monitor_false_roundtrip_handle_gracefully() {
    assert!(parse_pactl_cards_json("not json").is_err());
    assert!(parse_pactl_cards_json("{\"unexpected\": 1}").is_err());
    assert!(parse_pactl_cards_json("null").is_err());
    assert!(parse_pactl_cards_json("42").is_err());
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
