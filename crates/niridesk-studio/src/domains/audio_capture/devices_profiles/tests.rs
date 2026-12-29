//! Pure offline unit tests for `devices_profiles`:
//! - `echo_cancel::sanitize_canonical_text` (canonical 17 Bidi/invisible chars, C0/DEL/C1 controls,
//!   Unicode whitespace collapsing, scalar-bounded `'…'` truncation, and idempotence).
//! - Exhaustive truth-table checks for `format_echo_cancel_badge` and `format_easyeffects_badge`.
//! - `card_profiles::format_card_count_badge` precedence/count matrix and
//!   `localize_card_profile_label` (built-ins, spoof resistance, all 8 Bluetooth codecs, HDMI/DP,
//!   optical/IEC958, analog surround, hostile vendor fallback, and truncation).
//! - Strict single-language copy purity via `niridesk_design::validate_single_language_copy`.
//!
//! - **Owns**: Module-level pure Rust regression tests for `devices_profiles/`.
//! - **Does NOT own**: GTK widget realization, PipeWire daemon calls, or `card_profiles/tests.rs`
//!   internals. Zero hardcoded host paths, zero `env::set_var`, zero GTK display dependency.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, BluetoothCodecKind,
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus,
};

use super::card_profiles::{format_card_count_badge, localize_card_profile_label};
use super::echo_cancel::{
    format_easyeffects_badge, format_echo_cancel_badge, sanitize_canonical_text,
};
use crate::domains::BadgeKind;

type StaticBadgeResult = (BadgeKind, &'static str);
type OwnedBadgeResult = (BadgeKind, String);
type ProfileLabelResult = (String, bool);

/// Canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Display budgets mirrored from `echo_cancel.rs` (`PATH_DISPLAY_MAX_CHARS`, `ERROR_DISPLAY_MAX_CHARS`).
const ECHO_PATH_MAX_CHARS: usize = 512;
const ECHO_ERROR_MAX_CHARS: usize = 200;

/// Unlocalized profile label cap mirrored from `card_profiles/labels_sanitize.rs`.
const PROFILE_MAX_CHARS: usize = 128;

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language copy violation ({loc:?}): {text:?}"
    );
}

fn make_card(index: u32, bus: AudioCardBus, active_profile: Option<&str>) -> AudioCardInfo {
    AudioCardInfo {
        index,
        name: format!("test_card.{index}"),
        description: format!("Test Card {index}"),
        driver: match bus {
            AudioCardBus::Bluetooth => "bluez5".into(),
            _ => "alsa".into(),
        },
        bus,
        bus_raw: None,
        icon_name: None,
        active_profile: active_profile.map(str::to_string),
        bluetooth_address: (bus == AudioCardBus::Bluetooth).then(|| "AA:BB:CC:DD:EE:FF".into()),
        profiles: vec![],
    }
}

fn make_profile(
    name: &str,
    description: &str,
    codec: Option<BluetoothCodecKind>,
) -> AudioCardProfileInfo {
    AudioCardProfileInfo {
        name: name.into(),
        description: description.into(),
        sinks: 1,
        sources: 0,
        priority: 100,
        available: true,
        active: false,
        bluetooth_codec: codec,
    }
}

fn make_echo_status(
    module_available: bool,
    webrtc_aec_available: bool,
    conf_installed: bool,
    runtime_node_active: bool,
) -> EchoCancelStatus {
    EchoCancelStatus {
        conf_installed,
        conf_path: PathBuf::from("pipewire/pipewire.conf.d/52-niridesk-echo-cancel.conf"),
        module_available,
        webrtc_aec_available,
        runtime_node_active,
        options: EchoCancelOptions::default(),
        easyeffects: EasyEffectsStatus::default(),
    }
}

#[test]
fn echo_cancel_sanitizer_strips_all_17_bidi_c0_c1_and_collapses_whitespace() {
    const {
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(ECHO_PATH_MAX_CHARS >= ECHO_ERROR_MAX_CHARS);
        assert!(ECHO_ERROR_MAX_CHARS > 0);
        assert!(PROFILE_MAX_CHARS == 128);
    }

    assert_eq!(sanitize_canonical_text("", 64), "");
    assert_eq!(sanitize_canonical_text("visible", 0), "");

    // Each canonical invisible/Bidi scalar must be stripped individually without injecting spaces.
    for ch in ALL_17_BIDI_CHARS {
        let input = format!("L{ch}R");
        assert_eq!(
            sanitize_canonical_text(&input, 32),
            "LR",
            "invisible format char {ch:?} leaked into display output"
        );
    }

    // Combined hostile payload: all 17 Bidi chars, C0 (excluding \t/\n/\r), DEL, and C1 (excluding NEL).
    let mut hostile = String::from("  \u{202E}pipewire\r\n\t");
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
    hostile.push_str("echo\u{00A0}\u{2002}\u{2003}\u{3000}cancel  ");
    assert_eq!(sanitize_canonical_text(&hostile, 64), "pipewire echo cancel");

    // Non-control Unicode whitespace and \r/\n/\t collapse to a single ASCII space.
    assert_eq!(
        sanitize_canonical_text("a\rb\nc\td\u{00A0}e\u{2002}f\u{2003}g\u{3000}h", 64),
        "a b c d e f g h"
    );

    // All Unicode whitespace, including control whitespace VT (\u{000B}), FF (\u{000C}), and
    // NEL (\u{0085}), must collapse to a single ASCII space before `is_control()` strips controls.
    assert_eq!(sanitize_canonical_text("x\u{000B}y\u{000C}z\u{0085}w", 64), "x y z w");
    assert_eq!(
        sanitize_canonical_text("\u{000B}lead\u{000C}\u{0085}mid\u{000B}\u{000C}trail\u{0085}", 64),
        "lead mid trail"
    );
    // Exact parity with the canonical shared sanitizer across all C0/DEL/C1 controls.
    for code in (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
    {
        if let Some(ch) = char::from_u32(code) {
            let sample = format!("a{ch}b");
            let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
            {
                "a b"
            } else {
                "ab"
            };
            assert_eq!(sanitize_canonical_text(&sample, 16), expected, "control U+{code:04X}");
            assert_eq!(
                sanitize_canonical_text(&sample, 16),
                crate::domains::sanitize::sanitize_single_line(&sample, 16),
                "parity mismatch U+{code:04X}"
            );
        }
    }

    // Invisible/control/whitespace-only inputs always collapse to empty.
    let mut only_noise =
        String::from(" \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{2003}\u{3000}\x00\x07\x1b\x7f\u{009B}");
    for ch in ALL_17_BIDI_CHARS {
        only_noise.push(ch);
    }
    assert_eq!(sanitize_canonical_text(&only_noise, 64), "");
}

#[test]
fn echo_cancel_sanitizer_truncates_on_scalar_boundaries_without_space_before_ellipsis() {
    const {
        assert!(ECHO_PATH_MAX_CHARS == 512);
        assert!(ECHO_ERROR_MAX_CHARS == 200);
    }

    assert_eq!(sanitize_canonical_text("a", 1), "a");
    assert_eq!(sanitize_canonical_text("a ", 1), "a");
    assert_eq!(sanitize_canonical_text("ab", 1), "…");
    assert_eq!(sanitize_canonical_text(" a b", 1), "…");
    assert_eq!(sanitize_canonical_text("ab", 2), "ab");
    assert_eq!(sanitize_canonical_text("a b", 2), "a…");
    assert_eq!(sanitize_canonical_text("abc", 2), "a…");
    assert_eq!(sanitize_canonical_text("a bc", 3), "a…");
    assert_eq!(sanitize_canonical_text("ab c", 3), "ab…");
    assert_eq!(sanitize_canonical_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_canonical_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_canonical_text("alpha \x07", 5), "alpha");

    // Leading invisible/control characters must never consume output character budget.
    let prefixed = format!("\u{202E}\u{FEFF}\x00\x07\r\n  {}  ", "ok");
    assert_eq!(sanitize_canonical_text(&prefixed, 2), "ok");

    // Multi-byte CJK and 4-byte emoji truncate cleanly on Unicode scalar boundaries.
    assert_eq!(sanitize_canonical_text("音频降噪测试", 4), "音频降…");
    assert_eq!(sanitize_canonical_text("音频降噪", 4), "音频降噪");
    assert_eq!(sanitize_canonical_text("🎧🎤🔊🔇", 3), "🎧🎤…");
    assert_eq!(sanitize_canonical_text("🎧🎤 🔊", 3), "🎧🎤…");

    // Collapsed whitespace right before the cap must be trimmed before appending '…'.
    let spaced = "node \r\n\t\u{00A0}  next \n tail";
    let capped = sanitize_canonical_text(spaced, 6);
    assert_eq!(capped, "node…");
    assert!(!capped.ends_with(" …"));

    // Display caps for paths (512) and error toasts (200) must be exact and idempotent.
    let long_input = "p".repeat(ECHO_PATH_MAX_CHARS + 64);
    for limit in [ECHO_ERROR_MAX_CHARS, ECHO_PATH_MAX_CHARS] {
        let out = sanitize_canonical_text(&long_input, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        assert_eq!(sanitize_canonical_text(&out, limit), out);
    }
}

#[test]
fn echo_cancel_badge_exhaustive_truth_table_and_single_language_purity() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for module_ok in [false, true] {
            for aec_ok in [false, true] {
                for installed in [false, true] {
                    for active in [false, true] {
                        let st = make_echo_status(module_ok, aec_ok, installed, active);
                        let (kind, txt): StaticBadgeResult = format_echo_cancel_badge(&st, loc);
                        let (exp_kind, exp_zh, exp_en) = if !(module_ok && aec_ok) {
                            (BadgeKind::Warn, "模块缺失", "Module Missing")
                        } else if active {
                            (BadgeKind::Ok, "检测到虚拟麦克风", "Source detected")
                        } else if installed {
                            (
                                BadgeKind::Accent,
                                "已配置，未检测到麦克风",
                                "Configured, source not detected",
                            )
                        } else {
                            (BadgeKind::Neutral, "未检测到虚拟麦克风", "Source not detected")
                        };
                        let expected = match loc {
                            UiLocale::ZhCn => exp_zh,
                            UiLocale::EnUs => exp_en,
                        };
                        assert_eq!(
                            kind, exp_kind,
                            "mod={module_ok} aec={aec_ok} inst={installed} act={active} loc={loc:?}"
                        );
                        assert_eq!(txt, expected);
                        assert_single_lang(loc, txt);
                    }
                }
            }
        }
    }
}

#[test]
fn easyeffects_badge_exhaustive_truth_table_and_single_language_purity() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for installed in [false, true] {
            for flatpak in [false, true] {
                for running in [false, true] {
                    let ee = EasyEffectsStatus {
                        installed,
                        binary_path: installed.then(|| PathBuf::from("easyeffects")),
                        flatpak_installed: flatpak,
                        running,
                    };
                    let (kind, txt): StaticBadgeResult = format_easyeffects_badge(&ee, loc);
                    let (exp_kind, exp_zh, exp_en) = if running {
                        (BadgeKind::Ok, "EasyEffects 运行中", "EasyEffects Running")
                    } else if installed {
                        (
                            BadgeKind::Neutral,
                            "EasyEffects 已安装",
                            "EasyEffects Installed",
                        )
                    } else {
                        (
                            BadgeKind::Neutral,
                            "未安装 EasyEffects",
                            "EasyEffects Not Installed",
                        )
                    };
                    let expected = match loc {
                        UiLocale::ZhCn => exp_zh,
                        UiLocale::EnUs => exp_en,
                    };
                    assert_eq!(
                        kind, exp_kind,
                        "inst={installed} flatpak={flatpak} run={running} loc={loc:?}"
                    );
                    assert_eq!(txt, expected);
                    assert_single_lang(loc, txt);
                }
            }
        }
    }
}

#[test]
fn card_count_badge_precedence_and_counts_pass_single_language_audit() {
    let pci = make_card(0, AudioCardBus::Pci, Some("output:analog-stereo"));
    let usb = make_card(1, AudioCardBus::Usb, Some("pro-audio"));
    let bt = make_card(2, AudioCardBus::Bluetooth, Some("a2dp-sink-ldac"));
    let other = make_card(3, AudioCardBus::Other, None);

    let cases: [(AudioCardsProbe, UiLocale, BadgeKind, &str); 10] = [
        // Missing pactl takes precedence over offline PipeWire and populated cards.
        (
            AudioCardsProbe {
                pactl_available: false,
                pipewire_online: false,
                cards: vec![bt.clone()],
                error: Some("missing".into()),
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
        // Offline PipeWire takes precedence over cached card list.
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: false,
                cards: vec![pci.clone(), bt.clone()],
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
        // Online states with 0, 1, and mixed Bluetooth/non-Bluetooth cards.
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
                cards: vec![pci.clone()],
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
                cards: vec![bt.clone()],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Accent,
            "1 张声卡 · 1 蓝牙",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![pci, usb, bt.clone(), other],
                error: None,
            },
            UiLocale::ZhCn,
            BadgeKind::Accent,
            "4 张声卡 · 1 蓝牙",
        ),
        (
            AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards: vec![bt.clone(), bt],
                error: None,
            },
            UiLocale::EnUs,
            BadgeKind::Accent,
            "2 Cards · 2 BT",
        ),
    ];

    for (probe, loc, exp_kind, exp_txt) in cases {
        let (kind, txt): OwnedBadgeResult = format_card_count_badge(&probe, loc);
        assert_eq!(kind, exp_kind);
        assert_eq!(txt, exp_txt);
        assert_single_lang(loc, &txt);
    }
}

#[test]
fn card_profile_labels_cover_codecs_buses_spoofs_and_single_language_purity() {
    // Built-in profiles trim whitespace and ignore case.
    for (raw, zh, en) in [
        ("  OFF\t", "已关闭", "Off"),
        ("Pro-Audio\n", "专业音频模式", "Pro Audio"),
    ] {
        let p = make_profile(raw, "ignored", None);
        assert_eq!(localize_card_profile_label(&p, UiLocale::ZhCn), (zh.into(), false));
        assert_eq!(localize_card_profile_label(&p, UiLocale::EnUs), (en.into(), false));
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }

    // Bidi/invisible lookalikes must NOT spoof built-in localized labels.
    for spoof_name in ["off\u{202E}", "pro-audio\u{200B}"] {
        let p = make_profile(spoof_name, "", None);
        let (lbl, is_user): ProfileLabelResult = localize_card_profile_label(&p, UiLocale::EnUs);
        assert!(is_user, "spoofed profile {spoof_name:?} bypassed user-content flag");
        assert!(!lbl.contains(['\u{202E}', '\u{200B}']));
    }

    // All 8 Bluetooth codec variants must be localized and copy-pure in both locales.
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
        let p = make_profile("a2dp-sink", "vendor", Some(codec));
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (lbl, is_user): ProfileLabelResult = localize_card_profile_label(&p, loc);
            assert!(!is_user, "codec {codec:?} should not be marked user content");
            assert!(!lbl.is_empty());
            assert_single_lang(loc, &lbl);
        }
    }

    // HDMI/DP (including extra port indexing & malformed suffix), optical/IEC958, and analog profiles.
    let known_profiles = [
        ("output:hdmi-stereo", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
        (
            "output:hdmi-stereo+input:analog-stereo",
            "HDMI/DP 数字立体声 + 麦克风",
            "HDMI/DP Digital Stereo + Input",
        ),
        ("output:hdmi-surround", "HDMI/DP 5.1 环绕声输出", "HDMI/DP Surround 5.1"),
        (
            "output:hdmi-surround+input:analog-stereo",
            "HDMI/DP 5.1 环绕输出 + 麦克风",
            "HDMI/DP Surround 5.1 + Input",
        ),
        ("output:hdmi-surround71-extra1", "HDMI/DP 7.1 环绕声输出 #2", "HDMI/DP Surround 7.1 #2"),
        (
            "output:hdmi-surround-71+input:analog-stereo",
            "HDMI/DP 7.1 环绕输出 + 麦克风",
            "HDMI/DP Surround 7.1 + Input",
        ),
        ("output:hdmi-stereo-extra0", "HDMI/DP 数字立体声输出 #1", "HDMI/DP Digital Stereo #1"),
        ("output:hdmi-stereo-extranan", "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo"),
        ("output:iec958-ac3-surround-51", "数字光纤 5.1 环绕输出", "Digital Optical 5.1 (IEC958)"),
        (
            "output:iec958-stereo+input:analog-stereo",
            "数字光纤立体声双工",
            "Digital Optical Duplex (IEC958)",
        ),
        ("output:spdif-stereo", "数字光纤立体声输出", "Digital Optical Output (IEC958)"),
        (
            "output:analog-stereo+input:analog-stereo",
            "模拟立体声双工 (输出 + 麦克风)",
            "Analog Stereo Duplex",
        ),
        ("output:analog-stereo", "模拟立体声输出", "Analog Stereo Output"),
        ("input:analog-stereo", "模拟立体声麦克风输入", "Analog Stereo Input"),
        ("output:analog-surround-21", "模拟 2.1 环绕声输出", "Analog Surround 2.1"),
        ("output:analog-surround-40", "模拟 4.0 环绕声输出", "Analog Surround 4.0"),
        (
            "output:analog-surround-41+input:analog-stereo",
            "模拟 4.1 环绕输出 + 麦克风",
            "Analog Surround 4.1 + Input",
        ),
        ("output:analog-surround-51", "模拟 5.1 环绕声输出", "Analog Surround 5.1"),
        ("output:analog-surround-71", "模拟 7.1 环绕声输出", "Analog Surround 7.1"),
    ];
    for (name, zh, en) in known_profiles {
        let p = make_profile(name, name, None);
        assert_eq!(localize_card_profile_label(&p, UiLocale::ZhCn), (zh.into(), false));
        assert_eq!(localize_card_profile_label(&p, UiLocale::EnUs), (en.into(), false));
        assert_single_lang(UiLocale::ZhCn, zh);
        assert_single_lang(UiLocale::EnUs, en);
    }

    // Exotic vendor profiles sanitize Bidi/control/whitespace, fall back to name, and cap at 128 chars.
    let hostile = make_profile(
        "vendor:raw\u{202E}\nmode",
        " \u{202E}Vendor\r\n\t\x00\u{00A0}Mode  ",
        None,
    );
    assert_eq!(
        localize_card_profile_label(&hostile, UiLocale::EnUs),
        ("Vendor Mode".into(), true)
    );
    let name_fallback = make_profile("vendor-id\t\u{200B}1", "\u{FEFF}\r\n\x07", None);
    assert_eq!(
        localize_card_profile_label(&name_fallback, UiLocale::ZhCn),
        ("vendor-id 1".into(), true)
    );
    let blank = make_profile("\u{200B}\x00", "\u{202E}\n", None);
    assert_eq!(localize_card_profile_label(&blank, UiLocale::EnUs), (String::new(), true));

    let long_desc = "V".repeat(PROFILE_MAX_CHARS + 30);
    let long_prof = make_profile("vendor:long", &long_desc, None);
    let (long_lbl, long_is_user) = localize_card_profile_label(&long_prof, UiLocale::EnUs);
    assert!(long_is_user);
    assert_eq!(long_lbl.chars().count(), PROFILE_MAX_CHARS);
    assert!(long_lbl.ends_with('…'));
}
