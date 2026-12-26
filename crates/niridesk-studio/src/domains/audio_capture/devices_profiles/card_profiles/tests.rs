//! Unit tests for `card_profiles`: display sanitization (canonical 17 Bidi/invisible format
//! chars, C0/C1 controls, Unicode whitespace collapsing before control filtering, scalar-bounded
//! `'…'` truncation, raw backend name preservation), card count badge formatting, profile label
//! localization and single-language copy purity, toast error formatting, topology signature
//! extraction, and monotonic generation / wraparound helpers.
//!
//! - **Owns**: Pure offline regression tests for `card_profiles/labels_sanitize.rs`.
//! - **Does NOT own**: Parent single-language badge/profile label tests (`devices_profiles/tests.rs`)
//!   or GTK widget realization tests (`card_row.rs`).

use std::cell::Cell;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, AudioSnapshot,
    BluetoothCodecKind, PipeWireClockSettings, SinkInfo, SourceInfo,
};

use super::labels_sanitize::{
    BT_ADDR_MAX_CHARS, CARD_DESC_MAX_CHARS, PROFILE_LABEL_MAX_CHARS, TOAST_ERROR_MAX_CHARS,
    advance_generation, format_card_count_badge, format_card_subtitle,
    format_profile_dropdown_label, format_switch_error_toast, is_current_generation,
    localize_card_profile_label, sanitize_card_title, sanitize_display_text, topology_signature,
};
use crate::domains::BadgeKind;

type ProfileLabelResult = (String, bool);
type BadgeResult = (BadgeKind, String);
type GenCounter = Cell<u64>;

/// Canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_profile(
    name: &str,
    description: &str,
    bluetooth_codec: Option<BluetoothCodecKind>,
    active: bool,
) -> AudioCardProfileInfo {
    AudioCardProfileInfo {
        name: name.to_string(),
        description: description.to_string(),
        sinks: 1,
        sources: 0,
        priority: 100,
        available: true,
        active,
        bluetooth_codec,
    }
}

fn make_card(
    name: &str,
    description: &str,
    bus: AudioCardBus,
    active_profile: Option<&str>,
    bluetooth_address: Option<&str>,
    profiles: Vec<AudioCardProfileInfo>,
) -> AudioCardInfo {
    AudioCardInfo {
        index: 7,
        name: name.to_string(),
        description: description.to_string(),
        driver: "alsa".to_string(),
        bus,
        bus_raw: None,
        icon_name: None,
        active_profile: active_profile.map(str::to_string),
        bluetooth_address: bluetooth_address.map(str::to_string),
        profiles,
    }
}

fn make_sink(index: u32, name: &str) -> SinkInfo {
    SinkInfo {
        index,
        name: name.to_string(),
        description: format!("Sink {index}"),
        volume_percent: 65,
        muted: false,
        is_default: index == 1,
        icon_name: None,
        active_port: None,
        state: "RUNNING".to_string(),
    }
}

fn make_source(index: u32, name: &str, is_monitor: bool) -> SourceInfo {
    SourceInfo {
        index,
        name: name.to_string(),
        description: format!("Source {index}"),
        volume_percent: 80,
        muted: false,
        is_default: !is_monitor,
        is_monitor,
        icon_name: None,
    }
}

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "copy purity violation for {loc:?}: {text:?}"
    );
}

#[test]
fn display_sanitization_strips_all_17_bidi_c0_c1_and_collapses_unicode_whitespace() {
    const {
        assert!(CARD_DESC_MAX_CHARS > 0);
        assert!(BT_ADDR_MAX_CHARS > 0);
        assert!(PROFILE_LABEL_MAX_CHARS >= CARD_DESC_MAX_CHARS);
        assert!(TOAST_ERROR_MAX_CHARS >= PROFILE_LABEL_MAX_CHARS);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
    }

    assert_eq!(sanitize_display_text("", 32), "");
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Every canonical Bidi/invisible format char must be stripped individually without adding spaces.
    for ch in ALL_17_BIDI_CHARS {
        let input = format!("A{ch}B");
        assert_eq!(
            sanitize_display_text(&input, 32),
            "AB",
            "invisible char {ch:?} was not stripped"
        );
    }

    // Combined 17 Bidi chars plus C0/DEL/C1 controls (excluding \r/\n/\t/\u{0085} whitespace).
    let mut hostile = String::from("  \u{202E}USB\r\n\t\u{000B}\u{000C}\u{0085}");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    for code in 0x00_u32..=0x1F {
        if !matches!(code, 0x09..=0x0D)
            && let Some(c) = char::from_u32(code)
        {
            hostile.push(c);
        }
    }
    hostile.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        if code != 0x85
            && let Some(c) = char::from_u32(code)
        {
            hostile.push(c);
        }
    }
    hostile.push_str("DAC\u{00A0}\u{2003}\u{3000}Pro  ");
    assert_eq!(sanitize_display_text(&hostile, 64), "USB DAC Pro");

    // ALL Unicode whitespace (incl. \r, \n, \t, VT \u{000B}, FF \u{000C}, NEL \u{0085}, and
    // non-control spaces) collapses to single ASCII spaces BEFORE is_control() so tokens never fuse.
    assert_eq!(
        sanitize_display_text("a\rb\nc\td\u{00A0}e\u{2003}f\u{3000}g", 64),
        "a b c d e f g"
    );
    assert_eq!(
        sanitize_display_text("d\u{000B}e\u{000C}f\u{0085}g", 64),
        "d e f g"
    );

    // Controls/Bidi/whitespace-only inputs collapse strictly to empty.
    let mut only_invisible = String::from(" \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}\x00\x07\x1b\x7f\u{009B}");
    for ch in ALL_17_BIDI_CHARS {
        only_invisible.push(ch);
    }
    assert_eq!(sanitize_display_text(&only_invisible, 64), "");
}

#[test]
fn display_sanitization_truncation_handles_scalar_and_space_before_ellipsis_boundaries() {
    const {
        assert!(TOAST_ERROR_MAX_CHARS == 200);
        assert!(BT_ADDR_MAX_CHARS == 64);
    }

    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text(" a b", 1), "…");
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("ab", 2), "ab");
    assert_eq!(sanitize_display_text("abc", 2), "a…");
    assert_eq!(sanitize_display_text("a bc", 3), "a…");
    assert_eq!(sanitize_display_text("ab c", 3), "ab…");
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");

    // Multi-byte CJK and 4-byte emoji truncate cleanly on Unicode scalar boundaries.
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("🎵🎶🎧🎤", 3), "🎵🎶…");
    assert_eq!(sanitize_display_text("🎵🎶 🎧", 3), "🎵🎶…");

    // Collapsing multiple whitespace chars right before the truncation cut never emits " …".
    let spaced = "word \r\n\t\u{00A0}  next \n tail";
    let capped = sanitize_display_text(spaced, 6);
    assert_eq!(capped, "word…");
    assert!(!capped.ends_with(" …"));

    // Exact constant limits for card descriptions, BT addresses, and toast errors.
    let long_ascii = "k".repeat(TOAST_ERROR_MAX_CHARS + 40);
    for limit in [
        CARD_DESC_MAX_CHARS,
        BT_ADDR_MAX_CHARS,
        PROFILE_LABEL_MAX_CHARS,
        TOAST_ERROR_MAX_CHARS,
    ] {
        let out = sanitize_display_text(&long_ascii, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        // Sanitizer must be idempotent once bounded.
        assert_eq!(sanitize_display_text(&out, limit), out);
    }
}

#[test]
fn card_title_subtitle_and_raw_identifier_preservation() {
    let raw_name = "output:vendor\r\nmode\u{202E}";
    let profile = make_profile(raw_name, "Vendor\r\n\u{202E}Mode\tCustom", None, true);
    let card = make_card(
        "alsa_card.usb-raw\nname",
        "\t\r\nHostile\u{202E}Card\u{00A0}\u{00A0}1  ",
        AudioCardBus::Usb,
        Some(raw_name),
        Some("11:22:33:44:55:66\u{202E}\r\n"),
        vec![profile.clone()],
    );

    // Raw backend identifiers stay byte-for-byte untouched.
    assert_eq!(profile.name, raw_name);
    assert_eq!(card.name, "alsa_card.usb-raw\nname");

    assert_eq!(sanitize_card_title(&card), "HostileCard 1");

    // Empty or controls-only description falls back to sanitized card.name.
    let fallback_card = make_card(
        "alsa_card.pci\t\u{202E}00",
        "\u{202E}\r\n\0",
        AudioCardBus::Pci,
        None,
        None,
        vec![],
    );
    assert_eq!(sanitize_card_title(&fallback_card), "alsa_card.pci 00");

    // Both empty/invisible -> empty title.
    let blank_card = make_card("\u{200B}\x07", "\u{FEFF}\n", AudioCardBus::Other, None, None, vec![]);
    assert_eq!(sanitize_card_title(&blank_card), "");

    // Long description caps strictly at CARD_DESC_MAX_CHARS.
    let long_card = make_card(
        "short",
        &"D".repeat(CARD_DESC_MAX_CHARS + 20),
        AudioCardBus::Usb,
        None,
        None,
        vec![],
    );
    let long_title = sanitize_card_title(&long_card);
    assert_eq!(long_title.chars().count(), CARD_DESC_MAX_CHARS);
    assert!(long_title.ends_with('…'));

    // Subtitle marks user content for unlocalized active profile and/or BT address.
    let (sub, sub_user): ProfileLabelResult = format_card_subtitle(&card, UiLocale::EnUs);
    assert!(sub_user);
    assert!(sub.contains("Vendor Mode Custom"));
    assert!(sub.contains("11:22:33:44:55:66"));
    assert!(!sub.contains(['\r', '\n', '\t', '\u{202E}']));

    // Localized active profile without BT address does not set user-content flag.
    let localized_prof = make_profile("pro-audio", "Pro Audio", None, true);
    let clean_card = make_card(
        "alsa_card.pci-0",
        "Onboard Audio",
        AudioCardBus::Pci,
        Some("pro-audio"),
        Some("\u{202E}\r\n\t"),
        vec![localized_prof],
    );
    let (clean_sub, clean_is_user): ProfileLabelResult =
        format_card_subtitle(&clean_card, UiLocale::EnUs);
    assert!(!clean_is_user);
    assert_eq!(clean_sub, "PCIe / Onboard · Pro Audio");
    assert_single_lang(UiLocale::EnUs, &clean_sub);

    // Controls-only active profile name/description emits no dangling " · " separator.
    let blank_prof = make_profile("\u{202E}\x00", "\u{200B}\r\n", None, true);
    let no_prof_card = make_card(
        "alsa_card.usb-1",
        "USB Headphone",
        AudioCardBus::Usb,
        Some("\u{202E}\x00"),
        None,
        vec![blank_prof],
    );
    let (no_prof_sub, no_prof_user) = format_card_subtitle(&no_prof_card, UiLocale::ZhCn);
    assert!(!no_prof_user);
    assert_eq!(no_prof_sub, "USB");
    assert!(!no_prof_sub.ends_with(" · "));
}

#[test]
fn format_card_count_badge_covers_all_states_and_single_language_purity() {
    let bt_card = make_card(
        "bluez_card.aa",
        "Headset",
        AudioCardBus::Bluetooth,
        None,
        None,
        vec![],
    );
    let usb_card = make_card("usb_card.1", "DAC", AudioCardBus::Usb, None, None, vec![]);

    let cases: [(AudioCardsProbe, UiLocale, BadgeKind, &str); 10] = [
        // Missing pactl takes precedence over offline PipeWire and populated card list.
        (
            AudioCardsProbe {
                pactl_available: false,
                pipewire_online: false,
                cards: vec![bt_card.clone()],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Warn,
            "音频控制工具缺失",
        ),
        (
            AudioCardsProbe {
                pactl_available: false,
                pipewire_online: true,
                cards: vec![],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Warn,
            "pactl Unavailable",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: false,
                cards: vec![usb_card.clone()],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Warn,
            "PipeWire 离线",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: false,
                cards: vec![],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Warn,
            "PipeWire Offline",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Accent,
            "0 张声卡",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Accent,
            "0 Cards",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![usb_card.clone()],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Accent,
            "1 Card",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![bt_card.clone()],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Accent,
            "1 Card · 1 BT",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![usb_card, bt_card.clone()],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Accent,
            "2 张声卡 · 1 蓝牙",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![bt_card.clone(), bt_card],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Accent,
            "2 Cards · 2 BT",
        ),
    ];

    for (probe, loc, expected_kind, expected_txt) in cases {
        let (kind, txt): BadgeResult = format_card_count_badge(&probe, loc);
        assert_eq!(kind, expected_kind);
        assert_eq!(txt, expected_txt);
        assert_single_lang(loc, &txt);
    }
}

#[test]
fn localize_card_profile_label_covers_codecs_buses_fallback_and_dropdown() {
    // Exact built-in names are case-insensitive and whitespace-trimmed.
    for (raw_name, zh, en) in [
        ("  OFF  ", "已关闭", "Off"),
        ("Pro-Audio\t", "专业音频模式", "Pro Audio"),
    ] {
        let p = make_profile(raw_name, "ignored", None, false);
        assert_eq!(localize_card_profile_label(&p, UiLocale::ZhCn), (zh.to_string(), false));
        assert_eq!(localize_card_profile_label(&p, UiLocale::EnUs), (en.to_string(), false));
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }

    // Bidi-suffixed lookalikes must NOT spoof built-in localized labels.
    let spoof = make_profile("off\u{202E}", "", None, false);
    let (spoof_lbl, spoof_user) = localize_card_profile_label(&spoof, UiLocale::EnUs);
    assert!(spoof_user);
    assert_eq!(spoof_lbl, "off");

    // All 8 Bluetooth codec variants must stay localized and copy-pure in both locales.
    for codec in [
        BluetoothCodecKind::Ldac,
        BluetoothCodecKind::AptxHd,
        BluetoothCodecKind::Aptx,
        BluetoothCodecKind::Aac,
        BluetoothCodecKind::SbcXq,
        BluetoothCodecKind::Sbc,
        BluetoothCodecKind::HeadsetUnit,
        BluetoothCodecKind::Other,
    ] {
        let p = make_profile("a2dp-sink", "vendor", Some(codec), false);
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (lbl, is_user) = localize_card_profile_label(&p, loc);
            assert!(!is_user, "codec {codec:?} should be localized");
            assert!(!lbl.is_empty());
            assert_single_lang(loc, &lbl);
            assert_eq!(format_profile_dropdown_label(&p, loc), (lbl, false));
        }
    }

    // HDMI/DP matrix including extra port numbering (0-based -> 1-based), u32::MAX overflow guard,
    // and non-numeric extra.
    let hdmi_cases = [
        ("output:hdmi-stereo", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
        ("output:hdmi-stereo+input:analog-stereo", "HDMI/DP 数字立体声 + 麦克风", "HDMI/DP Digital Stereo + Input"),
        ("output:hdmi-surround", "HDMI/DP 5.1 环绕声输出", "HDMI/DP Surround 5.1"),
        ("output:hdmi-surround+input:analog-stereo", "HDMI/DP 5.1 环绕输出 + 麦克风", "HDMI/DP Surround 5.1 + Input"),
        ("output:hdmi-surround71", "HDMI/DP 7.1 环绕声输出", "HDMI/DP Surround 7.1"),
        ("output:hdmi-surround-71+input:analog-stereo", "HDMI/DP 7.1 环绕输出 + 麦克风", "HDMI/DP Surround 7.1 + Input"),
        ("output:hdmi-stereo-extra0", "HDMI/DP 数字立体声输出 #1", "HDMI/DP Digital Stereo #1"),
        ("output:hdmi-stereo-extra2+input:analog-stereo", "HDMI/DP 数字立体声 + 麦克风 #3", "HDMI/DP Digital Stereo + Input #3"),
        ("output:hdmi-stereo-extra4294967294", "HDMI/DP 数字立体声输出 #4294967295", "HDMI/DP Digital Stereo #4294967295"),
        ("output:hdmi-stereo-extra4294967295", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
        ("output:hdmi-stereo-extra4294967295+input:analog-stereo", "HDMI/DP 数字立体声 + 麦克风", "HDMI/DP Digital Stereo + Input"),
        ("output:hdmi-stereo-extraabc", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
        ("output:hdmi-stereo-extra", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
    ];
    for (name, zh, en) in hdmi_cases {
        let p = make_profile(name, "", None, false);
        assert_eq!(localize_card_profile_label(&p, UiLocale::ZhCn), (zh.to_string(), false));
        assert_eq!(localize_card_profile_label(&p, UiLocale::EnUs), (en.to_string(), false));
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }

    // IEC958 / SPDIF and Analog branches.
    let bus_cases = [
        ("output:iec958-stereo", "数字光纤立体声输出", "Digital Optical Output (IEC958)"),
        ("output:iec958-stereo+input:analog-stereo", "数字光纤立体声双工", "Digital Optical Duplex (IEC958)"),
        ("output:spdif-ac3", "数字光纤 5.1 环绕输出", "Digital Optical 5.1 (IEC958)"),
        ("output:analog-stereo+input:analog-stereo", "模拟立体声双工 (输出 + 麦克风)", "Analog Stereo Duplex"),
        ("output:analog-stereo", "模拟立体声输出", "Analog Stereo Output"),
        ("input:analog-stereo", "模拟立体声麦克风输入", "Analog Stereo Input"),
        ("output:analog-surround-71", "模拟 7.1 环绕声输出", "Analog Surround 7.1"),
        ("output:analog-surround-71+input:analog-stereo", "模拟 7.1 环绕输出 + 麦克风", "Analog Surround 7.1 + Input"),
        ("output:analog-surround-51", "模拟 5.1 环绕声输出", "Analog Surround 5.1"),
        ("output:analog-surround-41+input:analog-stereo", "模拟 4.1 环绕输出 + 麦克风", "Analog Surround 4.1 + Input"),
        ("output:analog-surround-40", "模拟 4.0 环绕声输出", "Analog Surround 4.0"),
        ("output:analog-surround-21+input:analog-stereo", "模拟 2.1 环绕输出 + 麦克风", "Analog Surround 2.1 + Input"),
    ];
    for (name, zh, en) in bus_cases {
        let p = make_profile(name, "", None, false);
        assert_eq!(localize_card_profile_label(&p, UiLocale::ZhCn), (zh.to_string(), false));
        assert_eq!(localize_card_profile_label(&p, UiLocale::EnUs), (en.to_string(), false));
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }

    // Unlocalized profile dropdown formatting in ZH vs EN, including controls-only description/name fallback.
    let vendor = make_profile("output:vendor\r\nmode\u{202E}", "Vendor\tMode", None, false);
    assert_eq!(
        format_profile_dropdown_label(&vendor, UiLocale::ZhCn),
        ("声卡模式 (output:vendor mode)".to_string(), true)
    );
    assert_eq!(
        format_profile_dropdown_label(&vendor, UiLocale::EnUs),
        ("Vendor Mode".to_string(), true)
    );

    let desc_only = make_profile("\u{202E}\x00", "Custom\u{200B}Desc", None, false);
    assert_eq!(
        format_profile_dropdown_label(&desc_only, UiLocale::ZhCn),
        ("CustomDesc".to_string(), true)
    );
    let name_only = make_profile("vendor-raw-id", "\u{FEFF}\r\n", None, false);
    assert_eq!(
        localize_card_profile_label(&name_only, UiLocale::EnUs),
        ("vendor-raw-id".to_string(), true)
    );
}

#[test]
fn format_switch_error_toast_sanitizes_truncates_and_handles_empty_payloads() {
    let prefix_zh = "切换声卡配置失败：";
    let prefix_en = "Failed switching profile: ";

    let long_err = "pactl\r\nfailed\u{202E}\0\t".to_string() + &"x".repeat(TOAST_ERROR_MAX_CHARS + 32);
    let toast_zh = format_switch_error_toast(prefix_zh, prefix_en, &long_err, UiLocale::ZhCn);
    let body = toast_zh.strip_prefix(prefix_zh).unwrap_or_default();
    assert!(body.starts_with("pactl failed"));
    assert!(body.ends_with('…'));
    assert!(!body.ends_with(" …"));
    assert!(body.chars().count() <= TOAST_ERROR_MAX_CHARS);
    assert!(!body.contains(['\r', '\n', '\t', '\0', '\u{202E}']));

    let mut invisible_err = String::from(" \r\n\t\x00\u{0085}\u{009B}");
    for ch in ALL_17_BIDI_CHARS {
        invisible_err.push(ch);
    }
    let empty_zh = format_switch_error_toast(prefix_zh, prefix_en, &invisible_err, UiLocale::ZhCn);
    let empty_en = format_switch_error_toast(prefix_zh, prefix_en, &invisible_err, UiLocale::EnUs);
    assert_eq!(empty_zh, "切换声卡配置失败：未知错误");
    assert_eq!(empty_en, "Failed switching profile: unknown error");
    assert_single_lang(UiLocale::ZhCn, &empty_zh);
    assert_single_lang(UiLocale::EnUs, &empty_en);

    let clean_en = format_switch_error_toast(prefix_zh, prefix_en, "device busy\nretry", UiLocale::EnUs);
    assert_eq!(clean_en, "Failed switching profile: device busy retry");
    assert_single_lang(UiLocale::EnUs, &clean_en);
}

#[test]
fn topology_signature_excludes_monitor_sources_and_tracks_order() {
    let empty = AudioSnapshot::default();
    assert!(topology_signature(&empty).is_empty());

    let snap_a = AudioSnapshot {
        server_name: "PipeWire".to_string(),
        default_sink: Some("sink-1".to_string()),
        default_source: Some("mic-1".to_string()),
        sinks: vec![make_sink(1, "sink-1"), make_sink(2, "sink-2")],
        sources: vec![
            make_source(10, "sink-1.monitor", true),
            make_source(11, "mic-1", false),
            make_source(12, "sink-2.monitor", true),
            make_source(13, "mic-2", false),
        ],
        sink_inputs: vec![],
        overamp_enabled: false,
        clock: PipeWireClockSettings::default(),
    };
    let mut snap_b = snap_a.clone();
    snap_b.sources.push(make_source(14, "sink-3.monitor", true));
    snap_b.sinks[0].volume_percent = 12;

    assert_eq!(
        topology_signature(&snap_a),
        vec!["sink-1", "sink-2", "mic-1", "mic-2"]
    );
    assert_eq!(topology_signature(&snap_a), topology_signature(&snap_b));

    let mut snap_reordered = snap_a.clone();
    snap_reordered.sinks.swap(0, 1);
    assert_ne!(topology_signature(&snap_a), topology_signature(&snap_reordered));
}

#[test]
fn monotonic_generation_rejects_stale_tokens_and_handles_wraparound() {
    const {
        assert!(u64::MAX.wrapping_add(1) == 0);
        assert!(0_u64.wrapping_add(1) == 1);
    }

    let seq: GenCounter = Cell::new(0_u64);
    assert!(is_current_generation(&seq, 0));

    let g1 = advance_generation(&seq);
    assert_eq!(g1, 1);
    assert!(!is_current_generation(&seq, 0));
    assert!(is_current_generation(&seq, g1));

    let g2 = advance_generation(&seq);
    assert_eq!(g2, 2);
    assert!(!is_current_generation(&seq, g1));
    assert!(is_current_generation(&seq, g2));

    // Wraparound across u64::MAX -> 0 -> 1 must keep issuing distinct current tokens.
    let wrap_seq: GenCounter = Cell::new(u64::MAX - 1);
    let near_max = advance_generation(&wrap_seq);
    assert_eq!(near_max, u64::MAX);
    assert!(is_current_generation(&wrap_seq, u64::MAX));

    let wrapped = advance_generation(&wrap_seq);
    assert_eq!(wrapped, 0);
    assert!(!is_current_generation(&wrap_seq, u64::MAX));
    assert!(is_current_generation(&wrap_seq, wrapped));

    let post_wrap = advance_generation(&wrap_seq);
    assert_eq!(post_wrap, 1);
    assert!(!is_current_generation(&wrap_seq, wrapped));
    assert!(is_current_generation(&wrap_seq, post_wrap));
}
