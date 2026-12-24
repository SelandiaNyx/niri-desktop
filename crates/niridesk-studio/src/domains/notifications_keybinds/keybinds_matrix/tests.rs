//! Unit tests for keybind chord normalization, built-in conflict hints, deduplicated upsert /
//! delete, and strict single-language copy auditing.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomKeybindEntry, NiriKeybind};

use super::helpers::{
    find_conflicting_builtin_keybind, format_chord_conflict_hint, normalize_chord_key,
    remove_custom_keybind_normalized, upsert_custom_keybind_normalized,
};

#[test]
fn chord_normalization_and_builtin_conflict_detection_work() {
    assert_eq!(normalize_chord_key("Shift+Mod+T"), "mod+shift+t");
    assert_eq!(normalize_chord_key("  Mod + Shift + t "), "mod+shift+t");

    let binds = vec![
        NiriKeybind {
            chord: "Mod+Space".into(),
            title: Some("Omni-Ray 启动器".into()),
            action: "spawn \"niridesk-ctl\" \"toggle\" \"launcher\"".into(),
            category: "apps".into(),
            allow_when_locked: false,
            repeat: None,
            cooldown_ms: None,
            source_file: PathBuf::from("conf/binds/apps.kdl"),
            line: 10,
        },
        NiriKeybind {
            chord: "Mod+Shift+T".into(),
            title: Some("Custom Term".into()),
            action: "spawn \"alacritty\"".into(),
            category: "custom".into(),
            allow_when_locked: false,
            repeat: None,
            cooldown_ms: None,
            source_file: PathBuf::from("conf/custom-binds.kdl"),
            line: 4,
        },
    ];

    let hit = find_conflicting_builtin_keybind(&binds, "mod+space").unwrap();
    assert_eq!(hit.chord, "Mod+Space");
    // Custom-binds entry is NOT flagged as a built-in conflict
    assert!(find_conflicting_builtin_keybind(&binds, "Shift+Mod+T").is_none());

    for loc in UiLocale::ALL {
        let (msg, is_builtin) = format_chord_conflict_hint(&binds, &[], "Mod+Space", loc).unwrap();
        assert!(is_builtin);
        assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
    }
}

#[test]
fn normalized_chord_upsert_and_delete_deduplicate_entries() {
    let mut entries = vec![CustomKeybindEntry {
        chord: "Mod+Shift+T".into(),
        command: vec!["alacritty".into()],
        allow_when_locked: false,
        title: "Term".into(),
    }];

    // Updating with reordered modifiers/case MUST update in-place instead of appending.
    let replaced = upsert_custom_keybind_normalized(
        &mut entries,
        CustomKeybindEntry {
            chord: "Shift+Mod+T".into(),
            command: vec!["kitty".into()],
            allow_when_locked: true,
            title: "Kitty".into(),
        },
    );
    assert!(replaced);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].command, vec!["kitty"]);
    assert!(entries[0].allow_when_locked);

    // Distinct chord appends.
    let replaced_second = upsert_custom_keybind_normalized(
        &mut entries,
        CustomKeybindEntry {
            chord: "Mod+Alt+K".into(),
            command: vec!["foot".into()],
            allow_when_locked: false,
            title: String::new(),
        },
    );
    assert!(!replaced_second);
    assert_eq!(entries.len(), 2);

    // Deleting with lowercase/reordered chord removes the normalized match.
    assert!(remove_custom_keybind_normalized(&mut entries, "mod+shift+t"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].chord, "Mod+Alt+K");
    assert!(!remove_custom_keybind_normalized(
        &mut entries,
        "Mod+Unknown"
    ));
}

#[test]
fn custom_keybind_ui_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
        for s in [
            tr(loc, "管理自定义快捷键", "Manage Custom Keybinds"),
            tr(loc, "按键组合（如：Mod+Shift+T）", "Chord (e.g. Mod+Shift+T)"),
            tr(loc, "启动命令（如：Alacritty）", "Command (e.g. alacritty)"),
            tr(loc, "快捷键说明（可选）", "Title (optional)"),
            tr(loc, "锁屏可用", "Allow Locked"),
            tr(loc, "校验并保存", "Validate & Save"),
            tr(loc, "删除", "Delete"),
            tr(
                loc,
                "写入 custom-binds.kdl 前将自动执行 Niri 配置语法校验，不会影响既有内置快捷键。",
                "Validated against Niri config syntax before saving to custom-binds.kdl; built-in shortcuts stay intact.",
            ),
            tr(
                loc,
                "当前尚未保存自定义快捷键，可在上方输入组合键与命令后点击校验并保存。",
                "No custom keybinds saved yet. Enter a chord and command above, then click Validate & Save.",
            ),
            tr(
                loc,
                "按键组合格式无效，请使用如 Mod+Shift+T 的按键组合且勿包含空格或引号。",
                "Invalid key chord; use '+'-separated key tokens (e.g. Mod+Shift+T) without spaces or quotes.",
            ),
            tr(
                loc,
                "启动命令不能为空，且引号须成对闭合。",
                "Command cannot be empty and any quotes must be properly closed.",
            ),
            tr(
                loc,
                "自定义快捷键已通过 Niri 配置校验并保存至 custom-binds.kdl。",
                "Custom keybind validated and saved to custom-binds.kdl.",
            ),
            tr(
                loc,
                "Niri 配置校验失败，已拦截写入并保留原有 custom-binds.kdl。",
                "Niri config validation failed; custom-binds.kdl left unchanged.",
            ),
            tr(
                loc,
                "提示：该按键组合已存在自定义绑定，保存将更新其执行命令。",
                "Note: this chord already exists in custom keybinds; saving will update it.",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(d_loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}
