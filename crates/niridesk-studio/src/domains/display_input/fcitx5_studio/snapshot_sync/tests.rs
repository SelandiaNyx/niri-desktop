//! Unit tests for `fcitx5_studio::snapshot_sync` display sanitization, formatters,
//! RAII re-entrancy guards, weak refresh hook lifecycle, and snapshot-apply helpers.
//!
//! - **Owns**: Display-free, deterministic pure-Rust edge-case tests with zero hardcoded host
//!   paths and zero environment mutation.
//! - **Does NOT own**: Live GTK widget tests (covered by domain-wide UI audits).

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5AvailableIm, Fcitx5CoreConfig};

use super::super::helpers::{
    CloudBackendChoice, TriggerHotkeyChoice, available_im_dropdown_label, friendly_im_name,
    promote_im_to_default,
};
use super::apply::resolve_theme_dropdown_options;
use super::sanitize::{
    MAX_ENV_PART_CHARS, MAX_ERROR_DISPLAY_CHARS, MAX_HERO_PART_CHARS, MAX_HOTKEY_DISPLAY_CHARS,
    MAX_IM_ID_CHARS, MAX_IM_LABEL_CHARS, MAX_THEME_LABEL_CHARS, format_hero_group_summary,
    format_im_update_error, format_session_env_summary, sanitize_fcitx5_display_text,
};
use super::weak_widgets::{GuardReset, WeakRefreshHook};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn sanitize_fcitx5_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let dirty = "  pinyin\u{202E}\u{0007}\r\n\t  cloud\u{2066}\u{200F}\u{061C}\u{001B}  mode  ";
    let clean = sanitize_fcitx5_display_text(dirty, 96);
    assert_eq!(clean, "pinyin cloud mode");
    assert!(!clean.chars().any(char::is_control));

    // Whitespace (\r, \n, \t) must collapse to single spaces BEFORE control filtering.
    assert_eq!(
        sanitize_fcitx5_display_text("line1\nline2\tcol\rend", 96),
        "line1 line2 col end"
    );

    // Trailing space before ellipsis must be trimmed so output never ends with " …".
    assert_eq!(sanitize_fcitx5_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_fcitx5_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_fcitx5_display_text("hello", 5), "hello");
    assert_eq!(sanitize_fcitx5_display_text("hello", 1), "…");
    assert_eq!(sanitize_fcitx5_display_text("hello", 0), "");
}

#[test]
fn sanitize_fcitx5_display_text_strips_all_17_bidi_and_c0_c1_controls() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("pin{ch}yin");
        assert_eq!(
            sanitize_fcitx5_display_text(&wrapped, MAX_IM_LABEL_CHARS),
            "pinyin",
            "failed to strip {ch:?}"
        );
        assert_eq!(
            sanitize_fcitx5_display_text(&ch.to_string(), MAX_IM_LABEL_CHARS),
            "",
            "standalone {ch:?} should collapse to empty"
        );
    }

    assert_eq!(
        sanitize_fcitx5_display_text("a\u{000B}b\u{000C}c\u{0085}d\u{00A0}e\u{3000}f", 64),
        "a b c d e f"
    );
    assert_eq!(
        sanitize_fcitx5_display_text("im\x00\x07\x1b\x7f\u{0080}\u{009F}ok", 64),
        "imok"
    );
    assert_eq!(sanitize_fcitx5_display_text("", 64), "");
    assert_eq!(
        sanitize_fcitx5_display_text(" \r\n\t\u{00A0}\u{3000}\u{202E}\u{2066}\u{FEFF}\x07 ", 64),
        ""
    );
}

#[test]
fn sanitize_fcitx5_display_text_respects_all_snapshot_char_caps_and_utf8_scalars() {
    assert_eq!(sanitize_fcitx5_display_text("拼", 1), "拼");
    assert_eq!(sanitize_fcitx5_display_text("拼\u{200B} ", 1), "拼");
    // '⌨️' is two Unicode scalars (U+2328 + U+FE0F); single-scalar emoji '📦' counts as one.
    assert_eq!(sanitize_fcitx5_display_text("⌨️é拼", 3), "⌨️…");
    assert_eq!(sanitize_fcitx5_display_text("📦é拼", 3), "📦é拼");
    assert_eq!(sanitize_fcitx5_display_text("📦é拼!", 3), "📦é…");

    for cap in [
        MAX_HERO_PART_CHARS,
        MAX_IM_LABEL_CHARS,
        MAX_IM_ID_CHARS,
        MAX_THEME_LABEL_CHARS,
        MAX_HOTKEY_DISPLAY_CHARS,
        MAX_ENV_PART_CHARS,
        MAX_ERROR_DISPLAY_CHARS,
    ] {
        let exact = "k".repeat(cap);
        assert_eq!(sanitize_fcitx5_display_text(&exact, cap), exact);

        let long_cjk = "拼".repeat(cap + 5);
        let cut = sanitize_fcitx5_display_text(&long_cjk, cap);
        assert_eq!(cut.chars().count(), cap);
        assert!(cut.ends_with('…'));

        let spaced = format!("{} tail", "m".repeat(cap - 2));
        let cut_spaced = sanitize_fcitx5_display_text(&spaced, cap);
        assert_eq!(cut_spaced, format!("{}…", "m".repeat(cap - 2)));
        assert!(!cut_spaced.ends_with(" …"));
    }
}

#[test]
fn hero_env_and_error_formatters_sanitize_values_and_preserve_clean_defaults() {
    assert_eq!(
        format_hero_group_summary(
            Some("\u{202E}\n\t"),
            Some(" us\u{0007}\tdvorak "),
            Some("rime\u{2066}\u{001B}"),
        ),
        "Default (us dvorak) · rime"
    );
    assert_eq!(
        format_hero_group_summary(None, None, None),
        "Default (us) · -"
    );

    assert_eq!(
        format_session_env_summary(None, None, None),
        "Wayland text-input-v3"
    );
    assert_eq!(
        format_session_env_summary(Some("@im=fcitx\u{202E}\n"), None, Some("fcitx\twayland")),
        "XMODIFIERS=@im=fcitx · QT_IM_MODULE=fcitx wayland"
    );

    for loc in UiLocale::ALL {
        let prefix = format_im_update_error("", loc);
        assert_eq!(validate_single_language_copy(loc, &prefix), Ok(()));
        let msg = format_im_update_error("bad\u{202E}\nprofile\u{0007}", loc);
        assert!(!msg.contains('\n'));
        assert!(!msg.contains('\u{202E}'));
        assert!(!msg.contains('\u{0007}'));
        assert!(msg.ends_with("bad profile"));
    }
}

#[test]
fn format_hero_group_summary_defaults_each_slot_independently_and_truncates_overlong_tokens() {
    let invisible = "  \r\n\t\x07\u{202E}\u{200B}\u{FEFF}  ";
    for blank in [None, Some(""), Some("   \t  "), Some(invisible)] {
        assert_eq!(
            format_hero_group_summary(blank, Some("jp"), Some("mozc")),
            "Default (jp) · mozc"
        );
        assert_eq!(
            format_hero_group_summary(Some("Work"), blank, Some("pinyin")),
            "Work (us) · pinyin"
        );
        assert_eq!(
            format_hero_group_summary(Some("Work"), Some("colemak"), blank),
            "Work (colemak) · -"
        );
    }

    let long_grp = format!("{} extra", "G".repeat(MAX_HERO_PART_CHARS - 2));
    let long_lay = "L".repeat(MAX_HERO_PART_CHARS + 10);
    let long_im = "拼".repeat(MAX_HERO_PART_CHARS + 5);
    let expected = format!(
        "{}… ({}…) · {}…",
        "G".repeat(MAX_HERO_PART_CHARS - 2),
        "L".repeat(MAX_HERO_PART_CHARS - 1),
        "拼".repeat(MAX_HERO_PART_CHARS - 1),
    );
    assert_eq!(
        format_hero_group_summary(Some(&long_grp), Some(&long_lay), Some(&long_im)),
        expected
    );
}

#[test]
fn format_session_env_summary_covers_all_eight_presence_combinations() {
    for has_x in [false, true] {
        for has_g in [false, true] {
            for has_q in [false, true] {
                let x = has_x.then_some("@im=fcitx");
                let g = has_g.then_some("fcitx");
                let q = has_q.then_some("fcitx");
                let actual = format_session_env_summary(x, g, q);

                let mut expected = Vec::new();
                if has_x {
                    expected.push("XMODIFIERS=@im=fcitx");
                }
                if has_g {
                    expected.push("GTK_IM_MODULE=fcitx");
                }
                if has_q {
                    expected.push("QT_IM_MODULE=fcitx");
                }
                let expected_str = if expected.is_empty() {
                    "Wayland text-input-v3".to_string()
                } else {
                    expected.join(" · ")
                };
                assert_eq!(actual, expected_str);
            }
        }
    }
}

#[test]
fn format_session_env_summary_bounds_values_and_omits_empty_after_sanitize() {
    let long_x = format!("{} tail", "X".repeat(MAX_ENV_PART_CHARS - 2));
    let long_g = "G".repeat(MAX_ENV_PART_CHARS + 20);
    let out = format_session_env_summary(Some(&long_x), Some(&long_g), None);
    let expected = format!(
        "XMODIFIERS={}… · GTK_IM_MODULE={}…",
        "X".repeat(MAX_ENV_PART_CHARS - 2),
        "G".repeat(MAX_ENV_PART_CHARS - 1),
    );
    assert_eq!(out, expected);

    // Values that are empty or collapse to empty after sanitization must be omitted so we never
    // emit bare `NAME=` entries, falling back to Wayland text-input-v3 when none remain.
    assert_eq!(
        format_session_env_summary(Some(""), Some("  \u{202E}\n\x07  "), None),
        "Wayland text-input-v3"
    );
    assert_eq!(
        format_session_env_summary(Some(""), Some("\u{200B}"), Some("\t\r\n")),
        "Wayland text-input-v3"
    );
    assert_eq!(
        format_session_env_summary(Some("  \u{202E}\n\x07  "), Some("fcitx"), Some("")),
        "GTK_IM_MODULE=fcitx"
    );
}

#[test]
fn format_im_update_error_handles_empty_invisible_and_overlong_messages() {
    let invisible = " \r\n\t\x00\x07\x1b\u{202E}\u{2066}\u{FEFF} ";
    let long_ascii = format!("{} tail", "e".repeat(MAX_ERROR_DISPLAY_CHARS + 30));
    let space_cut = format!("{} after", "s".repeat(MAX_ERROR_DISPLAY_CHARS - 2));
    let long_cjk = "错".repeat(MAX_ERROR_DISPLAY_CHARS + 12);

    for loc in UiLocale::ALL {
        let prefix = format_im_update_error("", loc);
        assert_eq!(validate_single_language_copy(loc, &prefix), Ok(()));
        assert_eq!(format_im_update_error(invisible, loc), prefix);

        let cut = format_im_update_error(&long_ascii, loc);
        let body = cut.strip_prefix(prefix.as_str()).unwrap();
        assert_eq!(body.chars().count(), MAX_ERROR_DISPLAY_CHARS);
        assert!(body.ends_with('…'));
        assert!(!body.ends_with(" …"));

        let spaced = format_im_update_error(&space_cut, loc);
        let spaced_body = spaced.strip_prefix(prefix.as_str()).unwrap();
        assert_eq!(
            spaced_body,
            format!("{}…", "s".repeat(MAX_ERROR_DISPLAY_CHARS - 2))
        );

        let cjk = format_im_update_error(&long_cjk, loc);
        let cjk_body = cjk.strip_prefix(prefix.as_str()).unwrap();
        assert_eq!(cjk_body.chars().count(), MAX_ERROR_DISPLAY_CHARS);
        assert!(cjk_body.ends_with('…'));
        if loc.is_zh() {
            assert_eq!(validate_single_language_copy(loc, &cjk), Ok(()));
        } else {
            assert_eq!(validate_single_language_copy(loc, &cut), Ok(()));
        }
    }
}

#[test]
fn guard_reset_sets_flag_on_enter_and_resets_on_drop_or_panic() {
    let flag = Rc::new(Cell::new(false));
    {
        let _guard = GuardReset::enter(&flag);
        assert!(flag.get());
    }
    assert!(!flag.get());

    // Reusable across sequential calls.
    {
        let _guard = GuardReset::enter(&flag);
        assert!(flag.get());
    }
    assert!(!flag.get());

    // Must reset even if a panic unwinds out of the guarded scope.
    let panic_res = catch_unwind(AssertUnwindSafe(|| {
        let _guard = GuardReset::enter(&flag);
        assert!(flag.get());
        panic!("simulated snapshot failure");
    }));
    assert!(panic_res.is_err());
    assert!(!flag.get());

    // Nested GuardReset restores the previous value on drop, preserving the outer guard's
    // active state across both normal scope exit and inner panics.
    {
        let _outer = GuardReset::enter(&flag);
        assert!(flag.get());
        {
            let _inner = GuardReset::enter(&flag);
            assert!(flag.get());
        }
        assert!(flag.get());

        let inner_panic = catch_unwind(AssertUnwindSafe(|| {
            let _inner = GuardReset::enter(&flag);
            assert!(flag.get());
            panic!("simulated nested failure");
        }));
        assert!(inner_panic.is_err());
        assert!(flag.get());
    }
    assert!(!flag.get());

    // Pre-set true flag must also be restored to true rather than cleared unconditionally.
    flag.set(true);
    {
        let _guard = GuardReset::enter(&flag);
        assert!(flag.get());
    }
    assert!(flag.get());
    flag.set(false);
}

#[test]
fn resolve_theme_dropdown_options_trims_consistently_without_duplicates() {
    let base = vec!["default".to_string(), "niridesk".to_string()];

    // Whitespace-padded match must select the existing entry without inserting a duplicate.
    assert_eq!(
        resolve_theme_dropdown_options(base.clone(), "  niridesk\t "),
        (base.clone(), 1)
    );

    // Whitespace-padded custom theme must be inserted trimmed at index 0.
    assert_eq!(
        resolve_theme_dropdown_options(base.clone(), "  my-custom  "),
        (
            vec![
                "my-custom".to_string(),
                "default".to_string(),
                "niridesk".to_string(),
            ],
            0
        )
    );

    // Empty or whitespace-only active themes leave the discovered list untouched.
    assert_eq!(
        resolve_theme_dropdown_options(base.clone(), ""),
        (base.clone(), 0)
    );
    assert_eq!(
        resolve_theme_dropdown_options(base.clone(), " \t\n "),
        (base.clone(), 0)
    );

    // Exact match selects existing entry in place.
    assert_eq!(
        resolve_theme_dropdown_options(base.clone(), "default"),
        (base, 0)
    );

    // Empty discovered list behavior.
    assert_eq!(
        resolve_theme_dropdown_options(Vec::new(), "  custom  "),
        (vec!["custom".to_string()], 0)
    );
    assert_eq!(
        resolve_theme_dropdown_options(Vec::new(), "   "),
        (Vec::new(), 0)
    );
}

#[test]
fn weak_refresh_hook_releases_without_retaining_strong_cycles() {
    let calls = Rc::new(Cell::new(0_usize));
    type RefreshHookSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let hook_slot: RefreshHookSlot = Rc::new(RefCell::new(None));
    let weak_hook: WeakRefreshHook = Rc::downgrade(&hook_slot);

    // Empty slot upgrades to Rc with None.
    assert!(
        weak_hook
            .upgrade()
            .and_then(|s| s.borrow().clone())
            .is_none()
    );

    // Install a closure that only retains WeakRefreshHook (mirrors snapshot_sync wiring).
    {
        let calls_c = Rc::clone(&calls);
        let weak_self = weak_hook.clone();
        let cb: Rc<dyn Fn()> = Rc::new(move || {
            let _ = weak_self.upgrade();
            calls_c.set(calls_c.get() + 1);
        });
        *hook_slot.borrow_mut() = Some(cb);
    }

    assert_eq!(Rc::strong_count(&hook_slot), 1);
    if let Some(rf) = weak_hook.upgrade().and_then(|s| s.borrow().clone()) {
        rf();
    }
    assert_eq!(calls.get(), 1);

    // Simulating card destroy: clearing slot and dropping strong owner leaves weak dead.
    hook_slot.borrow_mut().take();
    drop(hook_slot);
    assert!(weak_hook.upgrade().is_none());
}

#[test]
fn snapshot_apply_helpers_handle_hotkeys_cloud_backends_and_im_edge_cases() {
    // TriggerHotkeyChoice: empty list defaults cleanly; custom hotkey sanitizes cleanly.
    let mut core = Fcitx5CoreConfig {
        trigger_keys: Vec::new(),
        ..Fcitx5CoreConfig::default()
    };
    assert_eq!(
        TriggerHotkeyChoice::from_core(&core),
        (TriggerHotkeyChoice::CtrlSpace, None)
    );
    let custom_raw = format!("Control+Alt+Space\u{202E}\n{}", "x".repeat(80));
    core.trigger_keys = vec![custom_raw];
    let (choice, custom) = TriggerHotkeyChoice::from_core(&core);
    assert_eq!(choice, TriggerHotkeyChoice::CtrlSpace);
    let clean_hk = sanitize_fcitx5_display_text(&custom.unwrap(), MAX_HOTKEY_DISPLAY_CHARS);
    assert_eq!(clean_hk.chars().count(), MAX_HOTKEY_DISPLAY_CHARS);
    assert!(clean_hk.ends_with('…'));
    assert!(!clean_hk.contains('\u{202E}'));
    assert!(!clean_hk.contains('\n'));

    // CloudBackendChoice: case-insensitive trimming without guessing the provider.
    assert_eq!(
        CloudBackendChoice::from_raw("  google  "),
        CloudBackendChoice::Google
    );
    assert_eq!(
        CloudBackendChoice::from_raw("GoogleCN"),
        CloudBackendChoice::GoogleCn
    );
    assert_eq!(
        CloudBackendChoice::from_raw(" baidu "),
        CloudBackendChoice::Baidu
    );
    assert_eq!(
        CloudBackendChoice::from_raw("unknown-provider"),
        CloudBackendChoice::Custom
    );

    // promote_im_to_default edge cases.
    let mut missing = vec!["keyboard-us".to_string(), "pinyin".to_string()];
    promote_im_to_default(&mut missing, "nonexistent");
    assert_eq!(missing, vec!["keyboard-us", "pinyin"]);

    let mut keyboards_only = vec!["keyboard-us".to_string(), "keyboard-jp".to_string()];
    promote_im_to_default(&mut keyboards_only, "keyboard-jp");
    assert_eq!(keyboards_only, vec!["keyboard-jp", "keyboard-us"]);

    let mut single = vec!["pinyin".to_string()];
    promote_im_to_default(&mut single, "pinyin");
    assert_eq!(single, vec!["pinyin"]);

    let mut mixed = vec![
        "pinyin".to_string(),
        "keyboard-us".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut mixed, "rime");
    assert_eq!(mixed, vec!["rime", "pinyin", "keyboard-us"]);

    // friendly_im_name & available_im_dropdown_label fallback and label dedup.
    let available = vec![
        Fcitx5AvailableIm {
            id: "rime".to_string(),
            name: "Rime".to_string(),
            name_zh_cn: Some("  ".to_string()),
            lang_code: "zh".to_string(),
            addon: "rime".to_string(),
            icon: None,
        },
        Fcitx5AvailableIm {
            id: "pinyin".to_string(),
            name: "pinyin".to_string(),
            name_zh_cn: None,
            lang_code: "zh".to_string(),
            addon: "pinyin".to_string(),
            icon: Some("fcitx-pinyin".to_string()),
        },
        Fcitx5AvailableIm {
            id: "spoof-im".to_string(),
            name: "Fake\u{202E}\nName".to_string(),
            name_zh_cn: Some("拼音\u{202E}\t输入".to_string()),
            lang_code: "zh".to_string(),
            addon: "pinyin".to_string(),
            icon: None,
        },
    ];
    assert_eq!(friendly_im_name("rime", &available, UiLocale::ZhCn), "Rime");
    assert_eq!(
        friendly_im_name("unknown", &available, UiLocale::EnUs),
        "unknown"
    );
    assert_eq!(
        available_im_dropdown_label(&available[1], UiLocale::EnUs),
        "pinyin"
    );
    let raw_lbl = available_im_dropdown_label(&available[2], UiLocale::ZhCn);
    assert_eq!(
        sanitize_fcitx5_display_text(&raw_lbl, MAX_IM_LABEL_CHARS),
        "拼音 输入 (spoof-im)"
    );
}
