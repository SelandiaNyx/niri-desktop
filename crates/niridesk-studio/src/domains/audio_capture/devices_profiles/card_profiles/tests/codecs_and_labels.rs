//! Tests for `card_profiles` title/subtitle formatting, card count badges, Bluetooth codec
//! and bus profile label localization, dropdown formatting, and single-language copy purity.
//!
//! - **Owns**: Offline regression tests covering `sanitize_card_title`, `format_card_subtitle`,
//!   `format_card_count_badge`, `localize_card_profile_label`, and `format_profile_dropdown_label`.
//! - **Does NOT own**: Raw display sanitization edge cases, toast errors, topology signatures,
//!   or generation counters (`selection_and_edges.rs`).

use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioCardBus, AudioCardsProbe, BluetoothCodecKind};

use super::super::labels_sanitize::{
    CARD_DESC_MAX_CHARS, format_card_count_badge, format_card_subtitle,
    format_profile_dropdown_label, localize_card_profile_label, sanitize_card_title,
};
use super::{BadgeResult, ProfileLabelResult, assert_single_lang, make_card, make_profile};
use crate::domains::BadgeKind;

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
