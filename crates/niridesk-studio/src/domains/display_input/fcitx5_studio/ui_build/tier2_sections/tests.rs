//! Unit tests for `display_input::fcitx5_studio::ui_build::tier2_sections`.
//!
//! - **Owns**: Focused pure-Rust edge-case tests covering Bidi/control/whitespace tooltip
//!   sanitization, non-finite float clamping, trigger-key/config deduplication and validation
//!   guards, IM ordering/labeling, and state projection helpers used by Tier 2 sections.
//! - **Does NOT own**: Live GTK widget tests (covered by domain-wide UI audits).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5AvailableIm, Fcitx5CoreConfig, Fcitx5HotkeyPreset, Fcitx5PinyinConfig,
    Fcitx5ShareInputState, Fcitx5UiConfig,
};

use super::super::super::helpers::{
    CloudBackendChoice, TriggerHotkeyChoice, available_im_dropdown_label, bundle_cta_label,
    friendly_im_name, promote_im_to_default,
};
use super::sanitize::{
    PAGE_SIZE_DEFAULT, PAGE_SIZE_MAX, PAGE_SIZE_MIN, PAGE_SIZE_STEP, RO_TIP_MAX_CHARS,
    clamp_page_size_value, sanitize_tooltip_display,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn sanitize_tooltip_display_collapses_ws_strips_bidi_and_trims_before_ellipsis() {
    let raw = "  \u{202E}Read\r\n\t\u{3000}only\u{200E}\u{0007} preview   mode  ";
    assert_eq!(sanitize_tooltip_display(raw, 64), "Read only preview mode");

    // Verify trailing space immediately before the truncation boundary is trimmed before '…'.
    assert_eq!(sanitize_tooltip_display("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_tooltip_display("只读预览模式", 6), "只读预览模式");
    assert_eq!(sanitize_tooltip_display("anything", 0), "");
}

#[test]
fn sanitize_tooltip_display_strips_all_17_bidi_and_controls_with_whitespace_first() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("RO{ch}Tip");
        assert_eq!(sanitize_tooltip_display(&wrapped, 32), "ROTip", "{ch:?}");
        assert_eq!(sanitize_tooltip_display(&ch.to_string(), 32), "", "{ch:?}");
    }

    // VT, FF, and NEL must separate tokens rather than fusing adjacent words.
    assert_eq!(
        sanitize_tooltip_display("a\u{000B}b\u{000C}c\u{0085}d", 16),
        "a b c d"
    );
    // Non-whitespace C0/C1 controls are stripped cleanly.
    assert_eq!(sanitize_tooltip_display("a\x00\x07\x1b\x7fb", 16), "ab");
    // Empty, whitespace-only, and invisible-only inputs collapse to "".
    assert_eq!(sanitize_tooltip_display("", 16), "");
    assert_eq!(
        sanitize_tooltip_display(" \r\n\t\u{00A0}\u{3000}\u{202E}\u{2066}\u{FEFF}\x07 ", 16),
        ""
    );
}

#[test]
fn sanitize_tooltip_display_enforces_ro_tip_cap_and_scalar_truncation() {
    assert_eq!(sanitize_tooltip_display("a b", 1), "…");
    assert_eq!(sanitize_tooltip_display("a\u{200B} ", 1), "a");
    assert_eq!(sanitize_tooltip_display("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_tooltip_display("🦀é你!", 3), "🦀é…");

    let exact_cap = "x".repeat(RO_TIP_MAX_CHARS);
    assert_eq!(
        sanitize_tooltip_display(&exact_cap, RO_TIP_MAX_CHARS),
        exact_cap
    );

    let long_cjk = "只读".repeat(120);
    let truncated = sanitize_tooltip_display(&long_cjk, RO_TIP_MAX_CHARS);
    assert_eq!(truncated.chars().count(), RO_TIP_MAX_CHARS);
    assert!(truncated.ends_with('…'));

    // Space immediately before the cut word must be dropped so output never ends with " …".
    let spaced = format!("{} b c", "a".repeat(RO_TIP_MAX_CHARS - 2));
    let clean_spaced = sanitize_tooltip_display(&spaced, RO_TIP_MAX_CHARS);
    assert_eq!(clean_spaced, format!("{}…", "a".repeat(RO_TIP_MAX_CHARS - 2)));
    assert!(!clean_spaced.ends_with(" …"));
}

#[test]
fn clamp_page_size_value_guards_non_finite_and_bounds() {
    assert_eq!(clamp_page_size_value(f64::NAN), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(f64::INFINITY), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(f64::NEG_INFINITY), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(1.5), PAGE_SIZE_MIN);
    assert_eq!(clamp_page_size_value(42.0), PAGE_SIZE_MAX);
    assert_eq!(clamp_page_size_value(6.0), 6.0);
}

#[test]
fn clamp_page_size_value_handles_extreme_finites_and_step_neighbors() {
    assert_eq!(clamp_page_size_value(-0.0), PAGE_SIZE_MIN);
    assert_eq!(clamp_page_size_value(f64::MIN), PAGE_SIZE_MIN);
    assert_eq!(clamp_page_size_value(f64::MAX), PAGE_SIZE_MAX);
    assert_eq!(clamp_page_size_value(f64::MIN_POSITIVE), PAGE_SIZE_MIN);
    assert_eq!(
        clamp_page_size_value(PAGE_SIZE_MIN - f64::EPSILON),
        PAGE_SIZE_MIN
    );
    assert_eq!(
        clamp_page_size_value(PAGE_SIZE_MAX + f64::EPSILON),
        PAGE_SIZE_MAX
    );
    assert_eq!(
        clamp_page_size_value(PAGE_SIZE_MIN + PAGE_SIZE_STEP),
        PAGE_SIZE_MIN + PAGE_SIZE_STEP
    );
    assert_eq!(
        clamp_page_size_value(PAGE_SIZE_MAX - PAGE_SIZE_STEP),
        PAGE_SIZE_MAX - PAGE_SIZE_STEP
    );
    assert_eq!(clamp_page_size_value(PAGE_SIZE_DEFAULT), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(5.5), 5.5);
}

#[test]
fn trigger_hotkey_and_cloud_backend_choices_project_and_round_trip() {
    let mut core = Fcitx5CoreConfig::default();
    core.trigger_keys.clear();
    assert_eq!(
        TriggerHotkeyChoice::from_core(&core),
        (TriggerHotkeyChoice::CtrlSpace, None)
    );

    for (raw, expected) in [
        ("Control+space", TriggerHotkeyChoice::CtrlSpace),
        ("Ctrl+space", TriggerHotkeyChoice::CtrlSpace),
        ("Control+Space", TriggerHotkeyChoice::CtrlSpace),
        ("Super+space", TriggerHotkeyChoice::SuperSpace),
        ("Super+Space", TriggerHotkeyChoice::SuperSpace),
        ("Shift_L", TriggerHotkeyChoice::ShiftL),
        ("Alt+Shift_L", TriggerHotkeyChoice::AltShiftL),
    ] {
        core.trigger_keys = vec![raw.to_string(), "Hangul".to_string()];
        assert_eq!(TriggerHotkeyChoice::from_core(&core), (expected, None));
    }

    for preset in [
        TriggerHotkeyChoice::CtrlSpace,
        TriggerHotkeyChoice::SuperSpace,
        TriggerHotkeyChoice::ShiftL,
        TriggerHotkeyChoice::AltShiftL,
    ] {
        core.trigger_keys = vec![preset.as_fcitx_key().to_string()];
        assert_eq!(TriggerHotkeyChoice::from_core(&core), (preset, None));
    }

    core.trigger_keys = vec!["  Zenkaku_Hankaku  ".to_string()];
    assert_eq!(
        TriggerHotkeyChoice::from_core(&core),
        (
            TriggerHotkeyChoice::CtrlSpace,
            Some("Zenkaku_Hankaku".to_string()),
        )
    );

    assert_eq!(
        Fcitx5HotkeyPreset::from_fcitx_value("  CustomKey  "),
        Fcitx5HotkeyPreset::Custom("CustomKey".to_string())
    );
    assert_eq!(
        Fcitx5HotkeyPreset::Custom("CustomKey".to_string()).as_fcitx_value(),
        "CustomKey"
    );

    for raw in ["google", "GOOGLE", "  Google  ", "googlecn", "GoogleCN"] {
        assert_eq!(CloudBackendChoice::from_raw(raw), CloudBackendChoice::Google);
    }
    for raw in ["baidu", "BAIDU", "", "   ", "unknown", "\u{202E}google"] {
        assert_eq!(CloudBackendChoice::from_raw(raw), CloudBackendChoice::Baidu);
    }
    assert_eq!(
        CloudBackendChoice::from_raw(CloudBackendChoice::Baidu.as_fcitx_value()),
        CloudBackendChoice::Baidu
    );
    assert_eq!(
        CloudBackendChoice::from_raw(CloudBackendChoice::Google.as_fcitx_value()),
        CloudBackendChoice::Google
    );
}

#[test]
fn share_input_state_and_tier2_configs_deduplicate_clamp_and_guard_injection() {
    assert_eq!(
        Fcitx5ShareInputState::default(),
        Fcitx5ShareInputState::Program
    );
    for state in [
        Fcitx5ShareInputState::No,
        Fcitx5ShareInputState::Program,
        Fcitx5ShareInputState::All,
    ] {
        assert_eq!(
            Fcitx5ShareInputState::from_fcitx_value(state.as_fcitx_value()),
            state
        );
    }
    assert_eq!(
        Fcitx5ShareInputState::from_fcitx_value("YES"),
        Fcitx5ShareInputState::All
    );
    assert_eq!(
        Fcitx5ShareInputState::from_fcitx_value("per_program"),
        Fcitx5ShareInputState::Program
    );
    assert_eq!(
        Fcitx5ShareInputState::from_fcitx_value("unknown"),
        Fcitx5ShareInputState::No
    );

    // Trigger key dedup, empty filtering, fallback, 8-key cap, and page_size clamping.
    let empty_keys = Fcitx5CoreConfig {
        trigger_keys: vec![String::new(), "   ".to_string()],
        page_size: 1,
        ..Fcitx5CoreConfig::default()
    };
    let clean_empty = empty_keys.sanitized().ok();
    assert_eq!(
        clean_empty.as_ref().map(|c| c.trigger_keys.clone()),
        Some(vec!["Control+space".to_string()])
    );
    assert_eq!(clean_empty.as_ref().map(|c| c.page_size), Some(3));

    let dedup_keys = Fcitx5CoreConfig {
        trigger_keys: vec![
            "Shift_L".to_string(),
            "  Shift_L ".to_string(),
            "Super+space".to_string(),
            "k1".to_string(),
            "k2".to_string(),
            "k3".to_string(),
            "k4".to_string(),
            "k5".to_string(),
            "k6".to_string(),
            "k7".to_string(),
        ],
        page_size: 255,
        ..Fcitx5CoreConfig::default()
    };
    let clean_dedup = dedup_keys.sanitized().ok();
    assert_eq!(
        clean_dedup.as_ref().map(|c| c.trigger_keys.len()),
        Some(8)
    );
    assert_eq!(
        clean_dedup.as_ref().map(|c| c.trigger_keys.clone()),
        Some(vec![
            "Shift_L".to_string(),
            "Super+space".to_string(),
            "k1".to_string(),
            "k2".to_string(),
            "k3".to_string(),
            "k4".to_string(),
            "k5".to_string(),
            "k6".to_string(),
        ])
    );
    assert_eq!(clean_dedup.as_ref().map(|c| c.page_size), Some(10));

    for bad_key in [
        "Control+space\n[Group]",
        "Control+space\u{202E}",
        "A=B",
        "[Section]",
        "Key;Comment",
        "Key#Comment",
        "Key\\Slash",
        "\"Quoted\"",
    ] {
        let bad = Fcitx5CoreConfig {
            trigger_keys: vec![bad_key.to_string()],
            ..Fcitx5CoreConfig::default()
        };
        assert!(bad.sanitized().is_err(), "should reject key {bad_key:?}");
    }
    let too_long_key = Fcitx5CoreConfig {
        trigger_keys: vec!["k".repeat(161)],
        ..Fcitx5CoreConfig::default()
    };
    assert!(too_long_key.sanitized().is_err());

    // ClassicUI config defaults blank theme to "default" and rejects traversal/INI injection.
    let blank_ui = Fcitx5UiConfig {
        theme: "   ".to_string(),
        font: "  Noto Sans 11  ".to_string(),
        ..Fcitx5UiConfig::default()
    };
    let clean_ui = blank_ui.sanitized().ok();
    assert_eq!(
        clean_ui.as_ref().map(|u| (u.theme.as_str(), u.font.as_str())),
        Some(("default", "Noto Sans 11"))
    );
    for bad_theme in ["../evil", "a/b", "a\\b", "-flag", "x=y", "[s]", "a#b", "a\u{200B}"] {
        let bad = Fcitx5UiConfig {
            theme: bad_theme.to_string(),
            ..Fcitx5UiConfig::default()
        };
        assert!(bad.sanitized().is_err(), "should reject theme {bad_theme:?}");
    }
    let bad_font = Fcitx5UiConfig {
        font: "Sans\n12".to_string(),
        ..Fcitx5UiConfig::default()
    };
    assert!(bad_font.sanitized().is_err());

    // Pinyin config normalizes cloud backend and clamps page_size.
    let py_google_cn = Fcitx5PinyinConfig {
        cloud_backend: "  GOOGLECN  ".to_string(),
        page_size: 0,
        ..Fcitx5PinyinConfig::default()
    };
    let clean_py = py_google_cn.sanitized().ok();
    assert_eq!(
        clean_py
            .as_ref()
            .map(|p| (p.cloud_backend.as_str(), p.page_size)),
        Some(("GoogleCN", 3))
    );
    let py_fallback = Fcitx5PinyinConfig {
        cloud_backend: "\u{202E}google".to_string(),
        page_size: 99,
        ..Fcitx5PinyinConfig::default()
    };
    let clean_fb = py_fallback.sanitized().ok();
    assert_eq!(
        clean_fb
            .as_ref()
            .map(|p| (p.cloud_backend.as_str(), p.page_size)),
        Some(("Baidu", 10))
    );
}

#[test]
fn promote_im_to_default_and_im_label_helpers_cover_edge_cases() {
    let mut empty: Vec<String> = Vec::new();
    promote_im_to_default(&mut empty, "pinyin");
    assert!(empty.is_empty());

    let mut ims = vec![
        "keyboard-us".to_string(),
        "keyboard-jp".to_string(),
        "pinyin".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut ims, "missing");
    assert_eq!(ims, vec!["keyboard-us", "keyboard-jp", "pinyin", "rime"]);

    promote_im_to_default(&mut ims, "keyboard-jp");
    assert_eq!(ims, vec!["keyboard-jp", "keyboard-us", "pinyin", "rime"]);

    promote_im_to_default(&mut ims, "rime");
    assert_eq!(ims, vec!["keyboard-jp", "keyboard-us", "rime", "pinyin"]);

    // When a non-keyboard IM precedes keyboard entries, promoting another inserts at index 0.
    let mut mixed = vec![
        "pinyin".to_string(),
        "keyboard-us".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut mixed, "rime");
    assert_eq!(mixed, vec!["rime", "pinyin", "keyboard-us"]);

    let available = vec![
        Fcitx5AvailableIm::keyboard_us(),
        Fcitx5AvailableIm {
            id: "pinyin".to_string(),
            name: "Pinyin".to_string(),
            name_zh_cn: Some("  拼音  ".to_string()),
            lang_code: "zh_CN".to_string(),
            addon: "pinyin".to_string(),
            icon: None,
        },
        Fcitx5AvailableIm {
            id: "rime".to_string(),
            name: "  Rime  ".to_string(),
            name_zh_cn: Some("   ".to_string()),
            lang_code: "zh".to_string(),
            addon: "rime".to_string(),
            icon: None,
        },
        Fcitx5AvailableIm {
            id: "custom-im".to_string(),
            name: "custom-im".to_string(),
            name_zh_cn: None,
            lang_code: String::new(),
            addon: String::new(),
            icon: None,
        },
        Fcitx5AvailableIm {
            id: "blank-name".to_string(),
            name: "   ".to_string(),
            name_zh_cn: None,
            lang_code: String::new(),
            addon: String::new(),
            icon: None,
        },
    ];

    assert_eq!(friendly_im_name("pinyin", &available, UiLocale::ZhCn), "拼音");
    assert_eq!(
        friendly_im_name("pinyin", &available, UiLocale::EnUs),
        "Pinyin"
    );
    assert_eq!(friendly_im_name("rime", &available, UiLocale::ZhCn), "Rime");
    assert_eq!(
        friendly_im_name("unknown-im", &available, UiLocale::ZhCn),
        "unknown-im"
    );

    assert_eq!(
        available_im_dropdown_label(&available[1], UiLocale::ZhCn),
        "拼音 (pinyin)"
    );
    assert_eq!(
        available_im_dropdown_label(&available[1], UiLocale::EnUs),
        "Pinyin (pinyin)"
    );
    assert_eq!(
        available_im_dropdown_label(&available[3], UiLocale::EnUs),
        "custom-im"
    );
    assert_eq!(
        available_im_dropdown_label(&available[4], UiLocale::ZhCn),
        "blank-name"
    );

    for loc in UiLocale::ALL {
        for installed in [false, true] {
            for is_rime in [false, true] {
                let cta = bundle_cta_label(installed, is_rime, loc);
                assert_eq!(validate_single_language_copy(loc, cta), Ok(()));
            }
        }
    }
    assert_eq!(
        bundle_cta_label(false, true, UiLocale::EnUs),
        bundle_cta_label(false, false, UiLocale::EnUs)
    );
}

#[test]
fn sanitize_tooltip_display_handles_all_65_controls_and_usize_max() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let wrapped = format!("x{ch}y");
        let expected = if ch.is_whitespace() { "x y" } else { "xy" };
        assert_eq!(sanitize_tooltip_display(&wrapped, 16), expected, "ch={ch:?}");
    }
    assert_eq!(seen, 65);
    assert_eq!(sanitize_tooltip_display("safe", usize::MAX), "safe");
}

#[test]
fn sanitize_tooltip_display_handles_combining_marks_and_zwj_emoji() {
    // Combining marks are preserved while ZWJ (U+200D) is stripped as an invisible control.
    assert_eq!(sanitize_tooltip_display("e\u{0301}x", 16), "e\u{0301}x");
    assert_eq!(
        sanitize_tooltip_display("👨\u{200D}💻 dev", 16),
        "👨‍💻 dev".replace('\u{200D}', "")
    );
    assert_eq!(sanitize_tooltip_display("مرحبا\u{202E} عالم", 16), "مرحبا عالم");
    assert_eq!(
        sanitize_tooltip_display("one   \t\n  two   three", 9),
        "one two…"
    );
}

#[test]
fn fcitx5_core_and_ui_config_edge_cases_for_length_and_unicode() {
    let exact_len_key = Fcitx5CoreConfig {
        trigger_keys: vec!["k".repeat(160)],
        ..Fcitx5CoreConfig::default()
    };
    assert!(exact_len_key.sanitized().is_ok());

    let bad_cr_font = Fcitx5UiConfig {
        font: "Noto\rSans 11".to_string(),
        ..Fcitx5UiConfig::default()
    };
    assert!(bad_cr_font.sanitized().is_err());

    let bad_nul_font = Fcitx5UiConfig {
        font: "Noto\0Sans 11".to_string(),
        ..Fcitx5UiConfig::default()
    };
    assert!(bad_nul_font.sanitized().is_err());

    let bad_bidi_font = Fcitx5UiConfig {
        font: "Noto\u{202E}Sans 11".to_string(),
        ..Fcitx5UiConfig::default()
    };
    assert!(bad_bidi_font.sanitized().is_err());

    let unicode_font = Fcitx5UiConfig {
        font: "  思源黑体 11  ".to_string(),
        ..Fcitx5UiConfig::default()
    };
    assert_eq!(
        unicode_font.sanitized().ok().map(|u| u.font),
        Some("思源黑体 11".to_string())
    );
}

#[test]
fn promote_im_to_default_handles_single_and_already_default_entries() {
    let mut single = vec!["pinyin".to_string()];
    promote_im_to_default(&mut single, "pinyin");
    assert_eq!(single, vec!["pinyin"]);

    let mut already_first_kb = vec!["keyboard-us".to_string(), "pinyin".to_string()];
    promote_im_to_default(&mut already_first_kb, "keyboard-us");
    assert_eq!(already_first_kb, vec!["keyboard-us", "pinyin"]);

    let mut already_first_im = vec![
        "keyboard-us".to_string(),
        "pinyin".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut already_first_im, "pinyin");
    assert_eq!(already_first_im, vec!["keyboard-us", "pinyin", "rime"]);
}
