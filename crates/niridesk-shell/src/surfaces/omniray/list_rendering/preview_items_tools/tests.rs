//! Unit tests for pure copy, routing, and sanitization helpers inside `preview_items_tools`.
//!
//! ## What This Module Owns
//! - Headless, display-free verification of compile-time invariants, canonical 17-character
//!   Unicode Bidi/invisible-format stripping, exhaustive C0/DEL/C1 control filtering, Unicode
//!   whitespace handling, localized empty-state prompts, OS action metadata, Studio deep-jump
//!   route summaries across all 11 tabs, snippet mutation copy, file/process metadata unit
//!   transitions and overflow boundaries, and single-language EN/ZH purity.
//!
//! ## What This Module Does NOT Own
//! - Interactive GTK widget tests (covered in `surfaces/omniray/tests.rs`).
//! - Zero GTK display requirements, zero `env::set_var`, and zero hardcoded host paths.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::apps_and_store::SnippetCommand;

use super::super::super::commands_catalog::StudioSettingEntry;
use super::super::super::sanitize::is_bidi_format_char;
use super::actions::{format_os_action_meta, format_studio_route_text};
use super::empty_state_text;
use super::system_items::{format_file_info_text, format_process_info_text};
use super::text_tools::snippet_cmd_copy;
use crate::state::OmniMode;

type OsMetaCase = (Option<&'static str>, Option<&'static str>, &'static str, &'static str);
type FileInfoCase = (bool, u64, &'static str, &'static str, &'static str);
type ProcessInfoCase = (i32, u64, char, &'static str, &'static str, &'static str);
type LocaleCopyPair<'a> = (&'a str, &'a str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if ALL_17_BIDI_CHARS[i] as u32 <= ALL_17_BIDI_CHARS[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

const fn make_studio_setting(tab: StudioTab, card_id: &'static str) -> StudioSettingEntry {
    StudioSettingEntry {
        tab,
        card_id,
        icon_name: "preferences-system-symbolic",
        title_zh: "示例设置",
        title_en: "Sample Setting",
        subtitle_zh: "示例说明",
        subtitle_en: "Sample subtitle",
        keywords: "sample",
    }
}

fn assert_pure_pair(pair: LocaleCopyPair<'_>, ctx: &str) {
    let (zh, en) = pair;
    assert!(!zh.is_empty(), "empty zh for {ctx}");
    assert!(!en.is_empty(), "empty en for {ctx}");
    assert_ne!(zh, en, "zh == en for {ctx}");
    assert!(
        en.chars().all(|c| c.is_ascii() || c == '·'),
        "unexpected non-ASCII char in en for {ctx}: {en:?}"
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, zh),
        Ok(()),
        "zh purity failed for {ctx}: {zh:?}"
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, en),
        Ok(()),
        "en purity failed for {ctx}: {en:?}"
    );
}

#[test]
fn const_invariants_and_canonical_17_bidi_predicate() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(UiLocale::ALL.len() == 2) };
    const { assert!(StudioTab::ALL.len() == 11) };
    const { assert!(std::mem::size_of::<StudioSettingEntry>() > 0) };
    const { assert!(std::mem::size_of::<SnippetCommand>() > 0) };

    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_format_char(ch), "missing canonical char {ch:?}");
    }
    for safe in [
        'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(!is_bidi_format_char(safe), "false positive {safe:?}");
    }
}

#[test]
fn empty_state_copy_is_localized_distinct_and_pure_for_all_modes() {
    let modes = [
        OmniMode::Apps,
        OmniMode::Windows,
        OmniMode::Clipboard,
        OmniMode::Calc,
    ];
    let mut seen_zh = Vec::new();
    let mut seen_en = Vec::new();
    let no_match_zh = empty_state_text(OmniMode::Apps, false, UiLocale::ZhCn);
    let no_match_en = empty_state_text(OmniMode::Apps, false, UiLocale::EnUs);
    assert!(no_match_zh.contains("无匹配"));
    assert!(no_match_en.contains("No matching"));

    for mode in modes {
        let zh_empty = empty_state_text(mode, true, UiLocale::ZhCn);
        let en_empty = empty_state_text(mode, true, UiLocale::EnUs);
        assert_pure_pair((zh_empty, en_empty), &format!("empty/{mode:?}"));
        assert!(!seen_zh.contains(&zh_empty), "duplicate zh empty copy for {mode:?}");
        assert!(!seen_en.contains(&en_empty), "duplicate en empty copy for {mode:?}");
        seen_zh.push(zh_empty);
        seen_en.push(en_empty);

        let zh_miss = empty_state_text(mode, false, UiLocale::ZhCn);
        let en_miss = empty_state_text(mode, false, UiLocale::EnUs);
        assert_eq!(zh_miss, no_match_zh);
        assert_eq!(en_miss, no_match_en);
    }

    assert_pure_pair(
        (no_match_zh, no_match_en),
        "no_match",
    );
    assert!(empty_state_text(OmniMode::Calc, true, UiLocale::ZhCn).contains("#39C5BB"));
    assert!(empty_state_text(OmniMode::Calc, true, UiLocale::EnUs).contains("#39C5BB"));
}

#[test]
fn os_action_meta_covers_all_combinations_empty_values_and_purity() {
    let cases: [OsMetaCase; 5] = [
        (
            Some("Mod+L"),
            Some("已开启"),
            "当前状态：已开启\n全局快捷键：Mod+L\n执行路径：即时桌面指令总线",
            "Live State: 已开启\nShortcut: Mod+L\nExecution: Instant Shell Command Bus",
        ),
        (
            None,
            Some("静音"),
            "当前状态：静音\n执行路径：即时桌面指令总线",
            "Live State: 静音\nExecution: Instant Shell Command Bus",
        ),
        (
            Some("Mod+S"),
            None,
            "全局快捷键：Mod+S\n执行路径：即时桌面指令总线",
            "Shortcut: Mod+S\nExecution: Instant Shell Command Bus",
        ),
        (
            None,
            None,
            "执行路径：即时桌面指令总线",
            "Execution: Instant Shell Command Bus",
        ),
        (
            Some(""),
            Some(""),
            "当前状态：\n全局快捷键：\n执行路径：即时桌面指令总线",
            "Live State: \nShortcut: \nExecution: Instant Shell Command Bus",
        ),
    ];

    for (chord, live, exp_zh, exp_en) in cases {
        assert_eq!(format_os_action_meta(chord, live, UiLocale::ZhCn), exp_zh);
        assert_eq!(format_os_action_meta(chord, live, UiLocale::EnUs), exp_en);
    }

    // Pure-locale inputs must pass single-language copy validation.
    let zh_pure = format_os_action_meta(None, Some("已开启"), UiLocale::ZhCn);
    let en_pure = format_os_action_meta(Some("Mod+L"), Some("ON"), UiLocale::EnUs);
    assert_pure_pair((&zh_pure, &en_pure), "os_action_meta/pure");
    assert_pure_pair(
        (
            &format_os_action_meta(None, None, UiLocale::ZhCn),
            &format_os_action_meta(None, None, UiLocale::EnUs),
        ),
        "os_action_meta/none",
    );
}

#[test]
fn studio_route_text_covers_all_eleven_tabs_and_card_id_boundaries() {
    for tab in StudioTab::ALL {
        let entry = make_studio_setting(tab, "sample-card_01");
        let zh = format_studio_route_text(&entry, UiLocale::ZhCn);
        let en = format_studio_route_text(&entry, UiLocale::EnUs);

        let expected_zh = format!(
            "所属设置域：{}\n直达行为：聚焦 Studio、自动切换子标签并高亮目标卡片",
            tab.label(UiLocale::ZhCn)
        );
        let expected_en = format!(
            "Domain: {}\nTarget Card: sample-card_01 ({})\nAction: Focus Studio, reveal subtab, scroll & highlight",
            tab.label(UiLocale::EnUs),
            tab.as_slug(),
        );
        assert_eq!(zh, expected_zh, "tab={tab:?}");
        assert_eq!(en, expected_en, "tab={tab:?}");
        // ZhCn intentionally hides raw ASCII card IDs/slugs while EnUs displays both.
        assert!(!zh.contains("sample-card_01"), "raw card_id leaked in zh");
        assert!(en.contains(tab.as_slug()));
        assert_pure_pair((&zh, &en), &format!("studio_route/{tab:?}"));
    }

    const MAX_CARD_ID_64: &str =
        "a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-a1_-";
    const { assert!(MAX_CARD_ID_64.len() == 64) };
    let max_entry = make_studio_setting(StudioTab::ConfigsAudit, MAX_CARD_ID_64);
    assert!(format_studio_route_text(&max_entry, UiLocale::EnUs).contains(MAX_CARD_ID_64));

    let empty_entry = make_studio_setting(StudioTab::Home, "");
    let empty_en = format_studio_route_text(&empty_entry, UiLocale::EnUs);
    assert!(empty_en.contains("Target Card:  (home)"));
}

#[test]
fn snippet_cmd_copy_sanitizes_bidi_c0_c1_unicode_ws_and_checks_purity() {
    let add = SnippetCommand::Add {
        key: "sig".to_string(),
        text: "Best regards".to_string(),
    };
    let (zh_t, zh_d, zh_b) = snippet_cmd_copy(&add, UiLocale::ZhCn);
    assert_eq!(zh_t, "新增或更新片段：sig");
    assert_eq!(zh_d, "Best regards");
    assert_eq!(zh_b, "立即保存 (Enter)");

    let (en_t, en_d, en_b) = snippet_cmd_copy(&add, UiLocale::EnUs);
    assert_eq!(en_t, "Save Snippet: sig");
    assert_eq!(en_d, "Best regards");
    assert_eq!(en_b, "Save Snippet (Enter)");
    assert_pure_pair((zh_b, en_b), "snippet/add_button");

    let rm = SnippetCommand::Remove {
        key: "old".to_string(),
    };
    let (zh_rt, zh_rd, zh_rb) = snippet_cmd_copy(&rm, UiLocale::ZhCn);
    let (en_rt, en_rd, en_rb) = snippet_cmd_copy(&rm, UiLocale::EnUs);
    assert_eq!(zh_rt, "删除片段：old");
    assert_eq!(zh_rd, "删除后可在片段列表中撤销。");
    assert_eq!(zh_rb, "确认删除 (Enter)");
    assert_eq!(en_rt, "Remove Snippet: old");
    assert!(en_rd.contains("undo"));
    let (zh, detail, button) = snippet_cmd_copy(&SnippetCommand::Undo, UiLocale::ZhCn);
    let (en, help, action) = snippet_cmd_copy(&SnippetCommand::Undo, UiLocale::EnUs);
    assert_pure_pair((&zh, &en), "snippet/undo_title");
    assert_pure_pair((&detail, &help), "snippet/undo_detail");
    assert_pure_pair((button, action), "snippet/undo_action");
    assert_eq!(en_rb, "Remove (Enter)");
    assert_pure_pair((&zh_rt.replace("old", "旧签名"), &en_rt), "snippet/rm_title");
    assert_pure_pair((zh_rd.as_str(), en_rd.as_str()), "snippet/rm_detail");
    assert_pure_pair((zh_rb, en_rb), "snippet/rm_button");
    let (zh_pure_rt, _, _) = snippet_cmd_copy(
        &SnippetCommand::Remove {
            key: "旧签名".to_string(),
        },
        UiLocale::ZhCn,
    );
    assert_pure_pair((&zh_pure_rt, &en_rt), "snippet/rm_title_cjk_key");

    // Canonical 17 Bidi/invisible format chars stripped from both key and body.
    for ch in ALL_17_BIDI_CHARS {
        let cmd = SnippetCommand::Add {
            key: format!("k{ch}y"),
            text: format!("l1{ch}\nl2"),
        };
        for locale in UiLocale::ALL {
            let (title, detail, _) = snippet_cmd_copy(&cmd, locale);
            assert!(!title.contains(ch), "key kept Bidi {ch:?} in {locale:?}");
            assert!(!detail.contains(ch), "body kept Bidi {ch:?} in {locale:?}");
            assert!(title.ends_with("ky"));
            assert_eq!(detail, "l1\nl2");
        }
        let rm_cmd = SnippetCommand::Remove {
            key: format!("r{ch}m"),
        };
        for locale in UiLocale::ALL {
            let (title, _, _) = snippet_cmd_copy(&rm_cmd, locale);
            assert!(!title.contains(ch), "rm key kept Bidi {ch:?}");
            assert!(title.ends_with("rm"));
        }
    }

    // Exhaustive C0/DEL/C1 control char audit: single-line key collapses whitespace controls
    // first, while `omniray::sanitize::sanitize_multiline` keeps `\n`/`\t` and drops `\r`.
    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        let cmd = SnippetCommand::Add {
            key: format!("a{ch}b"),
            text: format!("x{ch}y"),
        };
        let (title, detail, _) = snippet_cmd_copy(&cmd, UiLocale::EnUs);
        let exp_key = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "Save Snippet: a b"
        } else {
            "Save Snippet: ab"
        };
        let exp_detail = match ch {
            '\t' => "x\ty",
            '\n' => "x\ny",
            _ => "xy",
        };
        assert_eq!(title, exp_key, "ctrl key {ch:?}");
        assert_eq!(detail, exp_detail, "ctrl body {ch:?}");
    }
    assert_eq!(control_count, 65);

    // Unicode whitespace, empty/Bidi-only, CRLF, and CJK/emoji payloads.
    let ws_cmd = SnippetCommand::Add {
        key: "  \u{00A0}sig\u{2003}\u{3000}v2\u{2028}ok\u{2029} ".to_string(),
        text: "你好\r\n\t🦀\u{3000}end".to_string(),
    };
    let (ws_t, ws_d, _) = snippet_cmd_copy(&ws_cmd, UiLocale::EnUs);
    assert_eq!(ws_t, "Save Snippet: sig v2 ok");
    assert_eq!(ws_d, "你好\n\t🦀\u{3000}end");

    let empty_cmd = SnippetCommand::Add {
        key: " \u{200B}\u{FEFF}\t\n ".to_string(),
        text: "\r\u{202E}\x07".to_string(),
    };
    let (et, ed, _) = snippet_cmd_copy(&empty_cmd, UiLocale::ZhCn);
    assert_eq!(et, "新增或更新片段：");
    assert_eq!(ed, "");
}

#[test]
fn file_info_text_handles_unit_transitions_overflow_and_hostile_paths() {
    let cases: [FileInfoCase; 10] = [
        (
            true,
            0,
            "docs",
            "类型：目录\n相对路径：docs",
            "Type: Directory\nPath: ~/docs",
        ),
        (
            true,
            999_999,
            "media/raw",
            "类型：目录\n相对路径：media/raw",
            "Type: Directory\nPath: ~/media/raw",
        ),
        (
            false,
            0,
            "empty.txt",
            "类型：文件\n大小：0B\n相对路径：empty.txt",
            "Type: File\nSize: 0B\nPath: ~/empty.txt",
        ),
        (
            false,
            1023,
            "a.bin",
            "类型：文件\n大小：1023B\n相对路径：a.bin",
            "Type: File\nSize: 1023B\nPath: ~/a.bin",
        ),
        (
            false,
            1024,
            "b.bin",
            "类型：文件\n大小：1.0KiB\n相对路径：b.bin",
            "Type: File\nSize: 1.0KiB\nPath: ~/b.bin",
        ),
        (
            false,
            1536,
            "c.bin",
            "类型：文件\n大小：1.5KiB\n相对路径：c.bin",
            "Type: File\nSize: 1.5KiB\nPath: ~/c.bin",
        ),
        (
            false,
            1024 * 1024 - 1,
            "d.bin",
            "类型：文件\n大小：1024.0KiB\n相对路径：d.bin",
            "Type: File\nSize: 1024.0KiB\nPath: ~/d.bin",
        ),
        (
            false,
            1024 * 1024,
            "e.bin",
            "类型：文件\n大小：1.00MiB\n相对路径：e.bin",
            "Type: File\nSize: 1.00MiB\nPath: ~/e.bin",
        ),
        (
            false,
            2 * 1024 * 1024,
            "f.bin",
            "类型：文件\n大小：2.00MiB\n相对路径：f.bin",
            "Type: File\nSize: 2.00MiB\nPath: ~/f.bin",
        ),
        (
            false,
            0,
            "",
            "类型：文件\n大小：0B\n相对路径：",
            "Type: File\nSize: 0B\nPath: ~/",
        ),
    ];

    for (is_dir, bytes, rel, exp_zh, exp_en) in cases {
        let zh = format_file_info_text(is_dir, bytes, rel, UiLocale::ZhCn);
        let en = format_file_info_text(is_dir, bytes, rel, UiLocale::EnUs);
        assert_eq!(zh, exp_zh);
        assert_eq!(en, exp_en);
        if is_dir {
            assert!(!zh.contains("大小："));
            assert!(!en.contains("Size:"));
        }
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en),
            Ok(()),
            "en purity failed for file/{is_dir}/{bytes}/{rel}: {en:?}"
        );
    }
    assert_pure_pair(
        (
            &format_file_info_text(true, 0, "文档", UiLocale::ZhCn),
            &format_file_info_text(true, 0, "docs", UiLocale::EnUs),
        ),
        "file/dir_localized",
    );
    assert_pure_pair(
        (
            &format_file_info_text(false, 2048, "文档/笔记", UiLocale::ZhCn),
            &format_file_info_text(false, 2048, "docs/note.txt", UiLocale::EnUs),
        ),
        "file/regular_localized",
    );

    // `u64::MAX` saturates via `usize::try_from` without panicking.
    let max_en = format_file_info_text(false, u64::MAX, "huge.img", UiLocale::EnUs);
    let max_zh = format_file_info_text(false, u64::MAX, "huge.img", UiLocale::ZhCn);
    assert!(max_en.contains("MiB\nPath: ~/huge.img"));
    assert!(max_zh.contains("MiB\n相对路径：huge.img"));

    // All 17 canonical Bidi chars and Unicode whitespace stripped/collapsed in `rel_display`.
    for ch in ALL_17_BIDI_CHARS {
        let dirty = format!("dir/{ch}file.txt");
        let en = format_file_info_text(false, 42, &dirty, UiLocale::EnUs);
        assert!(!en.contains(ch), "rel_display kept Bidi {ch:?}");
        assert!(en.ends_with("~/dir/file.txt"));
    }
    let hostile = "  \u{00A0}docs\r\n\t\u{0085}a\x1b\x07\u{202E}b\u{3000}c 'q' $HOME  ";
    assert_eq!(
        format_file_info_text(true, 0, hostile, UiLocale::EnUs),
        "Type: Directory\nPath: ~/docs ab c 'q' $HOME"
    );
}

#[test]
fn process_info_text_handles_rss_transitions_pid_bounds_states_and_cmdline() {
    let cases: [ProcessInfoCase; 10] = [
        (
            0,
            0,
            'S',
            "",
            "进程号：0\n常驻内存：0KiB\n运行状态：S\n命令行：-",
            "PID: 0\nRSS: 0KiB\nState: S\nCommand: -",
        ),
        (
            1,
            1023,
            'R',
            "init",
            "进程号：1\n常驻内存：1023KiB\n运行状态：R\n命令行：init",
            "PID: 1\nRSS: 1023KiB\nState: R\nCommand: init",
        ),
        (
            42,
            1024,
            'D',
            "niri --session",
            "进程号：42\n常驻内存：1.0MiB\n运行状态：D\n命令行：niri --session",
            "PID: 42\nRSS: 1.0MiB\nState: D\nCommand: niri --session",
        ),
        (
            100,
            1536,
            'Z',
            "defunct",
            "进程号：100\n常驻内存：1.5MiB\n运行状态：Z\n命令行：defunct",
            "PID: 100\nRSS: 1.5MiB\nState: Z\nCommand: defunct",
        ),
        (
            101,
            1024 * 1024 - 1,
            'T',
            "paused",
            "进程号：101\n常驻内存：1024.0MiB\n运行状态：T\n命令行：paused",
            "PID: 101\nRSS: 1024.0MiB\nState: T\nCommand: paused",
        ),
        (
            102,
            1024 * 1024,
            't',
            "traced",
            "进程号：102\n常驻内存：1.0GiB\n运行状态：t\n命令行：traced",
            "PID: 102\nRSS: 1.0GiB\nState: t\nCommand: traced",
        ),
        (
            103,
            1536 * 1024,
            'X',
            "dead",
            "进程号：103\n常驻内存：1.5GiB\n运行状态：X\n命令行：dead",
            "PID: 103\nRSS: 1.5GiB\nState: X\nCommand: dead",
        ),
        (
            i32::MAX,
            512,
            'I',
            "kworker",
            "进程号：2147483647\n常驻内存：512KiB\n运行状态：I\n命令行：kworker",
            "PID: 2147483647\nRSS: 512KiB\nState: I\nCommand: kworker",
        ),
        (
            i32::MIN,
            256,
            '?',
            "   ",
            "进程号：-2147483648\n常驻内存：256KiB\n运行状态：?\n命令行：-",
            "PID: -2147483648\nRSS: 256KiB\nState: ?\nCommand: -",
        ),
        (
            -1,
            u64::MAX,
            'S',
            "app --flag",
            "进程号：-1\n常驻内存：17592186044416.0GiB\n运行状态：S\n命令行：app --flag",
            "PID: -1\nRSS: 17592186044416.0GiB\nState: S\nCommand: app --flag",
        ),
    ];

    for (pid, rss, state, cmd, exp_zh, exp_en) in cases {
        let zh = format_process_info_text(pid, rss, state, cmd, UiLocale::ZhCn);
        let en = format_process_info_text(pid, rss, state, cmd, UiLocale::EnUs);
        assert_eq!(zh, exp_zh, "pid={pid} rss={rss}");
        assert_eq!(en, exp_en, "pid={pid} rss={rss}");
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en),
            Ok(()),
            "en purity failed for proc/{pid}/{state}: {en:?}"
        );
    }

    // Attached KiB/MiB/GiB units pass single-language validation directly in ZhCn and EnUs.
    for rss in [512, 2048, 2 * 1024 * 1024] {
        let zh_proc = format_process_info_text(42, rss, '?', "应用", UiLocale::ZhCn);
        let en_proc = format_process_info_text(42, rss, '?', "app", UiLocale::EnUs);
        assert_pure_pair((&zh_proc, &en_proc), &format!("proc/rss_{rss}"));
    }

    // Whitespace-only, control-only, and canonical 17-Bidi-only cmdlines collapse to "-".
    let all_bidi: String = ALL_17_BIDI_CHARS.iter().copied().collect();
    for blank in ["   ", "\t\r\n", "\u{00A0}\u{2003}\u{3000}", "\x07\x1B", all_bidi.as_str()] {
        let zh_blank = format_process_info_text(7, 128, 'S', blank, UiLocale::ZhCn);
        let en_blank = format_process_info_text(7, 128, 'S', blank, UiLocale::EnUs);
        assert!(zh_blank.ends_with("命令行：-"), "blank zh={zh_blank:?}");
        assert!(en_blank.ends_with("Command: -"), "blank en={en_blank:?}");
    }

    // Defense-in-depth sanitization of Bidi, controls, and whitespace inside non-empty cmdlines.
    for ch in ALL_17_BIDI_CHARS {
        let dirty = format!("cmd{ch}--flag");
        let en = format_process_info_text(8, 128, 'S', &dirty, UiLocale::EnUs);
        assert!(!en.contains(ch), "cmdline kept Bidi {ch:?}");
        assert!(en.ends_with("Command: cmd--flag"), "en={en:?}");
    }
    let hostile_cmd = "  \u{00A0}app\r\n\t\u{0085}\x1b\x07\u{202E}--arg\u{3000}v1  ";
    assert_eq!(
        format_process_info_text(9, 128, 'R', hostile_cmd, UiLocale::EnUs),
        "PID: 9\nRSS: 128KiB\nState: R\nCommand: app --arg v1"
    );

    let cjk_cmd = format_process_info_text(77, 2048, 'R', "测试应用 --lang=zh 🦀", UiLocale::ZhCn);
    assert!(cjk_cmd.contains("命令行：测试应用 --lang=zh 🦀"));
}
