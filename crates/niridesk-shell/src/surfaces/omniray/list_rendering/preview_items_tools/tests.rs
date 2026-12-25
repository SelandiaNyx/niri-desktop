//! Unit tests for pure copy/metadata helpers inside `preview_items_tools`.
//!
//! ## What This Module Owns
//! - Headless verification of localized empty-state prompts, OS action metadata lines,
//!   snippet mutation copy, and file/process detail formatting across `ZhCn` and `EnUs`.
//!
//! ## What This Module Does NOT Own
//! - Interactive GTK widget tests (covered in `surfaces/omniray/tests.rs`).

use niridesk_ipc::UiLocale;
use niridesk_sys::apps_and_store::SnippetCommand;

use super::actions::format_os_action_meta;
use super::empty_state_text;
use super::system_items::{format_file_info_text, format_process_info_text};
use super::text_tools::snippet_cmd_copy;
use crate::state::OmniMode;

#[test]
fn empty_state_copy_is_localized_for_all_modes() {
    for mode in [
        OmniMode::Apps,
        OmniMode::Windows,
        OmniMode::Clipboard,
        OmniMode::Calc,
    ] {
        let zh_empty = empty_state_text(mode, true, UiLocale::ZhCn);
        let en_empty = empty_state_text(mode, true, UiLocale::EnUs);
        assert!(!zh_empty.is_empty());
        assert!(!en_empty.is_empty());
        assert_ne!(zh_empty, en_empty);
        assert!(en_empty.is_ascii());
    }

    let zh_no_match = empty_state_text(OmniMode::Apps, false, UiLocale::ZhCn);
    let en_no_match = empty_state_text(OmniMode::Apps, false, UiLocale::EnUs);
    assert!(zh_no_match.contains("无匹配"));
    assert!(en_no_match.contains("No matching"));
}

#[test]
fn os_action_meta_covers_all_shortcut_and_live_badge_combinations() {
    let zh_both = format_os_action_meta(Some("Mod+L"), Some("已开启"), UiLocale::ZhCn);
    assert!(zh_both.contains("当前状态：已开启"));
    assert!(zh_both.contains("全局快捷键：Mod+L"));

    let zh_state_only = format_os_action_meta(None, Some("静音"), UiLocale::ZhCn);
    assert!(zh_state_only.contains("当前状态：静音"));
    assert!(!zh_state_only.contains("全局快捷键"));

    let zh_chord_only = format_os_action_meta(Some("Mod+S"), None, UiLocale::ZhCn);
    assert!(!zh_chord_only.contains("当前状态"));
    assert!(zh_chord_only.contains("全局快捷键：Mod+S"));

    assert_eq!(
        format_os_action_meta(None, None, UiLocale::ZhCn),
        "执行路径：即时桌面指令总线"
    );

    let en_both = format_os_action_meta(Some("Mod+L"), Some("ON"), UiLocale::EnUs);
    assert!(en_both.contains("Live State: ON"));
    assert!(en_both.contains("Shortcut: Mod+L"));
    assert!(en_both.is_ascii());

    let en_none = format_os_action_meta(None, None, UiLocale::EnUs);
    assert_eq!(en_none, "Execution: Instant Shell Command Bus");
}

#[test]
fn snippet_cmd_copy_matches_add_and_remove_variants() {
    let add = SnippetCommand::Add {
        key: "sig".to_string(),
        text: "Best regards".to_string(),
    };
    let (zh_t, zh_d, zh_b) = snippet_cmd_copy(&add, UiLocale::ZhCn);
    assert!(zh_t.contains("sig"));
    assert_eq!(zh_d, "Best regards");
    assert_eq!(zh_b, "立即保存 (Enter)");

    let (en_t, en_d, en_b) = snippet_cmd_copy(&add, UiLocale::EnUs);
    assert_eq!(en_t, "Save Snippet: sig");
    assert_eq!(en_d, "Best regards");
    assert_eq!(en_b, "Save Snippet (Enter)");

    let rm = SnippetCommand::Remove {
        key: "old".to_string(),
    };
    let (zh_rt, _, zh_rb) = snippet_cmd_copy(&rm, UiLocale::ZhCn);
    assert!(zh_rt.contains("old"));
    assert_eq!(zh_rb, "确认删除 (Enter)");

    let (en_rt, en_rd, en_rb) = snippet_cmd_copy(&rm, UiLocale::EnUs);
    assert_eq!(en_rt, "Remove Snippet: old");
    assert!(en_rd.contains("snippets.json"));
    assert_eq!(en_rb, "Remove (Enter)");
}

#[test]
fn file_and_process_info_text_format_dir_file_and_empty_cmdline() {
    let zh_dir = format_file_info_text(true, 0, "docs", UiLocale::ZhCn);
    assert!(zh_dir.contains("类型：目录"));
    assert!(!zh_dir.contains("大小："));

    let zh_file = format_file_info_text(false, 2048, "docs/a.txt", UiLocale::ZhCn);
    assert!(zh_file.contains("类型：文件"));
    assert!(zh_file.contains("大小："));
    assert!(zh_file.contains("docs/a.txt"));

    let en_dir = format_file_info_text(true, 0, "docs", UiLocale::EnUs);
    assert!(en_dir.contains("Type: Directory"));
    assert!(en_dir.contains("~/docs"));

    let zh_proc = format_process_info_text(42, 1024, 'S', "", UiLocale::ZhCn);
    assert!(zh_proc.contains("进程号：42"));
    assert!(zh_proc.contains("命令行：-"));

    let en_proc = format_process_info_text(7, 2048, 'R', "niri --session", UiLocale::EnUs);
    assert!(en_proc.contains("PID: 7"));
    assert!(en_proc.contains("State: R"));
    assert!(en_proc.contains("Command: niri --session"));
}
