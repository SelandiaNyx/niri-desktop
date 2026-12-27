//! Unit tests for `configs_audit::kernel_modules`.
//!
//! What this file owns: pure headless tests for shared `helpers.rs` badge/readout/confirm-body
//! formatters, module-list normalization/toggle invariants, and strict single-language copy audits.
//! What this file does NOT own: GTK widget tests, `tunables_card::clamp_parallel_downloads`,
//! `actions_wire::messages`, `modules_card::view_build`, or `user_env_card` internal helpers.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModuleState, KernelTunablesSnapshot, THP_TMPFILES_PATH};

use super::helpers::{
    MAX_RENDERED_MODULES, contains_module_norm, format_loaded_modules_badge,
    format_module_state_badge, format_thp_confirm_body, format_vm_readout, thp_badge_copy,
    thp_mode_label, toggle_module_in_list,
};
use super::user_env_card::format_user_env_count_badge;
use crate::domains::BadgeKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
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
        for mode in ["madvise", "always", "never"] {
            let body = format_thp_confirm_body(mode, loc);
            assert_single_language(loc, &body);
            assert!(body.contains(THP_TMPFILES_PATH));
            if loc.is_zh() {
                assert!(body.contains(thp_mode_label(mode, loc)));
            } else {
                assert!(body.contains(mode));
            }
        }
    }
}

#[test]
fn thp_mode_label_and_badge_copy_cover_valid_invalid_and_bidi_tokens() {
    let valid_cases = [
        ("madvise", "按需推荐", "madvise", "透明大页：按需推荐", "THP: madvise", BadgeKind::Ok),
        ("always", "全局常开", "always", "透明大页：全局常开", "THP: always", BadgeKind::Warn),
        ("never", "已关闭", "never", "透明大页：已关闭", "THP: never", BadgeKind::Neutral),
    ];
    for (mode, zh_lbl, en_lbl, zh_badge, en_badge, kind) in valid_cases {
        assert_eq!(thp_mode_label(mode, UiLocale::ZhCn), zh_lbl);
        assert_eq!(thp_mode_label(mode, UiLocale::EnUs), en_lbl);
        assert_eq!(thp_badge_copy(mode, UiLocale::ZhCn), (zh_badge, kind));
        assert_eq!(thp_badge_copy(mode, UiLocale::EnUs), (en_badge, kind));
        assert_single_language(UiLocale::ZhCn, zh_lbl);
        assert_single_language(UiLocale::EnUs, en_lbl);
        assert_single_language(UiLocale::ZhCn, zh_badge);
        assert_single_language(UiLocale::EnUs, en_badge);
    }

    let invalid_modes = [
        "",
        "   \t\r\n",
        " madvise ",
        "Madvise",
        "ALWAYS",
        "Never",
        "defer+madvise",
        "unavailable",
        "madvise\n",
        "always\0",
        "never\x1b[31m",
        "bogus",
    ];
    for bad in invalid_modes {
        assert_eq!(thp_mode_label(bad, UiLocale::ZhCn), "未知");
        assert_eq!(thp_mode_label(bad, UiLocale::EnUs), "unknown");
        assert_eq!(
            thp_badge_copy(bad, UiLocale::ZhCn),
            ("透明大页：未启用", BadgeKind::Neutral)
        );
        assert_eq!(
            thp_badge_copy(bad, UiLocale::EnUs),
            ("THP: unavailable", BadgeKind::Neutral)
        );
    }
    for ch in ALL_17_BIDI {
        let spoofed = format!("madvise{ch}");
        assert_eq!(thp_mode_label(&spoofed, UiLocale::ZhCn), "未知");
        assert_eq!(thp_mode_label(&spoofed, UiLocale::EnUs), "unknown");
        assert_eq!(
            thp_badge_copy(&spoofed, UiLocale::ZhCn),
            ("透明大页：未启用", BadgeKind::Neutral)
        );
        assert_eq!(
            thp_badge_copy(&spoofed, UiLocale::EnUs),
            ("THP: unavailable", BadgeKind::Neutral)
        );
    }
    assert_single_language(UiLocale::ZhCn, thp_mode_label("unknown", UiLocale::ZhCn));
    assert_single_language(UiLocale::EnUs, thp_mode_label("unknown", UiLocale::EnUs));
    assert_single_language(UiLocale::ZhCn, thp_badge_copy("unknown", UiLocale::ZhCn).0);
    assert_single_language(UiLocale::EnUs, thp_badge_copy("unknown", UiLocale::EnUs).0);
}

#[test]
fn format_thp_confirm_body_covers_known_unknown_and_bidi_modes_per_locale() {
    let expected_zh = |label: &str| {
        format!(
            "将向 {THP_TMPFILES_PATH} 写入透明大页“{label}”策略并立即刷新生效，系统会先自动备份原有配置。是否继续？"
        )
    };
    let expected_en = |label: &str| {
        format!(
            "Write THP mode \"{label}\" to {THP_TMPFILES_PATH} and apply Transparent Huge Pages policy immediately via Polkit? A backup will be saved first."
        )
    };

    for (mode, zh_lbl, en_lbl) in [
        ("madvise", "按需推荐", "madvise"),
        ("always", "全局常开", "always"),
        ("never", "已关闭", "never"),
    ] {
        let zh = format_thp_confirm_body(mode, UiLocale::ZhCn);
        let en = format_thp_confirm_body(mode, UiLocale::EnUs);
        assert_eq!(zh, expected_zh(zh_lbl));
        assert_eq!(en, expected_en(en_lbl));
        assert_single_language(UiLocale::ZhCn, &zh);
        assert_single_language(UiLocale::EnUs, &en);
    }

    let safe_zh = expected_zh("未知");
    let safe_en = expected_en("unknown");
    assert_single_language(UiLocale::ZhCn, &safe_zh);
    assert_single_language(UiLocale::EnUs, &safe_en);

    let untrusted = [
        "",
        "   ",
        "bogus",
        "Madvise",
        "ALWAYS",
        " madvise ",
        "defer+madvise",
        "madvise\u{202E}",
        "always\n\x07",
        "never\r\nFAKE_LINE",
        "madvise\" --evil\n\x1b[31mINJECTED",
        "never\0null-tail",
        "自定义中文注入",
        "raw-english-payload",
    ];
    for bad in untrusted {
        assert_eq!(format_thp_confirm_body(bad, UiLocale::ZhCn), safe_zh);
        assert_eq!(format_thp_confirm_body(bad, UiLocale::EnUs), safe_en);
    }

    for ch in ALL_17_BIDI {
        for spoofed in [
            format!("{ch}madvise"),
            format!("mad{ch}vise"),
            format!("always{ch}"),
            format!("never{ch}INJECT"),
        ] {
            let zh = format_thp_confirm_body(&spoofed, UiLocale::ZhCn);
            let en = format_thp_confirm_body(&spoofed, UiLocale::EnUs);
            assert_eq!(zh, safe_zh);
            assert_eq!(en, safe_en);
            assert!(!zh.contains(ch));
            assert!(!en.contains(ch));
        }
    }
}

#[test]
fn format_vm_readout_handles_all_none_mixed_and_numeric_bounds() {
    let default_snap = KernelTunablesSnapshot::default();
    let zh_none = format_vm_readout(&default_snap, UiLocale::ZhCn);
    let en_none = format_vm_readout(&default_snap, UiLocale::EnUs);
    assert_eq!(
        zh_none,
        "当前生效：vm.swappiness 未知，vm.max_map_count 未知，vm.vfs_cache_pressure 未知"
    );
    assert_eq!(
        en_none,
        "Active: vm.swappiness=unknown · vm.max_map_count=unknown · vm.vfs_cache_pressure=unknown"
    );
    assert_single_language(UiLocale::ZhCn, &zh_none);
    assert_single_language(UiLocale::EnUs, &en_none);

    let gaming = KernelTunablesSnapshot {
        thp_enabled: "\u{202E}bad\n\x07".to_string(),
        thp_defrag: "\x1b[31mbad".to_string(),
        vm_swappiness: Some(60),
        vm_max_map_count: Some(1_048_576),
        vm_vfs_cache_pressure: Some(50),
        pacman_parallel_downloads: None,
        pacman_color_enabled: false,
    };
    let zh_gaming = format_vm_readout(&gaming, UiLocale::ZhCn);
    let en_gaming = format_vm_readout(&gaming, UiLocale::EnUs);
    assert_eq!(
        zh_gaming,
        "当前生效：vm.swappiness 60，vm.max_map_count 1048576，vm.vfs_cache_pressure 50"
    );
    assert_eq!(
        en_gaming,
        "Active: vm.swappiness=60 · vm.max_map_count=1048576 · vm.vfs_cache_pressure=50"
    );
    assert!(!zh_gaming.contains('\u{202E}') && !en_gaming.contains('\x1b'));
    assert_single_language(UiLocale::ZhCn, &zh_gaming);
    assert_single_language(UiLocale::EnUs, &en_gaming);

    let mixed = KernelTunablesSnapshot {
        vm_swappiness: Some(0),
        vm_max_map_count: None,
        vm_vfs_cache_pressure: Some(100),
        ..KernelTunablesSnapshot::default()
    };
    assert_eq!(
        format_vm_readout(&mixed, UiLocale::ZhCn),
        "当前生效：vm.swappiness 0，vm.max_map_count 未知，vm.vfs_cache_pressure 100"
    );
    assert_eq!(
        format_vm_readout(&mixed, UiLocale::EnUs),
        "Active: vm.swappiness=0 · vm.max_map_count=unknown · vm.vfs_cache_pressure=100"
    );

    let max_snap = KernelTunablesSnapshot {
        vm_swappiness: Some(u32::MAX),
        vm_max_map_count: Some(u64::MAX),
        vm_vfs_cache_pressure: Some(u32::MAX),
        ..KernelTunablesSnapshot::default()
    };
    assert_eq!(
        format_vm_readout(&max_snap, UiLocale::ZhCn),
        format!(
            "当前生效：vm.swappiness {}，vm.max_map_count {}，vm.vfs_cache_pressure {}",
            u32::MAX,
            u64::MAX,
            u32::MAX
        )
    );
    assert_eq!(
        format_vm_readout(&max_snap, UiLocale::EnUs),
        format!(
            "Active: vm.swappiness={} · vm.max_map_count={} · vm.vfs_cache_pressure={}",
            u32::MAX,
            u64::MAX,
            u32::MAX
        )
    );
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
        (KernelModuleState::Loading, "加载中", "Loading", BadgeKind::Accent),
        (KernelModuleState::Unloading, "卸载中", "Unloading", BadgeKind::Warn),
        (KernelModuleState::Unknown(String::new()), "未知", "Unknown", BadgeKind::Neutral),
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
fn contains_module_norm_normalizes_case_separators_and_whitespace() {
    assert!(!contains_module_norm(&[], "ntsync"));
    assert!(!contains_module_norm(&[], ""));

    let list = vec![
        "SND-HDA-INTEL".to_string(),
        "  nt_sync\t\n".to_string(),
        "nvidia_drm".to_string(),
    ];
    assert!(contains_module_norm(&list, "snd_hda_intel"));
    assert!(contains_module_norm(&list, "  Nt-Sync "));
    assert!(contains_module_norm(&list, "NVIDIA-DRM"));
    assert!(!contains_module_norm(&list, "snd"));
    assert!(!contains_module_norm(&list, "ntsync2"));
    assert!(!contains_module_norm(&list, "drm"));
    assert!(!contains_module_norm(&list, ""));
    assert!(!contains_module_norm(&list, "   \t"));

    // Bidi and control chars are NOT stripped by `contains_module_norm`.
    assert!(!contains_module_norm(&list, "nt_sync\u{202E}"));
    assert!(!contains_module_norm(&list, "\u{200B}nt_sync"));
    assert!(!contains_module_norm(&list, "nt_sync\x07"));
    let bidi_list = vec!["ntsync\u{202E}".to_string(), "   ".to_string()];
    assert!(!contains_module_norm(&bidi_list, "ntsync"));
    assert!(contains_module_norm(&bidi_list, ""));
}

#[test]
fn toggle_module_in_list_deduplicates_and_preserves_unrelated_order() {
    assert_eq!(
        toggle_module_in_list(&[], "  nt-sync \t", true),
        vec!["nt-sync".to_string()]
    );
    assert!(toggle_module_in_list(&[], "ntsync", false).is_empty());

    let list = vec![
        "ext4".to_string(),
        "nt_sync".to_string(),
        "btrfs".to_string(),
        "  NT-SYNC ".to_string(),
    ];

    let added = toggle_module_in_list(&list, "  nt-sync\t", true);
    assert_eq!(added, vec!["ext4", "btrfs", "nt-sync"]);
    // Repeated add is idempotent.
    assert_eq!(toggle_module_in_list(&added, "nt-sync", true), added);

    let removed = toggle_module_in_list(&list, "NtSync", false);
    assert_eq!(removed, list);
    let removed_norm = toggle_module_in_list(&list, "NT-SYNC", false);
    assert_eq!(removed_norm, vec!["ext4", "btrfs"]);

    // Bidi-contaminated removal target must not delete the clean entry.
    assert_eq!(
        toggle_module_in_list(&added, "nt-sync\u{202E}", false),
        added
    );

    // Removing then re-adding restores membership without duplicates.
    let readded = toggle_module_in_list(&removed_norm, "nt_sync", true);
    assert_eq!(readded, vec!["ext4", "btrfs", "nt_sync"]);
    assert!(contains_module_norm(&readded, "nt-sync"));
}

#[test]
fn thp_helpers_reject_all_65_controls_17_bidi_and_18_unicode_ws() {
    let safe_zh = format_thp_confirm_body("unknown", UiLocale::ZhCn);
    let safe_en = format_thp_confirm_body("unknown", UiLocale::EnUs);
    assert_single_language(UiLocale::ZhCn, &safe_zh);
    assert_single_language(UiLocale::EnUs, &safe_en);

    let mut ctrl_count = 0usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        for spoofed in [
            format!("{ch}madvise"),
            format!("always{ch}"),
            format!("nev{ch}er"),
        ] {
            assert_eq!(thp_mode_label(&spoofed, UiLocale::ZhCn), "未知");
            assert_eq!(thp_mode_label(&spoofed, UiLocale::EnUs), "unknown");
            assert_eq!(
                thp_badge_copy(&spoofed, UiLocale::ZhCn),
                ("透明大页：未启用", BadgeKind::Neutral)
            );
            assert_eq!(
                thp_badge_copy(&spoofed, UiLocale::EnUs),
                ("THP: unavailable", BadgeKind::Neutral)
            );
            let zh_body = format_thp_confirm_body(&spoofed, UiLocale::ZhCn);
            let en_body = format_thp_confirm_body(&spoofed, UiLocale::EnUs);
            assert_eq!(zh_body, safe_zh);
            assert_eq!(en_body, safe_en);
            assert!(!zh_body.contains(ch) && !en_body.contains(ch));
        }
    }
    assert_eq!(ctrl_count, 65);

    for ch in ALL_18_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control() && !ch.is_ascii(), "bad ws {ch:?}");
        for spoofed in [
            format!("{ch}madvise"),
            format!("madvise{ch}"),
            format!("mad{ch}vise"),
        ] {
            assert_eq!(thp_mode_label(&spoofed, UiLocale::ZhCn), "未知");
            assert_eq!(thp_mode_label(&spoofed, UiLocale::EnUs), "unknown");
            assert_eq!(
                thp_badge_copy(&spoofed, UiLocale::ZhCn),
                ("透明大页：未启用", BadgeKind::Neutral)
            );
            assert_eq!(
                thp_badge_copy(&spoofed, UiLocale::EnUs),
                ("THP: unavailable", BadgeKind::Neutral)
            );
            assert_eq!(format_thp_confirm_body(&spoofed, UiLocale::ZhCn), safe_zh);
            assert_eq!(format_thp_confirm_body(&spoofed, UiLocale::EnUs), safe_en);
        }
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

    for count in [0, 1, MAX_RENDERED_MODULES - 1, MAX_RENDERED_MODULES, MAX_RENDERED_MODULES + 1, usize::MAX] {
        let zh_badge = format_loaded_modules_badge(count, UiLocale::ZhCn);
        let en_badge = format_loaded_modules_badge(count, UiLocale::EnUs);
        assert_single_language(UiLocale::ZhCn, &zh_badge);
        assert_single_language(UiLocale::EnUs, &en_badge);
    }
}

#[test]
fn module_list_helpers_cover_bidi_controls_unicode_ws_and_empty_name_bugs() {
    let clean_list = vec!["nt_sync".to_string(), "snd-hda-intel".to_string()];

    // All 17 Bidi chars are not stripped by `contains_module_norm` or `toggle_module_in_list`.
    for ch in ALL_17_BIDI {
        let spoofed = format!("nt_sync{ch}");
        assert!(!contains_module_norm(&clean_list, &spoofed), "bidi {ch:?}");
        assert_eq!(toggle_module_in_list(&clean_list, &spoofed, false), clean_list);
    }

    // All 65 C0/DEL/C1 controls: WS controls are trimmed by `str::trim()`, non-WS are not.
    let mut ctrl_count = 0usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let wrapped = format!("{ch}nt_sync{ch}");
        let is_ws = matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}');
        assert_eq!(contains_module_norm(&clean_list, &wrapped), is_ws, "ctrl {ch:?}");
        if !is_ws {
            assert_eq!(toggle_module_in_list(&clean_list, &wrapped, false), clean_list);
        }
    }
    assert_eq!(ctrl_count, 65);

    // All 18 non-control non-ASCII Unicode whitespace chars are trimmed at edges.
    for ch in ALL_18_UNICODE_WS {
        assert!(contains_module_norm(&clean_list, &format!("{ch}NT-SYNC{ch}")), "ws {ch:?}");
        let toggled = toggle_module_in_list(&clean_list, &format!("{ch}NT-SYNC{ch}"), false);
        assert_eq!(toggled, vec!["snd-hda-intel".to_string()]);
    }

    // NOTE(prod-bug): `toggle_module_in_list` does not reject empty or whitespace-only
    // `module_name` values: adding `""` / `"   "` / `"\u{00A0}"` pushes an empty string `""`
    // into the policy list, and removing `""` silently deletes blank entries in `list`.
    assert_eq!(
        toggle_module_in_list(&clean_list, "\u{00A0}  \t", true),
        vec!["nt_sync", "snd-hda-intel", ""]
    );
    let list_with_blank = vec!["ext4".to_string(), "\u{3000}".to_string()];
    assert!(contains_module_norm(&list_with_blank, ""));
    assert_eq!(
        toggle_module_in_list(&list_with_blank, "   ", false),
        vec!["ext4".to_string()]
    );

    // NOTE(prod-bug): `toggle_module_in_list` and `contains_module_norm` do not strip Bidi or
    // non-WS control characters, so adding `"nt_sync\u{202E}"` stores a spoofed duplicate
    // alongside clean `"nt_sync"`.
    let with_bidi_dup = toggle_module_in_list(&clean_list, "nt_sync\u{202E}", true);
    assert_eq!(with_bidi_dup.len(), 3);
    assert_eq!(with_bidi_dup[2], "nt_sync\u{202E}");

    // Mixed `-`/`_` separators normalize equivalently and preserve caller's trimmed casing.
    let mixed = vec!["a-b_c".to_string(), "A_B-C".to_string(), "ext4".to_string()];
    assert_eq!(
        toggle_module_in_list(&mixed, "  A-b_C  ", true),
        vec!["ext4".to_string(), "A-b_C".to_string()]
    );
}
