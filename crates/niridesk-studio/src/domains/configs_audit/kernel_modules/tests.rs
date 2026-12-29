//! Module identities and user-environment status copy. Adversarial text
//! must not reach visible labels. Memory and package tests live by the cards.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::KernelModuleState;

use super::helpers::{
    MAX_RENDERED_MODULES, format_loaded_modules_badge, format_module_state_badge,
};
use super::user_env_card::format_user_env_count_badge;
use crate::domains::BadgeKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn assert_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "single-language copy violation for {loc:?}: {text:?}"
    );
}

#[test]
fn user_env_card_copy_passes_strict_single_language_audit() {
    for loc in UiLocale::ALL {
        for count in [0, 3] {
            assert_single_language(loc, &format_user_env_count_badge(count, loc));
        }
        for s in [
            tr(loc, "用户会话环境变量", "Session Environment Variables"),
            tr(
                loc,
                "为桌面登录后的所有程序统一设置全局运行参数（如默认编辑器、游戏或软件的 Wayland 兼容开关）；日常保持默认即可，有调优需求时可点击下方预设一键填入。",
                "Set global login variables inherited by desktop apps (such as default editor or Wayland compatibility flags for games and apps). Leave empty for normal use, or click a preset below when needed.",
            ),
            tr(
                loc,
                "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
            ),
            tr(
                loc,
                "变量值无效：不能为空且禁止包含换行符或控制字符。",
                "Invalid value: must be non-empty without newlines or control chars.",
            ),
        ] {
            assert_single_language(loc, s);
        }
    }
}

#[test]
fn format_loaded_modules_badge_handles_zero_cap_and_max_counts() {
    assert_eq!(MAX_RENDERED_MODULES, 120);
    for count in [0, 1, MAX_RENDERED_MODULES, usize::MAX] {
        let zh = format_loaded_modules_badge(count, UiLocale::ZhCn);
        let en = format_loaded_modules_badge(count, UiLocale::EnUs);
        assert_eq!(zh, format!("已加载 {count} 个"));
        assert_eq!(en, format!("{count} Loaded"));
        assert_single_language(UiLocale::ZhCn, &zh);
        assert_single_language(UiLocale::EnUs, &en);
    }
}

#[test]
fn format_module_state_badge_covers_all_variants_and_hides_unknown_payload() {
    let cases = [
        (KernelModuleState::Live, "运行中", "Live", BadgeKind::Ok),
        (
            KernelModuleState::Loading,
            "加载中",
            "Loading",
            BadgeKind::Accent,
        ),
        (
            KernelModuleState::Unloading,
            "卸载中",
            "Unloading",
            BadgeKind::Warn,
        ),
        (
            KernelModuleState::Unknown(String::new()),
            "未知",
            "Unknown",
            BadgeKind::Neutral,
        ),
        (
            KernelModuleState::Unknown("Live\u{202E}\n\x07payload".to_string()),
            "未知",
            "Unknown",
            BadgeKind::Neutral,
        ),
        (
            KernelModuleState::Unknown("x".repeat(512)),
            "未知",
            "Unknown",
            BadgeKind::Neutral,
        ),
    ];
    for (state, zh_lbl, en_lbl, kind) in cases {
        let zh = format_module_state_badge(&state, UiLocale::ZhCn);
        let en = format_module_state_badge(&state, UiLocale::EnUs);
        assert_eq!(zh, (zh_lbl, kind));
        assert_eq!(en, (en_lbl, kind));
        assert_single_language(UiLocale::ZhCn, zh.0);
        assert_single_language(UiLocale::EnUs, en.0);
    }
}

#[test]
fn module_state_and_loaded_badge_boundaries_hide_hostile_payloads() {
    let mut hostile = String::from("Live");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(all_65_controls());
    hostile.extend(ALL_18_UNICODE_WS);
    hostile.push_str("INJECTED");

    let state = KernelModuleState::Unknown(hostile);
    let zh = format_module_state_badge(&state, UiLocale::ZhCn);
    let en = format_module_state_badge(&state, UiLocale::EnUs);
    assert_eq!(zh, ("未知", BadgeKind::Neutral));
    assert_eq!(en, ("Unknown", BadgeKind::Neutral));
    assert_single_language(UiLocale::ZhCn, zh.0);
    assert_single_language(UiLocale::EnUs, en.0);

    for count in [
        0,
        1,
        MAX_RENDERED_MODULES - 1,
        MAX_RENDERED_MODULES,
        MAX_RENDERED_MODULES + 1,
        usize::MAX,
    ] {
        let zh_badge = format_loaded_modules_badge(count, UiLocale::ZhCn);
        let en_badge = format_loaded_modules_badge(count, UiLocale::EnUs);
        assert_single_language(UiLocale::ZhCn, &zh_badge);
        assert_single_language(UiLocale::EnUs, &en_badge);
    }
}

#[test]
fn module_actions_reject_unknown_identity_instead_of_sanitizing_to_a_real_target() {
    use niridesk_sys::ModulePolicy;
    let policy = ModulePolicy::Load;
    let original = "nt_sync\n# 手写\nSND-HDA-INTEL\n";
    for ch in all_65_controls()
        .chain(ALL_17_BIDI)
        .chain(ALL_18_UNICODE_WS)
    {
        let spoof = format!("nt{ch}_sync");
        assert!(policy.patch(original, &spoof, false).is_err(), "{ch:?}");
        assert!(policy.patch(original, &spoof, true).is_err(), "{ch:?}");
    }
    assert!(policy.patch(original, "NT-SYNC", false).is_err());
    assert_eq!(
        policy.patch(original, "nt-sync", false).unwrap(),
        "# 手写\nSND-HDA-INTEL\n"
    );
    assert!(policy.patch(original, "", false).is_err());
    assert!(policy.patch(original, "", true).is_err());
}
