//! Unit tests for `niridesk_sys::audio_profiles::cards` internal helpers, validation boundaries,
//! JSON parsing, deterministic sorting, and `PATH` executable discovery.
//!
//! - **Owns**: Offline pure-Rust edge-case verification for `types`, `validate`, `parse`, and
//!   `probe::command_exists_in_path` (zero daemon calls, zero `env::set_var`, zero host paths).
//! - **Does NOT own**: Native `libpulse` daemon access (`cards/probe.rs`) or
//!   echo-cancel drop-in management (`audio_profiles/echo_cancel.rs`).
//! - **Safety boundaries**: Filesystem tests use an RAII `TempDir` guard with unique PID + atomic
//!   counter cleanup so parallel tests and panics never leak directories.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use super::parse::{classify_card_bus, json_u32, parse_bool_or_availability};
use super::validate::validate_pactl_identifier;
use super::*;

mod profiles;

type BusCase = (
    &'static str,
    &'static str,
    Option<(&'static str, &'static str)>,
    &'static [&'static str],
    AudioCardBus,
    Option<&'static str>,
);
type CodecCase = (&'static str, Option<BluetoothCodecKind>);
type BoolCase = (Option<Value>, bool, &'static str);
type U32Case = (Option<Value>, u32, &'static str);

const ALL_BUSES: [AudioCardBus; 5] = [
    AudioCardBus::Bluetooth,
    AudioCardBus::Usb,
    AudioCardBus::Pci,
    AudioCardBus::HdmiDisplayPort,
    AudioCardBus::Other,
];
const ALL_CODECS: [BluetoothCodecKind; 15] = [
    BluetoothCodecKind::Ldac,
    BluetoothCodecKind::AptxHd,
    BluetoothCodecKind::Aptx,
    BluetoothCodecKind::Aac,
    BluetoothCodecKind::SbcXq,
    BluetoothCodecKind::Sbc,
    BluetoothCodecKind::HeadsetUnit,
    BluetoothCodecKind::Other,
    BluetoothCodecKind::AptxLl,
    BluetoothCodecKind::FastStream,
    BluetoothCodecKind::Opus,
    BluetoothCodecKind::Msbc,
    BluetoothCodecKind::Cvsd,
    BluetoothCodecKind::Bap,
    BluetoothCodecKind::Lc3,
];
/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];
/// All 18 non-control Unicode whitespace scalars (excluding ASCII `' '`).
const NON_CONTROL_UNICODE_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory guard preventing leaked fixtures on panic or parallel runs.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());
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

const fn const_str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn canonical_65_controls() -> Vec<char> {
    (0x00_u8..=0x1F)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F)
        .map(char::from)
        .collect()
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
    })
}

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
fn compile_time_invariants_for_enums_and_labels() {
    const {
        assert!(ALL_BUSES.len() == 5);
        assert!(ALL_CODECS.len() == 15);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18);
        assert!(const_str_eq(AudioCardBus::Bluetooth.label(false), "Bluetooth"));
        assert!(const_str_eq(AudioCardBus::Usb.label(true), "USB"));
        assert!(const_str_eq(AudioCardBus::Usb.label(false), "USB"));
        assert!(const_str_eq(AudioCardBus::HdmiDisplayPort.label(true), "HDMI/DP"));
        assert!(const_str_eq(AudioCardBus::HdmiDisplayPort.label(false), "HDMI / DP"));
        assert!(const_str_eq(AudioCardBus::Other.label(false), "Other"));
        assert!(const_str_eq(BluetoothCodecKind::Ldac.short_label(), "LDAC"));
        assert!(const_str_eq(BluetoothCodecKind::AptxHd.short_label(), "aptX HD"));
        assert!(const_str_eq(BluetoothCodecKind::SbcXq.short_label(), "SBC-XQ"));
        assert!(const_str_eq(BluetoothCodecKind::HeadsetUnit.short_label(), "HFP/HSP"));
        assert!(BluetoothCodecKind::Ldac.is_a2dp_playback());
        assert!(BluetoothCodecKind::AptxHd.is_a2dp_playback());
        assert!(BluetoothCodecKind::Aptx.is_a2dp_playback());
        assert!(BluetoothCodecKind::Aac.is_a2dp_playback());
        assert!(BluetoothCodecKind::SbcXq.is_a2dp_playback());
        assert!(BluetoothCodecKind::Sbc.is_a2dp_playback());
        assert!(BluetoothCodecKind::Other.is_a2dp_playback());
        assert!(!BluetoothCodecKind::HeadsetUnit.is_a2dp_playback());
    }
    let controls = canonical_65_controls();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|&c| c.is_control()));
    assert_eq!(controls.into_iter().collect::<HashSet<_>>().len(), 65);
}

#[test]
fn bus_labels_icons_and_serde_roundtrip() {
    let mut icons = HashSet::new();
    for bus in ALL_BUSES {
        let (zh, en, icon) = (bus.label(true), bus.label(false), bus.icon_name());
        assert!(!zh.is_empty() && zh.trim() == zh && !zh.contains("  "));
        assert!(!en.is_empty() && en.trim() == en && !en.contains("  "));
        assert!(!contains_cjk(en) && en.is_ascii());
        assert!(icons.insert(icon) && icon.ends_with("-symbolic"));
        assert!(icon.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        if let Ok(encoded) = serde_json::to_string(&bus) {
            assert_eq!(serde_json::from_str::<AudioCardBus>(&encoded).ok(), Some(bus));
        } else {
            panic!("AudioCardBus serialization failed");
        }
    }
    // NOTE: `niridesk-sys` does not depend on `niridesk-design::validate_single_language_copy`;
    // `Bluetooth.label(true)` is `"Bluetooth 蓝牙"` and `Pci.label(true)` is `"PCIe 主板"`,
    // intentionally pairing ASCII hardware acronyms with Chinese nouns.
    assert_eq!(AudioCardBus::Bluetooth.label(true), "Bluetooth 蓝牙");
    assert_eq!(AudioCardBus::Pci.label(true), "PCIe 主板");
    assert_eq!(AudioCardBus::Other.label(true), "其他设备");
}

#[test]
fn codec_classification_matrix_handles_precedence_case_and_unicode() {
    use BluetoothCodecKind::*;
    let cases: &[CodecCase] = &[
        ("", None),
        ("   \t\n  ", None),
        ("\u{00A0}\u{3000}", None),
        ("off", None),
        ("  OFF  ", None),
        ("output:hdmi-stereo", None),
        ("output:analog-stereo+input:analog-stereo", None),
        ("pro-audio", None),
        ("foo-ldac", None),
        ("headset-head-unit", Some(HeadsetUnit)),
        ("headset-head-unit-msbc", Some(Msbc)),
        ("headset-head-unit-cvsd", Some(Cvsd)),
        ("handsfree_head_unit", Some(HeadsetUnit)),
        ("handsfree-head-unit", Some(HeadsetUnit)),
        ("HEADSET-HEAD-UNIT", Some(HeadsetUnit)),
        ("a2dp-sink-headset-head-unit", None),
        ("a2dp-sink-ldac", Some(Ldac)),
        ("  A2DP-SINK-LDAC  ", None),
        ("A2DP-SINK-LDAC", Some(Ldac)),
        ("bap-sink-ldac", None),
        ("\u{00A0}a2dp-sink-ldac\u{3000}", None),
        ("a2dp-sink-aptx-hd", Some(AptxHd)),
        ("a2dp-sink-aptx_hd", Some(AptxHd)),
        ("a2dp-sink-aptx", Some(Aptx)),
        ("a2dp-sink-aptx-ll", Some(AptxLl)),
        ("a2dp-sink-aptx_ll_duplex", None),
        ("a2dp-sink-faststream", Some(FastStream)),
        ("a2dp-sink-opus_05", Some(Opus)),
        ("a2dp-sink-aac", Some(Aac)),
        ("a2dp-sink-sbc-xq", Some(SbcXq)),
        ("a2dp-sink-sbc_xq", Some(SbcXq)),
        ("a2dp_sink", Some(Other)),
        ("a2dp-sink", Some(Other)),
        ("bap-sink-lc3", Some(Lc3)),
        ("a2dp-source-aac", None),
        ("device-ldac", None),
        ("a2dp-sink-sbc-debug", None),
    ];
    for &(name, expected) in cases {
        assert_eq!(BluetoothCodecKind::from_profile_name(name), expected, "profile {name:?}");
    }
    assert_eq!(BluetoothCodecKind::from_profile_name("bap-sink"), Some(Bap));
    // Display sanitization must not turn an unrelated raw ID into a codec.
    assert_eq!(BluetoothCodecKind::from_profile_name("a2dp-sink-l\u{200B}dac"), None);
    assert_eq!(BluetoothCodecKind::from_profile_name("a2dp-sink\u{200B}"), None);
    assert_eq!(BluetoothCodecKind::from_profile_name("\u{200B}  off  \u{202E}"), None);
    assert_eq!(BluetoothCodecKind::from_profile_name("headset-\u{2066}head-unit\u{2069}"), None);
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(BluetoothCodecKind::from_profile_name(&format!("{ch}")), None, "only U+{:04X}", ch as u32);
        assert_eq!(BluetoothCodecKind::from_profile_name(&format!(" {ch}off{ch} ")), None, "off U+{:04X}", ch as u32);
        assert_eq!(BluetoothCodecKind::from_profile_name(&format!("{ch}a2dp-sink-l{ch}dac{ch}")), None, "ldac U+{:04X}", ch as u32);
        assert_eq!(BluetoothCodecKind::from_profile_name(&format!("a2dp-sink{ch}")), None, "generic U+{:04X}", ch as u32);
    }

    let mut short_labels = HashSet::new();
    for codec in ALL_CODECS {
        let lbl = codec.short_label();
        assert!(!lbl.is_empty() && lbl.is_ascii() && short_labels.insert(lbl));
        if let Ok(encoded) = serde_json::to_string(&codec) {
            assert_eq!(serde_json::from_str::<BluetoothCodecKind>(&encoded).ok(), Some(codec));
        }
    }
    assert!(!Bap.is_a2dp_playback() && !Lc3.is_a2dp_playback() && !Msbc.is_a2dp_playback());
    assert!(Other.is_a2dp_playback());
}

#[test]
fn json_helper_parsers_handle_mixed_malformed_and_boundary_values() {
    let bool_cases: [BoolCase; 20] = [
        (Some(json!(true)), true, "bool true"),
        (Some(json!(false)), false, "bool false"),
        (Some(json!(0)), false, "num 0"),
        (Some(json!(1)), true, "num 1"),
        (Some(json!(u64::MAX)), true, "num u64 max"),
        // NOTE: Negative ints & floats fail `as_u64()` -> `false`, while missing/null -> `true`.
        (Some(json!(-1)), false, "num neg"),
        (Some(json!(1.0)), false, "num float"),
        (Some(json!("true")), true, "str true"),
        (Some(json!("  YES  ")), true, "str yes"),
        (Some(json!("available")), true, "str available"),
        (Some(json!("1")), true, "str 1"),
        (Some(json!("\u{00A0}Available\u{3000}")), true, "str nbsp"),
        (Some(json!("false")), false, "str false"),
        (Some(json!("no")), false, "str no"),
        (Some(json!("unavailable")), false, "str unavailable"),
        (Some(json!("2")), false, "str 2"),
        (Some(json!("")), false, "str empty"),
        (Some(json!("available\u{200B}")), false, "str bidi suffix"),
        (Some(Value::Null), true, "null default"),
        (None, true, "missing default"),
    ];
    for (val, expected, label) in bool_cases {
        assert_eq!(parse_bool_or_availability(val.as_ref()), expected, "bool {label}");
    }

    let u32_cases: [U32Case; 16] = [
        (Some(json!(0)), 0, "num 0"),
        (Some(json!(42)), 42, "num 42"),
        (Some(json!(u32::MAX)), u32::MAX, "num u32 max"),
        (Some(json!(u64::from(u32::MAX) + 1)), 0, "num u32 overflow"),
        (Some(json!(u64::MAX)), 0, "num u64 max"),
        (Some(json!(-1)), 0, "num neg"),
        (Some(json!(3.9)), 0, "num float"),
        (Some(json!("0")), 0, "str 0"),
        (Some(json!("6565")), 6565, "str 6565"),
        (Some(json!(" 4294967295 ")), u32::MAX, "str u32 max"),
        (Some(json!("4294967296")), 0, "str u32 overflow"),
        (Some(json!("\u{00A0}7\u{3000}")), 7, "str unicode ws"),
        (Some(json!("\u{200B}42")), 0, "str bidi prefix"),
        (Some(json!("abc")), 0, "str non-numeric"),
        (Some(json!(true)), 0, "bool"),
        (None, 0, "missing"),
    ];
    for (val, expected, label) in u32_cases {
        assert_eq!(json_u32(val.as_ref()), expected, "u32 {label}");
    }
}

#[test]
fn classify_card_bus_covers_precedence_mixer_fallback_and_blank_bus() {
    use AudioCardBus::*;
    let cases: [BusCase; 11] = [
        ("alsa_card.usb-DAC-00", "bluez5", Some(("device.bus", "usb")), &[], Bluetooth, Some("usb")),
        ("BLUEZ_CARD.AA_BB", "pipewire", None, &[], Bluetooth, None),
        ("virtual_card", "pipewire", Some(("device.api", "bluez5")), &[], Bluetooth, None),
        ("alsa_card.pci-0000_00_02.0", "alsa", Some(("device.bus", "  USB ")), &[], Usb, Some("USB")),
        ("alsa_card.usb-DAC-00", "alsa", Some(("device.bus", "   ")), &[], Usb, None),
        ("alsa_card.pci-0000_03_00.0", "alsa", Some(("device.bus", "pci")), &["output:hdmi-stereo"], HdmiDisplayPort, Some("pci")),
        ("alsa_card.pci-0000_03_00.0", "alsa", Some(("alsa.mixer_name", "GPU HDMI Audio")), &[], HdmiDisplayPort, None),
        ("alsa_card.pci-0000_00_1f.3", "alsa", Some(("alsa.mixer_name", "GPU HDMI Audio")), &["output:analog-stereo", "output:hdmi-stereo"], Pci, None),
        ("alsa_card.pci-0000_00_1f.3", "alsa", None, &["output:analog-stereo"], Pci, None),
        ("virtual_sink", "pipewire", None, &["output:hdmi-surround"], HdmiDisplayPort, None),
        ("virtual_sink", "pipewire", None, &["output:hdmi-stereo", "output:analog-stereo"], Other, None),
    ];
    for (name, driver, prop, prof_names, exp_bus, exp_raw) in cases {
        let mut map = Map::new();
        let props_opt = prop.map(|(k, v)| {
            map.insert(k.to_string(), json!(v));
            &map
        });
        let profiles: Vec<_> = prof_names.iter().map(|p| sample_profile(p)).collect();
        let (bus, raw) = classify_card_bus(name, driver, props_opt, &profiles);
        assert_eq!((bus, raw.as_deref()), (exp_bus, exp_raw), "card {name}");
    }
}

#[test]
fn parse_pactl_cards_json_covers_fallbacks_sorting_and_malformed_shapes() {
    for bad in ["", "not json", "{}", "null", "42", "\"str\"", "true"] {
        assert!(parse_pactl_cards_json(bad).is_err(), "expected err: {bad}");
    }
    let raw = json!([
        {}, {"name": 123}, {"name": "   "},
        {"index": -5, "name": "virtual_z", "driver": "  ", "properties": [], "profiles": "invalid"},
        {
            "index": 10, "name": "alsa_card.pci-0000_00_1f.3", "driver": "alsa",
            "properties": {
                "device.description": "  ", "device.product.name": "",
                "device.nick": "Onboard Nick", "device.string": "front:CARD=PCH"
            },
            "profiles": {
                "   ": {"description": "Skipped"},
                "off": {"description": "", "available": true, "priority": 0},
                "b_avail": {"available": "yes", "priority": 10},
                "a_avail": {"available": 1, "priority": 10},
                "unavail_hi": {"available": false, "priority": 900},
                "unavail_lo": {"available": "no", "priority": 5}
            },
            "active_profile": " a_avail "
        },
        {
            "index": 20, "name": "bluez_card.11_22", "driver": "bluez5",
            "properties": {"device.description": "Headset\u{202E}", "api.bluez5.address": "AA:BB:CC:1"},
            "profiles": {"a2dp-sink-ldac": {"sinks": "1", "sources": 0, "priority": "24", "available": true}},
            "active_profile": "nonexistent"
        },
        {
            "index": 5, "name": "bluez_card.00_11", "driver": "bluez5",
            "properties": {"device.bus": "bluetooth", "alsa.card_name": "Fallback Name", "api.bluez5.address": "AA:BB:CC:11"},
            "profiles": {}
        },
        {"index": 99, "name": "alsa_card.usb-DAC-00", "driver": "alsa"}
    ])
    .to_string();

    let Ok(cards) = parse_pactl_cards_json(&raw) else {
        panic!("expected valid cards JSON");
    };
    let names: Vec<&str> = cards.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["bluez_card.00_11", "bluez_card.11_22", "alsa_card.usb-DAC-00", "alsa_card.pci-0000_00_1f.3", "virtual_z"]
    );
    assert!(cards[0].is_bluetooth() && cards[0].active_profile_info().is_none());
    assert_eq!(cards[0].description, "Fallback Name");
    assert_eq!(cards[0].bluetooth_address.as_deref(), Some("AA:BB:CC:11"));

    // NOTE: `parse_pactl_cards_json` preserves raw UTF-8 strings; UI callers sanitize Bidi/controls.
    assert_eq!(cards[1].bluetooth_address, None);
    assert!(cards[1].description.contains('\u{202E}') && cards[1].active_profile_info().is_none());
    assert_eq!(cards[1].profiles[0].bluetooth_codec, Some(BluetoothCodecKind::Ldac));

    let pci = &cards[3];
    // Blank/whitespace `device.description` and `device.product.name` are skipped for `device.nick`.
    assert!(!pci.is_bluetooth() && pci.description == "Onboard Nick");
    // Non-BT `device.string` values such as `front:CARD=PCH` must not populate `bluetooth_address`.
    assert_eq!(pci.bluetooth_address, None);
    let p_names: Vec<&str> = pci.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(p_names, vec!["a_avail", "b_avail", "off", "unavail_hi", "unavail_lo"]);
    assert_eq!(pci.active_profile_info().map(|p| p.name.as_str()), Some("a_avail"));
    assert_eq!(pci.profiles[2].description, "off");

    assert_eq!(cards[4].index, 0);
    assert_eq!((cards[4].driver.as_str(), cards[4].description.as_str()), ("pipewire", "virtual_z"));
    assert!(cards[4].profiles.is_empty());

    // Description fallback chain skips blank/whitespace/null/non-string keys in priority order.
    let desc_raw = json!([
        {"name": "c_prod", "properties": {"device.description": " \t\u{00A0} ", "device.product.name": "Prod Name", "device.nick": "Nick"}},
        {"name": "c_nick", "properties": {"device.description": null, "device.product.name": 42, "device.nick": "Nick Name", "alsa.card_name": "Alsa"}},
        {"name": "c_alsa", "properties": {"device.description": "", "device.product.name": "  ", "device.nick": "\u{3000}", "alsa.card_name": "Alsa Card"}},
        {"name": "c_name", "properties": {"device.description": " ", "device.product.name": "", "device.nick": "\n", "alsa.card_name": "\t"}},
        {"name": "alsa_card.usb-DAC-01", "driver": "alsa", "properties": {"device.bus": "usb", "api.bluez5.address": "AA:BB:CC:DD:EE:FF", "device.string": "front:CARD=USB"}},
        {"name": "bluez_card.22_33", "driver": "bluez5", "properties": {"device.string": "22:33:44:55:66:77"}}
    ])
    .to_string();
    let Ok(fb_cards) = parse_pactl_cards_json(&desc_raw) else {
        panic!("expected valid fallback JSON");
    };
    let by_name = |n: &str| fb_cards.iter().find(|c| c.name == n);
    assert_eq!(by_name("c_prod").map(|c| c.description.as_str()), Some("Prod Name"));
    assert_eq!(by_name("c_nick").map(|c| c.description.as_str()), Some("Nick Name"));
    assert_eq!(by_name("c_alsa").map(|c| c.description.as_str()), Some("Alsa Card"));
    assert_eq!(by_name("c_name").map(|c| c.description.as_str()), Some("c_name"));
    assert_eq!(by_name("alsa_card.usb-DAC-01").and_then(|c| c.bluetooth_address.as_deref()), None);
    assert_eq!(by_name("bluez_card.22_33").and_then(|c| c.bluetooth_address.as_deref()), Some("22:33:44:55:66:77"));

    let default_probe = AudioCardsProbe::default();
    assert!(!default_probe.pactl_available && !default_probe.pipewire_online);
    assert!(default_probe.cards.is_empty() && default_probe.error.is_none());
}

#[test]
fn validate_pactl_identifier_matrix_rejects_bidi_controls_unicode_ws_and_flags() {
    let (max_ok, too_long) = ("a".repeat(256), "a".repeat(257));
    assert_eq!(validate_card_name(&max_ok).ok(), Some(max_ok.as_str()));
    assert_eq!(validate_profile_name(&max_ok).ok(), Some(max_ok.as_str()));
    assert!(validate_card_name(&too_long).is_err() && validate_profile_name(&too_long).is_err());
    assert!(validate_card_name("a_b.c:d+e-f09AZ").is_ok());
    assert!(validate_profile_name("output:analog-stereo+input:analog-stereo").is_ok());
    for ok in ["a", "Z", "0", "_", ":", "+", "a.b", "a..b"] {
        assert!(validate_card_name(ok).is_ok(), "ok: {ok:?}");
    }
    // Reject `.` and `..` traversal tokens as well as leading `'-'` CLI flag injection.
    for dot in [".", ".."] {
        let c_err = validate_card_name(dot).err().map(|e| e.to_string());
        let p_err = validate_profile_name(dot).err().map(|e| e.to_string());
        assert!(c_err.as_deref().is_some_and(|s| s.contains("card name")), "card {dot:?}");
        assert!(p_err.as_deref().is_some_and(|s| s.contains("profile name")), "prof {dot:?}");
        assert!(build_set_card_profile_args(dot, "a2dp-sink-ldac").is_err());
        assert!(build_set_card_profile_args("valid_card", dot).is_err());
    }
    for bad_flag in ["-", "--", "-flag", "---a"] {
        let err = validate_card_name(bad_flag).err().map(|e| e.to_string());
        assert!(err.as_deref().is_some_and(|s| s.contains("card name")));
    }

    for ch in ALL_17_BIDI_CHARS
        .into_iter()
        .chain(canonical_65_controls())
        .chain(NON_CONTROL_UNICODE_WHITESPACE)
    {
        for sample in [ch.to_string(), format!("{ch}card"), format!("ca{ch}rd"), format!("card{ch}")] {
            assert!(
                validate_pactl_identifier(&sample, "card name").is_err(),
                "allowed U+{:04X}",
                ch as u32
            );
        }
    }
    for bad in [
        "", " ", "card space", "card/slash", "card\\bslash", "card;cmd", "card&bg", "card|pipe",
        "card$var", "card`tick`", "card(sub)", "card<in", "card>out", "card*glob", "card?q",
        "card'sq", "card\"dq", "card=eq", "é", "蓝牙",
    ] {
        assert!(validate_card_name(bad).is_err(), "accepted {bad:?}");
    }

    assert_eq!(
        build_set_card_profile_args("bluez_card.AA_BB", "a2dp-sink-ldac").ok(),
        Some(["set-card-profile".into(), "bluez_card.AA_BB".into(), "a2dp-sink-ldac".into()])
    );
    let card_err = build_set_card_profile_args("-bad", "bad/prof").err().map(|e| e.to_string());
    let prof_err = build_set_card_profile_args("valid_card", "bad/prof").err().map(|e| e.to_string());
    assert!(card_err.as_deref().is_some_and(|s| s.contains("card name")));
    assert!(prof_err.as_deref().is_some_and(|s| s.contains("profile name")));
}

#[test]
fn command_exists_in_path_enforces_safety_precedence_and_symlinks() {
    let tmp = TempDir::new("niridesk-cards-path-test");
    let dir1 = tmp.path().join("first 'αβ' 目录");
    let dir2 = tmp.path().join("second");
    assert!(fs::create_dir_all(dir1.join("mock-audio-bin")).is_ok());
    assert!(fs::create_dir_all(&dir2).is_ok());

    let joined = OsString::from(format!(":relative/dir:{}:{}", dir1.display(), dir2.display()));
    for bad in ["", ".", "..", "a/b", "/bin/sh", "foo\0bar", "foo\0"] {
        assert_eq!(command_exists_in_path(bad, Some(&joined)), None);
    }
    assert_eq!(command_exists_in_path("mock-audio-bin", None), None);
    assert_eq!(command_exists_in_path("mock-audio-bin", Some(&OsString::from(""))), None);
    // Executable directory with matching name must never match `is_file()`.
    assert_eq!(command_exists_in_path("mock-audio-bin", Some(&joined)), None);

    // Non-executable file in dir1 must not shadow executable file in dir2.
    let (bin1, bin2) = (dir1.join("tool"), dir2.join("tool"));
    assert!(fs::write(&bin1, b"#!/bin/sh\n").is_ok());
    assert!(fs::set_permissions(&bin1, fs::Permissions::from_mode(0o644)).is_ok());
    assert!(fs::write(&bin2, b"#!/bin/sh\n").is_ok());
    assert!(fs::set_permissions(&bin2, fs::Permissions::from_mode(0o100)).is_ok());
    assert_eq!(command_exists_in_path("tool", Some(&joined)), Some(bin2.clone()));

    for mode in [0o100, 0o010, 0o001, 0o755] {
        assert!(fs::set_permissions(&bin1, fs::Permissions::from_mode(mode)).is_ok());
        assert_eq!(command_exists_in_path("tool", Some(&joined)), Some(bin1.clone()), "mode {mode:o}");
    }

    let (good_link, bad_link) = (dir1.join("sym-good"), dir1.join("sym-bad"));
    assert!(symlink(&bin2, &good_link).is_ok());
    assert!(symlink(tmp.path().join("missing-target"), &bad_link).is_ok());
    assert_eq!(command_exists_in_path("sym-good", Some(&joined)), Some(good_link));
    assert_eq!(command_exists_in_path("sym-bad", Some(&joined)), None);
    assert_eq!(command_exists_in_path("tool", Some(&OsString::from("."))), None);
}

#[test]
fn parse_pactl_cards_json_bt_address_fallback_skips_blank_and_invalid_primary() {
    let raw = json!([
        {"name": "bluez_card.empty", "driver": "bluez5", "properties": {"api.bluez5.address": "", "device.string": "11:22:33:44:55:66"}},
        {"name": "bluez_card.ws", "driver": "bluez5", "properties": {"api.bluez5.address": " \t\n ", "device.string": "  22:33:44:55:66:77  "}},
        {"name": "bluez_card.null", "driver": "bluez5", "properties": {"api.bluez5.address": null, "device.string": "33:44:55:66:77:88"}},
        {"name": "bluez_card.num", "driver": "bluez5", "properties": {"api.bluez5.address": 42, "device.string": "44:55:66:77:88:99"}},
        {"name": "bluez_card.short", "driver": "bluez5", "properties": {"api.bluez5.address": "AA:BB:CC:1", "device.string": "55:66:77:88:99:AA"}},
        {"name": "bluez_card.nocolon", "driver": "bluez5", "properties": {"api.bluez5.address": "AABBCCDDEEFF", "device.string": "66:77:88:99:AA:BB"}},
        {"name": "alsa_card.bt_bus", "driver": "alsa", "properties": {"device.bus": "bluetooth", "api.bluez5.address": "   ", "device.string": "77:88:99:AA:BB:CC"}},
        {"name": "bluez_card.primary", "driver": "bluez5", "properties": {"api.bluez5.address": " AA:BB:CC:DD:EE:FF ", "device.string": "00:11:22:33:44:55"}},
        {"name": "alsa_card.pci_bt_prop", "driver": "alsa", "properties": {"device.bus": "pci", "api.bluez5.address": " ", "device.string": "front:CARD=PCH"}}
    ])
    .to_string();
    let Ok(cards) = parse_pactl_cards_json(&raw) else {
        panic!("expected valid BT fallback cards JSON");
    };
    let addr = |name: &str| {
        cards
            .iter()
            .find(|c| c.name == name)
            .and_then(|c| c.bluetooth_address.as_deref())
    };
    assert_eq!(addr("bluez_card.empty"), Some("11:22:33:44:55:66"));
    assert_eq!(addr("bluez_card.ws"), Some("22:33:44:55:66:77"));
    assert_eq!(addr("bluez_card.null"), Some("33:44:55:66:77:88"));
    assert_eq!(addr("bluez_card.num"), Some("44:55:66:77:88:99"));
    assert_eq!(addr("bluez_card.short"), Some("55:66:77:88:99:AA"));
    assert_eq!(addr("bluez_card.nocolon"), Some("66:77:88:99:AA:BB"));
    assert_eq!(addr("alsa_card.bt_bus"), Some("77:88:99:AA:BB:CC"));
    assert_eq!(addr("bluez_card.primary"), Some("AA:BB:CC:DD:EE:FF"));
    assert_eq!(addr("alsa_card.pci_bt_prop"), None);
}
