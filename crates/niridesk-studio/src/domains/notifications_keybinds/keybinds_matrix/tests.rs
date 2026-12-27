//! Unit tests for keybind chord normalization, built-in conflict hints, deduplicated upsert /
//! delete, canonical Unicode/control/Bidi rejection matrices, badge formatting, and strict
//! single-language copy auditing.
//!
//! - **Owns**: Pure-Rust unit tests scoped strictly to `keybinds_matrix::helpers` and UI copy.
//! - **Does NOT own**: GTK widget tests (`card.rs`, `custom_rows.rs`, `matrix_render.rs`) or
//!   filesystem/KDL codec tests (`niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Zero GTK display, zero I/O, zero `env::set_var`.

use std::path::PathBuf;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomKeybindEntry, NiriKeybind};

use super::helpers::{
    INITIAL_KEYBIND_CAP, find_conflicting_builtin_keybind, format_chord_conflict_hint,
    format_hero_shortcuts_badge, format_keybinds_badge, normalize_chord_key,
    remove_custom_keybind_normalized, upsert_custom_keybind_normalized,
};

type ChordNormCase = (&'static str, &'static str);
type BadgeCase = (usize, usize, &'static str, &'static str);

/// Canonical 17 Unicode Bidi override/isolate marks and invisible zero-width format characters.
const BIDI_AND_INVISIBLE_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 65 ASCII C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control chars.
const C0_DEL_C1_COUNT: usize = 65;

/// Representative Unicode whitespace characters (ASCII + Latin-1 + Ogham + typographic + CJK).
const UNICODE_WHITESPACE_CHARS: [char; 18] = [
    ' ', '\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}', '\u{2007}',
];

const MALFORMED_CHORDS: [&str; 17] = [
    "",
    "   ",
    "+",
    "+++",
    "Mod++T",
    "+Mod+T",
    "Mod+T+",
    "Mod+T\"",
    "Mod+T'",
    "Mod+{T}",
    "Mod+T;",
    "Mod+T/a",
    "Mod+T\\a",
    "Mod+T=1",
    "Mod+T#x",
    "Mod+(T)",
    "Mod+[T]",
];

const _: () = {
    assert!(INITIAL_KEYBIND_CAP > 0 && INITIAL_KEYBIND_CAP <= 1024);
    assert!(UiLocale::ALL.len() == 2);
    assert!(BIDI_AND_INVISIBLE_CHARS.len() == 17);
    assert!(C0_DEL_C1_COUNT == 32 + 1 + 32);
    assert!(UNICODE_WHITESPACE_CHARS.len() == 18);
    assert!(MALFORMED_CHORDS.len() == 17);
};

fn c0_del_c1_controls() -> [char; C0_DEL_C1_COUNT] {
    let mut out = ['\0'; C0_DEL_C1_COUNT];
    let mut idx = 0_usize;
    let mut code = 0_u32;
    while code <= 0x1F {
        if let Some(ch) = char::from_u32(code) {
            out[idx] = ch;
        }
        idx += 1;
        code += 1;
    }
    out[idx] = '\x7F';
    idx += 1;
    code = 0x80;
    while code <= 0x9F {
        if let Some(ch) = char::from_u32(code) {
            out[idx] = ch;
        }
        idx += 1;
        code += 1;
    }
    out
}

fn make_bind(chord: &str, title: Option<&str>, action: &str, source: &str) -> NiriKeybind {
    NiriKeybind {
        chord: chord.into(),
        title: title.map(str::to_string),
        action: action.into(),
        category: "apps".into(),
        allow_when_locked: false,
        repeat: None,
        cooldown_ms: None,
        source_file: PathBuf::from(source),
        line: 10,
    }
}

fn make_custom(chord: &str, cmd: &str, locked: bool, title: &str) -> CustomKeybindEntry {
    CustomKeybindEntry {
        chord: chord.into(),
        command: vec![cmd.into()],
        allow_when_locked: locked,
        title: title.into(),
    }
}

#[test]
fn chord_normalization_covers_permutations_whitespace_utf8_and_caps() {
    let cases: [ChordNormCase; 15] = [
        ("", ""),
        ("   \t\n  ", ""),
        ("\u{00A0}\u{3000}\u{2003}", ""),
        ("+", ""),
        ("+++", ""),
        (" + + ", ""),
        ("Escape", "escape"),
        ("  Print  ", "print"),
        ("Shift+Mod+T", "mod+shift+t"),
        ("  Mod + Shift + t ", "mod+shift+t"),
        ("Shift+Ctrl+Mod+T", "ctrl+mod+shift+t"),
        ("Mod+Ctrl+Shift+T", "ctrl+mod+shift+t"),
        ("Mod+Mod+T", "mod+mod+t"),
        ("Mod++Shift++T", "mod+shift+t"),
        ("Shift+Mod+鍵", "mod+shift+鍵"),
    ];
    for (raw, expected) in cases {
        assert_eq!(normalize_chord_key(raw), expected, "input={raw:?}");
    }

    // All 6 permutations of a 3-modifier chord canonicalize identically.
    let perms = [
        "Mod+Ctrl+Shift+Space",
        "Mod+Shift+Ctrl+Space",
        "Ctrl+Mod+Shift+Space",
        "Ctrl+Shift+Mod+Space",
        "Shift+Mod+Ctrl+Space",
        "Shift+Ctrl+Mod+Space",
    ];
    for perm in perms {
        assert_eq!(normalize_chord_key(perm), "ctrl+mod+shift+space");
    }

    // Oversized input completes cleanly without panicking.
    let huge = format!("{}T", "Mod+".repeat(512));
    let norm = normalize_chord_key(&huge);
    assert!(norm.ends_with("+t"));
    assert_eq!(norm.matches("mod").count(), 512);
}

#[test]
fn conflict_hint_rejects_bidi_controls_unicode_ws_and_malformed_chords() {
    let binds = vec![make_bind(
        "Mod+T",
        Some("终端"),
        "spawn \"alacritty\"",
        "conf/binds/apps.kdl",
    )];
    let custom = vec![make_custom("Mod+K", "kitty", false, "Kitty")];

    for bad in MALFORMED_CHORDS {
        for loc in UiLocale::ALL {
            assert!(
                format_chord_conflict_hint(&binds, &custom, bad, loc).is_none(),
                "expected None for malformed chord {bad:?}"
            );
        }
    }

    // Oversized chord exceeding keybind validator cap must be rejected.
    let oversized = format!("Mod+{}", "A".repeat(256));
    assert!(format_chord_conflict_hint(&binds, &custom, &oversized, UiLocale::EnUs).is_none());

    for ch in BIDI_AND_INVISIBLE_CHARS {
        let injected = format!("Mod+{ch}T");
        assert!(
            format_chord_conflict_hint(&binds, &custom, &injected, UiLocale::ZhCn).is_none(),
            "Bidi/invisible U+{:04X} must be rejected",
            ch as u32
        );
    }

    let controls = c0_del_c1_controls();
    for ch in controls {
        let injected = format!("Mod+{ch}T");
        assert!(
            format_chord_conflict_hint(&binds, &custom, &injected, UiLocale::EnUs).is_none(),
            "Control U+{:04X} must be rejected",
            ch as u32
        );
    }

    for ws in UNICODE_WHITESPACE_CHARS {
        let embedded = format!("Mod+{ws}T");
        assert!(
            format_chord_conflict_hint(&binds, &custom, &embedded, UiLocale::EnUs).is_none(),
            "Embedded whitespace U+{:04X} must be rejected",
            ws as u32
        );
    }
}

#[test]
fn builtin_conflict_detection_and_hint_precedence_work() {
    let binds = vec![
        make_bind(
            "Mod+Space",
            Some("Omni-Ray 启动器"),
            "spawn \"niridesk-ctl\" \"toggle\" \"launcher\"",
            "conf/binds/apps.kdl",
        ),
        make_bind(
            "Mod+Shift+T",
            Some("Custom Term"),
            "spawn \"alacritty\"",
            "conf/custom-binds.kdl",
        ),
        make_bind(
            "Mod+Alt+N",
            Some("Nested Custom"),
            "spawn \"foot\"",
            "profiles/work/custom-binds.kdl",
        ),
        make_bind(
            "Mod+Alt+M",
            Some("Builtin Mirror"),
            "spawn \"kitty\"",
            "conf/binds/my-custom-binds.kdl",
        ),
        make_bind(
            "XF86AudioRaiseVolume",
            None,
            "spawn \"wpctl\" \"set-volume\" \"@DEFAULT_AUDIO_SINK@\" \"5%+\"",
            "conf/binds/media.kdl",
        ),
        make_bind(
            "Print",
            Some("截图"),
            "screenshot",
            "conf/binds/capture.kdl",
        ),
    ];

    assert!(find_conflicting_builtin_keybind(&[], "Mod+Space").is_none());
    assert!(find_conflicting_builtin_keybind(&binds, "").is_none());
    assert!(find_conflicting_builtin_keybind(&binds, "+++").is_none());

    let hit = find_conflicting_builtin_keybind(&binds, "mod+space").unwrap();
    assert_eq!(hit.chord, "Mod+Space");

    // Exact filename `custom-binds.kdl` (root or nested) is ignored.
    assert!(find_conflicting_builtin_keybind(&binds, "Shift+Mod+T").is_none());
    assert!(find_conflicting_builtin_keybind(&binds, "Alt+Mod+N").is_none());
    // Suffix match `my-custom-binds.kdl` is still treated as built-in.
    assert_eq!(
        find_conflicting_builtin_keybind(&binds, "Alt+Mod+M")
            .unwrap()
            .line,
        10
    );

    // Built-in conflict takes precedence over custom entry for the same normalized chord.
    let custom = vec![
        make_custom("Space+Mod", "rofi", false, "Rofi"),
        make_custom("Mod+Alt+Z", "zed", false, "Zed"),
    ];
    for loc in UiLocale::ALL {
        let (msg, is_builtin) = format_chord_conflict_hint(&binds, &custom, "Mod+Space", loc).unwrap();
        assert!(is_builtin);
        assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));

        // Custom-only conflict yields `(msg, false)`.
        let (msg_c, is_builtin_c) =
            format_chord_conflict_hint(&binds, &custom, "Alt+Mod+Z", loc).unwrap();
        assert!(!is_builtin_c);
        assert_eq!(validate_single_language_copy(loc, &msg_c), Ok(()));

        // Standalone XF86 / Print chords stay strictly single-language.
        for chord in ["XF86AudioRaiseVolume", "Print"] {
            let (msg_s, is_builtin_s) =
                format_chord_conflict_hint(&binds, &custom, chord, loc).unwrap();
            assert!(is_builtin_s);
            assert_eq!(validate_single_language_copy(loc, &msg_s), Ok(()));
        }

        // Non-conflicting valid chord returns None.
        assert!(format_chord_conflict_hint(&binds, &custom, "Mod+Ctrl+9", loc).is_none());
    }
}

#[test]
fn normalized_chord_upsert_and_delete_handle_duplicates_and_empty_chords() {
    let mut entries = vec![
        make_custom("Mod+Shift+T", "alacritty", false, "Term"),
        make_custom("Shift+Mod+T", "wezterm", false, "Dup"),
    ];

    // Updating with reordered modifiers/case updates the FIRST match in-place.
    let replaced = upsert_custom_keybind_normalized(
        &mut entries,
        make_custom("shift+mod+t", "kitty", true, "Kitty"),
    );
    assert!(replaced);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].command, vec!["kitty"]);
    assert!(entries[0].allow_when_locked);
    assert_eq!(entries[1].command, vec!["wezterm"]);

    // Distinct chord appends.
    assert!(!upsert_custom_keybind_normalized(
        &mut entries,
        make_custom("Mod+Alt+K", "foot", false, ""),
    ));
    assert_eq!(entries.len(), 3);

    // Deleting removes ALL normalized duplicates in one pass.
    assert!(remove_custom_keybind_normalized(&mut entries, "mod+shift+t"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].chord, "Mod+Alt+K");
    assert!(!remove_custom_keybind_normalized(
        &mut entries,
        "Mod+Unknown"
    ));

    // Empty / separator-only chords never match existing entries on upsert or delete.
    assert!(!upsert_custom_keybind_normalized(
        &mut entries,
        make_custom("", "true", false, ""),
    ));
    assert!(!upsert_custom_keybind_normalized(
        &mut entries,
        make_custom("+++", "false", false, ""),
    ));
    assert_eq!(entries.len(), 3);
    assert!(!remove_custom_keybind_normalized(&mut entries, ""));
    assert!(!remove_custom_keybind_normalized(&mut entries, "  + + "));
    assert_eq!(entries.len(), 3);

    let mut empty = Vec::new();
    assert!(!remove_custom_keybind_normalized(&mut empty, "Mod+T"));
}

#[test]
fn badge_formatters_and_custom_keybind_ui_copy_pass_single_language_audit() {
    let cases: [BadgeCase; 4] = [
        (0, 0, "0 / 0 项快捷键", "0 / 0 Shortcuts"),
        (1, 1, "1 / 1 项快捷键", "1 / 1 Shortcuts"),
        (
            INITIAL_KEYBIND_CAP,
            INITIAL_KEYBIND_CAP + 12,
            "240 / 252 项快捷键",
            "240 / 252 Shortcuts",
        ),
        (
            usize::MAX,
            usize::MAX,
            "18446744073709551615 / 18446744073709551615 项快捷键",
            "18446744073709551615 / 18446744073709551615 Shortcuts",
        ),
    ];
    for (shown, total, zh_exp, en_exp) in cases {
        let zh = format_keybinds_badge(shown, total, UiLocale::ZhCn);
        let en = format_keybinds_badge(shown, total, UiLocale::EnUs);
        assert_eq!(zh, zh_exp);
        assert_eq!(en, en_exp);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));

        let hero_zh = format_hero_shortcuts_badge(total, UiLocale::ZhCn);
        let hero_en = format_hero_shortcuts_badge(total, UiLocale::EnUs);
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &hero_zh),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &hero_en),
            Ok(())
        );
    }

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

#[test]
fn chord_normalization_handles_unicode_tokens_and_separator_whitespace() {
    assert_eq!(
        normalize_chord_key("\u{00A0}Mod\u{3000}+\u{2003}T\u{202F}"),
        "mod+t"
    );
    assert_eq!(normalize_chord_key("Shift+Mod+Minus"), "mod+shift+minus");
    assert_eq!(normalize_chord_key("Mod+BracketLeft"), "mod+bracketleft");
    assert_eq!(normalize_chord_key("Mod+1"), "mod+1");
    // NOTE: `normalize_chord_key` folds ASCII case only (`to_ascii_lowercase`),
    // so non-ASCII letters preserve their original Unicode case.
    assert_eq!(normalize_chord_key("Mod+Ä"), "mod+Ä");
    assert_eq!(normalize_chord_key("Shift+É"), "shift+É");

    // Repeated/leading/trailing separators around Unicode whitespace collapse cleanly.
    assert_eq!(
        normalize_chord_key(" + \u{2000}Shift + + \u{2003}Alt + + K + "),
        "alt+shift+k"
    );

    // Embedded Bidi/invisible and control characters must never panic during normalization.
    for ch in BIDI_AND_INVISIBLE_CHARS {
        let out = normalize_chord_key(&format!("Mod+{ch}T"));
        assert!(!out.is_empty());
    }
    for ch in c0_del_c1_controls() {
        let out = normalize_chord_key(&format!("Mod+{ch}T"));
        assert!(!out.is_empty());
    }
}

#[test]
fn builtin_conflict_detection_returns_first_match_and_handles_missing_title() {
    let binds = vec![
        make_bind(
            "Shift+Mod+D",
            None,
            "spawn \"wofi\"",
            "conf/binds/apps.kdl",
        ),
        make_bind(
            "Mod+Shift+D",
            Some("Duplicate Launcher"),
            "spawn \"fuzzel\"",
            "conf/binds/extra.kdl",
        ),
        make_bind(
            "Mod+Alt+R",
            Some("Case Variant Custom"),
            "spawn \"rofi\"",
            "CONF/CUSTOM-BINDS.KDL",
        ),
    ];

    let hit = find_conflicting_builtin_keybind(&binds, "mod+shift+d")
        .expect("should match first normalized built-in bind");
    assert_eq!(hit.chord, "Shift+Mod+D");
    assert_eq!(hit.action, "spawn \"wofi\"");

    for loc in UiLocale::ALL {
        let (msg, is_builtin) =
            format_chord_conflict_hint(&binds, &[], "Mod+Shift+D", loc).unwrap();
        assert!(is_builtin);
        assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
    }

    // Uppercase filename does not equal lowercase `custom-binds.kdl` on case-sensitive Linux.
    assert!(find_conflicting_builtin_keybind(&binds, "Alt+Mod+R").is_some());
}

#[test]
fn upsert_and_remove_preserve_order_across_positions_and_unicode_whitespace() {
    let mut entries = vec![
        make_custom("Mod+1", "cmd1", false, "One"),
        make_custom("Mod+2", "cmd2", false, "Two"),
        make_custom("Mod+3", "cmd3", false, "Three"),
    ];

    // Updating the middle entry keeps its position in the slice.
    let replaced = upsert_custom_keybind_normalized(
        &mut entries,
        make_custom("\u{00A0}mod + 2\u{3000}", "cmd2-new", true, "Two Updated"),
    );
    assert!(replaced);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].command, vec!["cmd1"]);
    assert_eq!(entries[1].command, vec!["cmd2-new"]);
    assert!(entries[1].allow_when_locked);
    assert_eq!(entries[2].command, vec!["cmd3"]);

    // Removing middle, then end, then start keeps remaining entries in original order.
    assert!(remove_custom_keybind_normalized(&mut entries, "MOD+2"));
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].chord, "Mod+1");
    assert_eq!(entries[1].chord, "Mod+3");

    assert!(remove_custom_keybind_normalized(&mut entries, "Mod+3"));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].chord, "Mod+1");

    assert!(remove_custom_keybind_normalized(&mut entries, "mod+1"));
    assert!(entries.is_empty());
}
