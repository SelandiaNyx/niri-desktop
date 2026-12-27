//! Pure-Rust unit tests for `audio/pulse_client/` string safety, C-string helpers, and card bus
//! classification (zero daemon, zero env mutation, zero hardcoded host paths).

use std::ffi::CStr;
use std::ptr;

use super::queries::{classify_card_bus, resolve_card_meta};
use super::sanitize::{MAX_AUDIO_DESC_CHARS, MAX_AUDIO_META_CHARS, sanitize_audio_text};
use super::session::{
    PulseSession, cstr_opt, cstr_to_string, cstring_checked, on_success, proplist_get,
};
use crate::audio::AudioError;
use crate::audio_profiles::AudioCardBus;

/// Canonical 17 Unicode Bidi/override/isolate/zero-width/BOM format characters stripped by
/// `sanitize_audio_text`.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn sanitize_length_constants_are_positive_and_ordered() {
    const {
        assert!(MAX_AUDIO_META_CHARS > 0);
        assert!(MAX_AUDIO_DESC_CHARS >= MAX_AUDIO_META_CHARS);
    }
}

#[test]
fn pulse_session_implements_send() {
    fn assert_send<T: Send>() {}
    assert_send::<PulseSession>();
}

#[test]
fn cstring_checked_accepts_valid_strings_and_rejects_interior_nul() {
    assert_eq!(
        cstring_checked("alsa_output.pci", "sink_name")
            .expect("valid ascii")
            .to_str()
            .expect("valid utf8"),
        "alsa_output.pci"
    );
    assert_eq!(
        cstring_checked("", "sink_name")
            .expect("empty string")
            .to_bytes(),
        b""
    );
    assert_eq!(
        cstring_checked("耳机 DAC (USB-C)", "app_name")
            .expect("valid utf8")
            .to_str()
            .expect("round-trip utf8"),
        "耳机 DAC (USB-C)"
    );
    for bad in ["\0leading", "bad\0sink", "trailing\0", "\0"] {
        let err = cstring_checked(bad, "sink_name").expect_err("interior NUL must fail");
        match err {
            AudioError::CommandFailed(msg) => {
                assert!(msg.contains("sink_name"), "missing label in: {msg}");
                assert!(
                    msg.contains("interior NUL byte"),
                    "unexpected error text: {msg}"
                );
            }
            other => panic!("expected CommandFailed, got {other:?}"),
        }
    }
}

#[test]
fn cstring_checked_preserves_caller_label_in_error() {
    for label in ["source_name", "app_name", "profile", ""] {
        let err = cstring_checked("a\0b", label).expect_err("must reject NUL");
        assert!(matches!(
            err,
            AudioError::CommandFailed(ref msg) if msg == &format!("{label} contains interior NUL byte")
        ));
    }
}

#[test]
fn cstr_to_string_handles_null_empty_utf8_and_lossy_bytes() {
    // SAFETY: Null pointer is explicitly handled by `cstr_to_string`.
    assert_eq!(unsafe { cstr_to_string(ptr::null()) }, "");

    let empty = c"";
    // SAFETY: `empty` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_to_string(empty.as_ptr()) }, "");

    let ascii = c"PipeWire";
    // SAFETY: `ascii` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_to_string(ascii.as_ptr()) }, "PipeWire");

    let utf8 = c"猫猫耳机 🎧";
    // SAFETY: `utf8` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_to_string(utf8.as_ptr()) }, "猫猫耳机 🎧");

    let invalid = c"hi\xff\xfe!";
    // SAFETY: `invalid` is a valid NUL-terminated C string containing non-UTF-8 bytes.
    assert_eq!(
        unsafe { cstr_to_string(invalid.as_ptr()) },
        "hi\u{FFFD}\u{FFFD}!"
    );
}

#[test]
fn cstr_opt_handles_null_empty_whitespace_utf8_and_lossy_bytes() {
    // SAFETY: Null pointer is explicitly handled by `cstr_opt`.
    assert_eq!(unsafe { cstr_opt(ptr::null()) }, None);

    let empty = c"";
    // SAFETY: `empty` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_opt(empty.as_ptr()) }, None);

    // `cstr_opt` preserves raw non-empty identifiers without trimming.
    let space = c" ";
    // SAFETY: `space` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_opt(space.as_ptr()) }.as_deref(), Some(" "));

    let ident = c"bluez_card.AA_BB_CC";
    // SAFETY: `ident` is a static valid NUL-terminated C string.
    assert_eq!(
        unsafe { cstr_opt(ident.as_ptr()) }.as_deref(),
        Some("bluez_card.AA_BB_CC")
    );

    let invalid = c"\xffok";
    // SAFETY: `invalid` is a valid NUL-terminated C string containing non-UTF-8 bytes.
    assert_eq!(
        unsafe { cstr_opt(invalid.as_ptr()) }.as_deref(),
        Some("\u{FFFD}ok")
    );
}

#[test]
fn proplist_get_returns_none_for_null_proplist() {
    // SAFETY: Null `PaProplist` returns `None` immediately without dereferencing.
    assert_eq!(unsafe { proplist_get(ptr::null(), c"device.icon_name") }, None);
}

#[test]
fn on_success_null_userdata_is_safe_noop() {
    on_success(ptr::null_mut(), 0, ptr::null_mut());
    on_success(ptr::null_mut(), 1, ptr::null_mut());
}

#[test]
fn classify_card_bus_handles_bluetooth_usb_hdmi_pci_and_other() {
    assert_eq!(
        classify_card_bus("bluez_card.AA_BB", "", "Headset"),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "bluetooth", "Audio"),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("alsa_card.usb-dac", "usb", "DAC"),
        AudioCardBus::Usb
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-0", "pci", "GA104 High Definition HDMI Audio"),
        AudioCardBus::HdmiDisplayPort
    );
    assert_eq!(
        classify_card_bus("alsa_card.pci-1", "pci", "Built-in Audio"),
        AudioCardBus::Pci
    );
    assert_eq!(
        classify_card_bus("virtual_card", "platform", "Dummy"),
        AudioCardBus::Other
    );
}

#[test]
fn classify_card_bus_enforces_precedence_and_case_rules() {
    // Bluetooth prefix or bus property wins over USB, PCI, and HDMI/DisplayPort description.
    assert_eq!(
        classify_card_bus("bluez_card.AA_BB", "usb", "HDMI DisplayPort Audio"),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("bluez_card.", "", ""),
        AudioCardBus::Bluetooth
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "BlUeToOtH", "HDMI"),
        AudioCardBus::Bluetooth
    );

    // USB bus property wins over HDMI/DisplayPort description (e.g. USB-C capture dongle).
    assert_eq!(
        classify_card_bus("alsa_card.dongle", "USB", "USB HDMI DisplayPort Audio"),
        AudioCardBus::Usb
    );

    // Description HDMI/DisplayPort match is ASCII case-insensitive and beats PCI/empty/unknown.
    assert_eq!(
        classify_card_bus("alsa_card.x", "PCI", "声卡 HdMi 输出"),
        AudioCardBus::HdmiDisplayPort
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "", "dIsPlAyPoRt Sink"),
        AudioCardBus::HdmiDisplayPort
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "platform", "Monitor DisplayPort"),
        AudioCardBus::HdmiDisplayPort
    );

    // PCI fallback is ASCII case-insensitive.
    assert_eq!(
        classify_card_bus("alsa_card.x", "PcI", "Analog Stereo"),
        AudioCardBus::Pci
    );

    // `bluez_card.` prefix check is exact/case-sensitive; padded bus values are not trimmed.
    assert_eq!(
        classify_card_bus("BLUEZ_CARD.AA_BB", "", "Headset"),
        AudioCardBus::Other
    );
    assert_eq!(
        classify_card_bus("prefix_bluez_card.AA_BB", "", "Headset"),
        AudioCardBus::Other
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", " usb ", "DAC"),
        AudioCardBus::Other
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", " pci ", "Analog"),
        AudioCardBus::Other
    );
    assert_eq!(
        classify_card_bus("alsa_card.x", "", "Display Port DP Audio"),
        AudioCardBus::Other
    );
    assert_eq!(classify_card_bus("", "", ""), AudioCardBus::Other);
}

#[test]
fn sanitize_audio_text_strips_all_17_bidi_chars_controls_and_bounds_length() {
    let all_bidi_str: String = ALL_17_BIDI.iter().collect();
    let dirty = format!("  {all_bidi_str}Head\t\n\u{202E}sets\x07\x1B\r   (USB)  ");
    assert_eq!(
        sanitize_audio_text(&dirty, MAX_AUDIO_DESC_CHARS).as_deref(),
        Some("Head sets (USB)")
    );
    assert_eq!(sanitize_audio_text(&all_bidi_str, 64), None);
    assert_eq!(sanitize_audio_text("  \t\x07\n ", 64), None);
    assert_eq!(sanitize_audio_text("abc", 0), None);
    assert_eq!(sanitize_audio_text("ab cd", 3).as_deref(), Some("ab"));
    assert_eq!(
        sanitize_audio_text(&"🎵".repeat(20), 5).as_deref(),
        Some("🎵🎵🎵🎵🎵")
    );

    for ch in ALL_17_BIDI {
        let wrapped = format!("x{ch}y");
        assert_eq!(
            sanitize_audio_text(&wrapped, 8).as_deref(),
            Some("xy"),
            "failed to strip {ch:?}"
        );
        assert_eq!(
            sanitize_audio_text(&ch.to_string(), 8),
            None,
            "standalone {ch:?} should yield None"
        );
    }
}

#[test]
fn sanitize_audio_text_exhaustively_handles_all_c0_del_and_c1_controls() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_audio_text(&wrapped, 16).as_deref(),
            Some(expected),
            "control {ch:?}"
        );
        assert_eq!(
            sanitize_audio_text(&ch.to_string(), 16),
            None,
            "standalone control {ch:?}"
        );
    }
    assert_eq!(count, 65);
}

#[test]
fn sanitize_audio_text_collapses_unicode_whitespace_and_keeps_visible_unicode() {
    let raw = "\u{2003}\u{2028}猫猫\u{00A0}\t\r\n\u{000B}\u{000C}\u{0085}DAC\u{2029}\u{3000}🎧\u{200B}é\u{0301}  ";
    assert_eq!(
        sanitize_audio_text(raw, MAX_AUDIO_DESC_CHARS).as_deref(),
        Some("猫猫 DAC 🎧é\u{0301}")
    );
    assert_eq!(sanitize_audio_text("", 16), None);
    assert_eq!(sanitize_audio_text("\u{00A0}\u{2003}\u{2028}\u{2029}\u{3000}", 16), None);
}

#[test]
fn sanitize_audio_text_truncation_edge_cases_and_max_bounds() {
    assert_eq!(sanitize_audio_text("", 0), None);
    assert_eq!(sanitize_audio_text("   ", 0), None);
    assert_eq!(sanitize_audio_text("a", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_audio_text(" a ", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_audio_text("\u{200B}\x07a", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_audio_text("ab", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_audio_text("🦀a", 1).as_deref(), Some("🦀"));
    assert_eq!(sanitize_audio_text(" \u{202E}\x07 ", 1), None);

    // Collapsing runs of spaces only consumes one slot, and trailing space after cut is popped.
    assert_eq!(sanitize_audio_text("a          b", 3).as_deref(), Some("a b"));
    assert_eq!(sanitize_audio_text("ab\u{200B} c", 3).as_deref(), Some("ab"));
    assert_eq!(sanitize_audio_text("a b\x07c", 3).as_deref(), Some("a b"));
    assert_eq!(sanitize_audio_text("a \x07 b", 3).as_deref(), Some("a b"));
    assert_eq!(sanitize_audio_text("ab \x07", 2).as_deref(), Some("ab"));
    assert_eq!(sanitize_audio_text("你好世界测试", 4).as_deref(), Some("你好世界"));

    // Exact boundary and +1 overflow for both canonical audio ceilings (no ellipsis appended).
    let meta_exact = "m".repeat(MAX_AUDIO_META_CHARS);
    let meta_over = "m".repeat(MAX_AUDIO_META_CHARS + 5);
    assert_eq!(
        sanitize_audio_text(&meta_exact, MAX_AUDIO_META_CHARS).as_deref(),
        Some(meta_exact.as_str())
    );
    let meta_trunc = sanitize_audio_text(&meta_over, MAX_AUDIO_META_CHARS).expect("non-empty");
    assert_eq!(meta_trunc.chars().count(), MAX_AUDIO_META_CHARS);
    assert!(!meta_trunc.contains('…'));

    let desc_exact = "声".repeat(MAX_AUDIO_DESC_CHARS);
    let desc_over = "声".repeat(MAX_AUDIO_DESC_CHARS + 10);
    assert_eq!(
        sanitize_audio_text(&desc_exact, MAX_AUDIO_DESC_CHARS).as_deref(),
        Some(desc_exact.as_str())
    );
    let desc_trunc = sanitize_audio_text(&desc_over, MAX_AUDIO_DESC_CHARS).expect("non-empty");
    assert_eq!(desc_trunc.chars().count(), MAX_AUDIO_DESC_CHARS);
    assert!(!desc_trunc.contains('…'));
}

#[test]
fn resolve_card_meta_aligns_description_fallback_and_bt_address_gating() {
    fn lookup<'a>(pairs: &'a [(&'a CStr, &'a str)]) -> impl FnMut(&CStr) -> Option<String> + 'a {
        move |key: &CStr| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_string())
    }

    // Description skips blank/bidi-only values in priority order down to `alsa.card_name` and `name`.
    let (desc, bus, bt) = resolve_card_meta(
        "alsa_card.pci-0",
        "pci",
        lookup(&[
            (c"device.description", "  \t "),
            (c"device.product.name", "\u{200B}\x07"),
            (c"device.nick", "  Nick\u{202E} Pro  "),
            (c"alsa.card_name", "Alsa Name"),
            (c"api.bluez5.address", "AA:BB:CC:DD:EE:FF"),
            (c"device.string", "front:CARD=PCH"),
        ]),
    );
    assert_eq!((desc.as_str(), bus, bt), ("Nick Pro", AudioCardBus::Pci, None));

    // `alsa.card_name` fallback participates in bus classification (e.g. HDMI/DisplayPort).
    let (desc, bus, bt) = resolve_card_meta(
        "alsa_card.pci-1",
        "pci",
        lookup(&[
            (c"device.description", ""),
            (c"alsa.card_name", "GPU DisplayPort Audio"),
            (c"api.bluez5.address", "AA:BB:CC:DD:EE:FF"),
        ]),
    );
    assert_eq!(
        (desc.as_str(), bus, bt),
        ("GPU DisplayPort Audio", AudioCardBus::HdmiDisplayPort, None)
    );

    // All description properties blank/missing falls back to sanitized card name.
    let (desc, bus, bt) = resolve_card_meta(
        "  card\u{200B}_fallback  ",
        "usb",
        lookup(&[
            (c"device.description", ""),
            (c"device.product.name", " "),
            (c"device.nick", "\u{202E}"),
            (c"alsa.card_name", "\x07"),
        ]),
    );
    assert_eq!((desc.as_str(), bus, bt), ("card_fallback", AudioCardBus::Usb, None));

    // Non-`bluez_card.` name still resolves BT address when `bus == Bluetooth`.
    let (_, bus, bt) = resolve_card_meta(
        "alsa_card.bt-sco",
        "BlUeToOtH",
        lookup(&[
            (c"api.bluez5.address", "  AA:BB:CC:11:22:33\u{200B} "),
            (c"device.string", "00:11:22:33:44:55"),
        ]),
    );
    assert_eq!((bus, bt.as_deref()), (AudioCardBus::Bluetooth, Some("AA:BB:CC:11:22:33")));

    // Blank/bidi-only `api.bluez5.address` must NOT shadow `device.string` on BT cards.
    for blank in ["", "   \t ", "\u{200B}\x07"] {
        let (_, bus, bt) = resolve_card_meta(
            "alsa_card.bt-fallback",
            "bluetooth",
            lookup(&[
                (c"api.bluez5.address", blank),
                (c"device.string", "  11:22:33:44:55:66  "),
            ]),
        );
        assert_eq!(
            (bus, bt.as_deref()),
            (AudioCardBus::Bluetooth, Some("11:22:33:44:55:66")),
            "blank={blank:?}"
        );
    }

    // Both address keys absent/blank yields None even for Bluetooth cards.
    let (_, bus, bt) = resolve_card_meta(
        "bluez_card.AA_BB",
        "",
        lookup(&[(c"api.bluez5.address", " "), (c"device.string", "\u{200B}")]),
    );
    assert_eq!((bus, bt), (AudioCardBus::Bluetooth, None));

    // `device.description` takes precedence over all fallback keys, and non-BT bus gates BT addr.
    let (desc, bus, bt) = resolve_card_meta(
        "alsa_card.usb-0",
        "usb",
        lookup(&[
            (c"device.description", "  Studio\u{200B} DAC\x07  "),
            (c"device.product.name", "Ignored Product"),
            (c"device.nick", "Ignored Nick"),
            (c"alsa.card_name", "Ignored Alsa"),
            (c"api.bluez5.address", "AA:BB:CC:DD:EE:FF"),
        ]),
    );
    assert_eq!((desc.as_str(), bus, bt), ("Studio DAC", AudioCardBus::Usb, None));

    // Completely blank/bidi-only card name and properties yields empty description without panic.
    let (desc, bus, bt) = resolve_card_meta("\u{202E}\x07  ", "", lookup(&[]));
    assert_eq!((desc.as_str(), bus, bt), ("", AudioCardBus::Other, None));
}

#[test]
fn cstring_checked_and_cstr_helpers_preserve_bidi_and_long_utf8() {
    let bidi = "sink\u{202E}_\u{200B}name";
    let cs = cstring_checked(bidi, "sink_name").expect("no interior NUL");
    assert_eq!(cs.to_str().expect("valid utf8"), bidi);

    let long = "音".repeat(512);
    let cs_long = cstring_checked(&long, "app_name").expect("long valid utf8");
    assert_eq!(cs_long.to_str().expect("valid utf8"), long);

    let raw = c"dac\u{202E}\u{200B}🎧";
    // SAFETY: `raw` is a static valid NUL-terminated C string.
    assert_eq!(unsafe { cstr_to_string(raw.as_ptr()) }, "dac\u{202E}\u{200B}🎧");
    // SAFETY: `raw` is a static valid NUL-terminated C string.
    assert_eq!(
        unsafe { cstr_opt(raw.as_ptr()) }.as_deref(),
        Some("dac\u{202E}\u{200B}🎧")
    );
}

#[test]
fn sanitize_audio_text_handles_bidi_between_spaces_and_leading_controls() {
    // Bidi/control chars sitting between whitespace must not create double spaces.
    assert_eq!(
        sanitize_audio_text("\x07\u{202E}  a \u{200B} \x1B b  \u{FEFF}\x00", 32).as_deref(),
        Some("a b")
    );
    // Combining marks and supplementary-plane emoji survive intact within char ceiling.
    assert_eq!(
        sanitize_audio_text("e\u{0301} \u{2066}🎹\u{2069} x", 16).as_deref(),
        Some("e\u{0301} 🎹 x")
    );
    assert_eq!(
        sanitize_audio_text("   \u{200E}\u{200F}\u{061C}\u{2060}   ", 16),
        None
    );
}
