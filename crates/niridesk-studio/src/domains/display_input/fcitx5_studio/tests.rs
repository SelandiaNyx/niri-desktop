//! Headless unit tests for `display_input::fcitx5_studio` copy purity and `helpers` pure logic.
//!
//! - **Owns**: Display-free, deterministic pure-Rust edge-case tests with zero GTK display,
//!   zero `env::set_var`, and zero hardcoded host paths.
//! - **Does NOT own**: Production edits or live GTK widget tests.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5AvailableIm, Fcitx5CoreConfig, Fcitx5Diagnostics, Fcitx5ProfileSummary};

use super::helpers::{
    CloudBackendChoice, TriggerHotkeyChoice, available_im_dropdown_label, bundle_cta_label,
    fcitx5_status_badge_copy, friendly_im_name, promote_im_to_default,
};
use crate::domains::BadgeKind;

type CopyPair = (&'static str, &'static str);
type DiagBadgeCase = (bool, Option<u32>, BadgeKind, &'static str, &'static str);
type HotkeyPresetCase = (&'static str, TriggerHotkeyChoice);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WHITESPACE: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const _: () = {
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(UNICODE_WHITESPACE.len() == 25);
    assert!(UiLocale::ALL.len() == 2);
    assert!(!TriggerHotkeyChoice::CtrlSpace.as_fcitx_key().is_empty());
    assert!(!TriggerHotkeyChoice::SuperSpace.as_fcitx_key().is_empty());
    assert!(!TriggerHotkeyChoice::ShiftL.as_fcitx_key().is_empty());
    assert!(!TriggerHotkeyChoice::AltShiftL.as_fcitx_key().is_empty());
    assert!(!CloudBackendChoice::Baidu.as_fcitx_value().is_empty());
    assert!(!CloudBackendChoice::Google.as_fcitx_value().is_empty());
};

const STUDIO_COPY_PAIRS: &[CopyPair] = &[
    ("Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
    (
        "一键安装并配好中文拼音或中州韵方案，精细调节输入法顺序、切换快捷键、候选框外观与 Wayland 输入协议。",
        "One-click setup for Chinese Pinyin or Rime bundles, plus active IM order, trigger hotkeys, candidate panel styling, and Wayland IME.",
    ),
    ("刷新", "Refresh"),
    ("重载/重启", "Reload / Restart"),
    ("系统配置器", "Preferences"),
    ("探测中…", "Probing…"),
    ("检测中…", "Checking…"),
    ("检测中", "Checking"),
    ("只读预览模式", "Read-only preview"),
    ("当前方案组与默认引擎", "Active Group & Default IM"),
    ("核心组件：", "Core Runtime:"),
    ("中文拼音标准方案", "Chinese Pinyin Bundle"),
    ("中州韵定制方案", "Rime Engine Bundle"),
    ("推荐", "Recommended"),
    ("安装并一键配好", "Install & Configure"),
    ("一键配好拼音", "Quick-Configure Pinyin"),
    ("一键配好中州韵", "Quick-Configure Rime"),
    (
        "完成上方一键安装后可微调以下参数。",
        "Fine-grained settings below unlock after installing Fcitx5 above.",
    ),
    ("已启用输入法顺序", "Active Input Methods"),
    ("+ 添加", "+ Add"),
    ("默认", "Default"),
    ("设为默认", "Set Default"),
    ("移除", "Remove"),
    ("触发快捷键与输入行为", "Trigger Hotkey & Input Behavior"),
    ("输入法切换快捷键", "Trigger Hotkey"),
    ("跨窗口共享输入状态", "Share Input State"),
    ("不共享", "No"),
    ("按程序", "Program"),
    ("全局", "All"),
    ("应用内显示预编辑", "Preedit in Application"),
    ("切换焦点显示输入法提示", "Show IM Info on Focus"),
    ("默认激活中文输入", "Active by Default"),
    ("写入核心配置并热重载", "Write Core Config & Reload"),
    ("保存核心行为", "Save Core Behavior"),
    ("候选栏外观与高分屏", "Candidate Panel & Appearance"),
    ("候选词排列方向", "Candidate Orientation"),
    ("横排", "Horizontal"),
    ("竖排", "Vertical"),
    ("每页候选词数量", "Candidates Per Page"),
    ("支持范围 3 至 10 个候选词", "Range 3 to 10 candidates"),
    ("跟随 NiriDesk 配色主题", "Follow NiriDesk Theme"),
    ("每显示器独立 DPI", "Per-Screen DPI"),
    ("启用小数缩放支持", "Fractional Scale"),
    ("托盘优先使用文字图标", "Prefer Text Tray Icon"),
    ("写入候选栏样式并热重载", "Write Panel Style & Reload"),
    ("保存候选栏样式", "Save Panel Style"),
    ("拼音与云输入选项", "Pinyin & Cloud Options"),
    (
        "未安装中文拼音扩展包时自动跳过",
        "Skipped when fcitx5-chinese-addons is not installed",
    ),
    ("启用云拼音候选", "Cloud Pinyin"),
    ("云拼音服务商", "Cloud Backend"),
    ("百度云", "Baidu"),
    ("谷歌云", "Google"),
    ("启用模糊音容错", "Fuzzy Pinyin"),
    ("启用整句与上下文联想", "Next-Word Prediction"),
    ("输入拼音时联想表情符号", "Emoji Suggestions"),
    ("保存拼音与云输入设置", "Save Pinyin & Cloud Config"),
    ("保存拼音选项", "Save Pinyin Options"),
    (
        "Wayland 与跨框架应用输入协议诊断",
        "Wayland & Electron IME Diagnostics",
    ),
    ("Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
    ("当前会话环境变量", "Session IM Environment"),
    (
        "为跨框架桌面应用启用 Wayland 输入法参数",
        "Enable Electron & Chromium Wayland IME Flags",
    ),
    ("已就绪", "Ready"),
    ("待完善", "Needs Env"),
];

fn c0_del_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

fn mock_diag(binary_installed: bool, running_pid: Option<u32>, profile_exists: bool) -> Fcitx5Diagnostics {
    Fcitx5Diagnostics {
        binary_installed,
        configtool_installed: binary_installed,
        running_pid,
        profile_path: PathBuf::from("mock/fcitx5/profile"),
        profile_exists,
        profile: Fcitx5ProfileSummary::default(),
        env_xmodifiers: None,
        env_gtk_im_module: None,
        env_qt_im_module: None,
    }
}

fn mock_im(id: &str, name: &str, name_zh_cn: Option<&str>) -> Fcitx5AvailableIm {
    Fcitx5AvailableIm {
        id: id.to_string(),
        name: name.to_string(),
        name_zh_cn: name_zh_cn.map(str::to_string),
        lang_code: "zh_CN".to_string(),
        addon: id.to_string(),
        icon: None,
    }
}

#[test]
fn canonical_character_tables_match_expected_cardinalities() {
    let controls = c0_del_c1_controls();
    assert_eq!(controls.len(), 65);
    for &ch in &controls {
        assert!(ch.is_control(), "expected control char: {ch:?}");
    }
    for &ws in &UNICODE_WHITESPACE {
        assert!(ws.is_whitespace(), "expected Unicode whitespace: {ws:?}");
    }
    for (i, &a) in ALL_17_BIDI_CHARS.iter().enumerate() {
        assert!(!a.is_whitespace(), "bidi char must not be whitespace: {a:?}");
        assert!(!a.is_control(), "bidi char must not be control: {a:?}");
        assert!(
            !ALL_17_BIDI_CHARS[i + 1..].contains(&a),
            "duplicate bidi char: {a:?}"
        );
    }
}

#[test]
fn fcitx5_studio_copy_passes_strict_single_language_audit() {
    for &(zh, en) in STUDIO_COPY_PAIRS {
        assert_ne!(zh, en, "copy pair unexpectedly identical: {zh:?}");
        for loc in UiLocale::ALL {
            let s = tr(loc, zh, en);
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy violation ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn fcitx5_status_badge_copy_covers_state_matrix_and_pid_boundaries() {
    let cases: [DiagBadgeCase; 8] = [
        (false, None, BadgeKind::Neutral, "未安装", "Not Installed"),
        // Defensive precedence: uninstalled binary wins even if a stale PID is present.
        (false, Some(42), BadgeKind::Neutral, "未安装", "Not Installed"),
        (false, Some(u32::MAX), BadgeKind::Neutral, "未安装", "Not Installed"),
        (true, None, BadgeKind::Warn, "未运行", "Not Running"),
        (true, Some(0), BadgeKind::Ok, "运行中 · PID 0", "Running · PID 0"),
        (true, Some(1), BadgeKind::Ok, "运行中 · PID 1", "Running · PID 1"),
        (true, Some(1788), BadgeKind::Ok, "运行中 · PID 1788", "Running · PID 1788"),
        (
            true,
            Some(u32::MAX),
            BadgeKind::Ok,
            "运行中 · PID 4294967295",
            "Running · PID 4294967295",
        ),
    ];

    for (installed, pid, expected_kind, expected_zh, expected_en) in cases {
        for profile_exists in [false, true] {
            let diag = mock_diag(installed, pid, profile_exists);
            for loc in UiLocale::ALL {
                let (kind, txt) = fcitx5_status_badge_copy(&diag, loc);
                assert_eq!(kind, expected_kind);
                let expected = if loc.is_zh() { expected_zh } else { expected_en };
                assert_eq!(txt, expected, "installed={installed} pid={pid:?} loc={loc:?}");
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "badge copy violation ({loc:?}): {txt:?}"
                );
            }
        }
    }
}

#[test]
fn bundle_cta_label_covers_all_states_and_passes_copy_audit() {
    for loc in UiLocale::ALL {
        let install_py = bundle_cta_label(false, false, loc);
        let install_rime = bundle_cta_label(false, true, loc);
        let cfg_py = bundle_cta_label(true, false, loc);
        let cfg_rime = bundle_cta_label(true, true, loc);

        assert_eq!(install_py, install_rime);
        assert_ne!(cfg_py, cfg_rime);
        assert_ne!(install_py, cfg_py);
        assert_ne!(install_rime, cfg_rime);

        for s in [install_py, install_rime, cfg_py, cfg_rime] {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "cta copy violation ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn trigger_hotkey_choice_from_core_handles_presets_whitespace_bidi_and_malformed() {
    let presets: [HotkeyPresetCase; 7] = [
        ("Control+space", TriggerHotkeyChoice::CtrlSpace),
        ("Ctrl+space", TriggerHotkeyChoice::CtrlSpace),
        ("Control+Space", TriggerHotkeyChoice::CtrlSpace),
        ("Super+space", TriggerHotkeyChoice::SuperSpace),
        ("Super+Space", TriggerHotkeyChoice::SuperSpace),
        ("Shift_L", TriggerHotkeyChoice::ShiftL),
        ("Alt+Shift_L", TriggerHotkeyChoice::AltShiftL),
    ];

    for (raw, expected) in presets {
        let core = Fcitx5CoreConfig {
            trigger_keys: vec![raw.to_string()],
            ..Fcitx5CoreConfig::default()
        };
        assert_eq!(TriggerHotkeyChoice::from_core(&core), (expected, None));
    }

    for ws in UNICODE_WHITESPACE {
        let padded = format!("{ws}Shift_L{ws}");
        let core = Fcitx5CoreConfig {
            trigger_keys: vec![padded],
            ..Fcitx5CoreConfig::default()
        };
        assert_eq!(
            TriggerHotkeyChoice::from_core(&core),
            (TriggerHotkeyChoice::ShiftL, None),
            "ws={ws:?}"
        );
    }

    // Empty list defaults cleanly to CtrlSpace with no custom label.
    let empty = Fcitx5CoreConfig {
        trigger_keys: Vec::new(),
        ..Fcitx5CoreConfig::default()
    };
    assert_eq!(
        TriggerHotkeyChoice::from_core(&empty),
        (TriggerHotkeyChoice::CtrlSpace, None)
    );

    // Round-trip canonical keys for all enum variants.
    for variant in [
        TriggerHotkeyChoice::CtrlSpace,
        TriggerHotkeyChoice::SuperSpace,
        TriggerHotkeyChoice::ShiftL,
        TriggerHotkeyChoice::AltShiftL,
    ] {
        let core = Fcitx5CoreConfig {
            trigger_keys: vec![variant.as_fcitx_key().to_string(), "Zenkaku_Hankaku".to_string()],
            ..Fcitx5CoreConfig::default()
        };
        assert_eq!(TriggerHotkeyChoice::from_core(&core), (variant, None));
    }

    // `TriggerHotkeyChoice::from_core` skips empty/whitespace/invisible-only entries before
    // matching, aligning with `Fcitx5CoreConfig::sanitized()`.
    let leading_blank = Fcitx5CoreConfig {
        trigger_keys: vec!["".to_string(), "   ".to_string(), "\u{202E}\x07 ".to_string(), "Shift_L".to_string()],
        ..Fcitx5CoreConfig::default()
    };
    assert_eq!(
        TriggerHotkeyChoice::from_core(&leading_blank),
        (TriggerHotkeyChoice::ShiftL, None)
    );

    // `Fcitx5HotkeyPreset::from_fcitx_value` strips the canonical 17 Bidi/invisible chars and
    // C0/DEL/C1 controls via `sanitize_single_line(..., usize::MAX)` before matching.
    for ch in ALL_17_BIDI_CHARS {
        let raw = format!("Shift_L{ch}");
        let core = Fcitx5CoreConfig {
            trigger_keys: vec![raw],
            ..Fcitx5CoreConfig::default()
        };
        assert_eq!(
            TriggerHotkeyChoice::from_core(&core),
            (TriggerHotkeyChoice::ShiftL, None),
            "bidi={ch:?}"
        );
    }
    for ch in c0_del_c1_controls() {
        let raw = format!("Shift_L{ch}");
        let core = Fcitx5CoreConfig {
            trigger_keys: vec![raw],
            ..Fcitx5CoreConfig::default()
        };
        assert_eq!(
            TriggerHotkeyChoice::from_core(&core),
            (TriggerHotkeyChoice::ShiftL, None),
            "ctrl={ch:?}"
        );
    }
    let tainted_custom = Fcitx5CoreConfig {
        trigger_keys: vec!["Meta\u{202E}+Z\x07".to_string()],
        ..Fcitx5CoreConfig::default()
    };
    assert_eq!(
        TriggerHotkeyChoice::from_core(&tainted_custom),
        (TriggerHotkeyChoice::CtrlSpace, Some("Meta+Z".to_string()))
    );
}

#[test]
fn cloud_backend_choice_from_raw_handles_case_whitespace_bidi_and_fallbacks() {
    for raw in ["google", "Google", "GOOGLE", "googlecn", "GoogleCN", "GOOGLECN"] {
        assert_eq!(CloudBackendChoice::from_raw(raw), CloudBackendChoice::Google);
    }
    for ws in UNICODE_WHITESPACE {
        let padded = format!("{ws}google{ws}");
        assert_eq!(
            CloudBackendChoice::from_raw(&padded),
            CloudBackendChoice::Google,
            "ws={ws:?}"
        );
    }
    for fallback in ["", "   ", "baidu", "Baidu", "bing", "google_us", "谷歌", "google\u{202E}"] {
        assert_eq!(
            CloudBackendChoice::from_raw(fallback),
            CloudBackendChoice::Baidu,
            "fallback={fallback:?}"
        );
    }
    for ch in ALL_17_BIDI_CHARS {
        let tainted = format!("google{ch}");
        assert_eq!(
            CloudBackendChoice::from_raw(&tainted),
            CloudBackendChoice::Baidu,
            "bidi={ch:?}"
        );
    }
    assert_eq!(
        CloudBackendChoice::from_raw(CloudBackendChoice::Google.as_fcitx_value()),
        CloudBackendChoice::Google
    );
    assert_eq!(
        CloudBackendChoice::from_raw(CloudBackendChoice::Baidu.as_fcitx_value()),
        CloudBackendChoice::Baidu
    );
}

#[test]
fn friendly_im_name_and_dropdown_label_handle_locales_fallbacks_and_unsanitized_inputs() {
    let available = vec![
        mock_im("pinyin", "Pinyin", Some("  拼音  ")),
        mock_im("rime", "Rime", Some("   \t\n  ")),
        mock_im("mozc", "   ", None),
        mock_im("wb", "wb", Some("wb")),
        mock_im("dup", "First", Some("第一")),
        mock_im("dup", "Second", Some("第二")),
        mock_im("emoji-im", "Emoji 🦀", Some("表情 🦀")),
        mock_im("bidi-im", "Safe\u{202E}Name\x07", Some("安全\u{2066}名称\x07")),
    ];

    assert_eq!(friendly_im_name("pinyin", &available, UiLocale::ZhCn), "拼音");
    assert_eq!(friendly_im_name("pinyin", &available, UiLocale::EnUs), "Pinyin");
    assert_eq!(friendly_im_name("rime", &available, UiLocale::ZhCn), "Rime");
    assert_eq!(friendly_im_name("mozc", &available, UiLocale::ZhCn), "mozc");
    assert_eq!(friendly_im_name("mozc", &available, UiLocale::EnUs), "mozc");
    assert_eq!(friendly_im_name("missing", &available, UiLocale::ZhCn), "missing");
    assert_eq!(friendly_im_name("dup", &available, UiLocale::ZhCn), "第一");
    assert_eq!(friendly_im_name("dup", &available, UiLocale::EnUs), "First");
    assert_eq!(friendly_im_name("emoji-im", &available, UiLocale::ZhCn), "表情 🦀");

    assert_eq!(available_im_dropdown_label(&available[0], UiLocale::ZhCn), "拼音 (pinyin)");
    assert_eq!(available_im_dropdown_label(&available[0], UiLocale::EnUs), "Pinyin (pinyin)");
    assert_eq!(available_im_dropdown_label(&available[1], UiLocale::ZhCn), "Rime (rime)");
    assert_eq!(available_im_dropdown_label(&available[2], UiLocale::EnUs), "mozc");
    assert_eq!(available_im_dropdown_label(&available[3], UiLocale::ZhCn), "wb");
    assert_eq!(available_im_dropdown_label(&available[3], UiLocale::EnUs), "wb");
    assert_eq!(
        available_im_dropdown_label(&available[6], UiLocale::EnUs),
        "Emoji 🦀 (emoji-im)"
    );

    // NOTE: Neither `friendly_im_name` nor `available_im_dropdown_label` strips Bidi/control
    // characters; callers (`snapshot_sync`) must pass results through display sanitization.
    assert!(friendly_im_name("bidi-im", &available, UiLocale::ZhCn).contains('\u{2066}'));
    assert!(friendly_im_name("bidi-im", &available, UiLocale::EnUs).contains('\u{202E}'));
    assert!(available_im_dropdown_label(&available[7], UiLocale::ZhCn).contains('\x07'));
}

#[test]
fn promote_im_to_default_covers_keyboard_engine_duplicate_and_missing_cases() {
    let mut empty: Vec<String> = Vec::new();
    promote_im_to_default(&mut empty, "rime");
    assert!(empty.is_empty());

    let mut ims = vec![
        "keyboard-us".to_string(),
        "pinyin".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut ims, "rime");
    assert_eq!(ims, vec!["keyboard-us", "rime", "pinyin"]);

    // Missing target is a no-op.
    promote_im_to_default(&mut ims, "mozc");
    assert_eq!(ims, vec!["keyboard-us", "rime", "pinyin"]);

    // Promoting a keyboard layout moves it to index 0.
    let mut two_kb = vec![
        "keyboard-us".to_string(),
        "pinyin".to_string(),
        "keyboard-gb".to_string(),
    ];
    promote_im_to_default(&mut two_kb, "keyboard-gb");
    assert_eq!(two_kb, vec!["keyboard-gb", "keyboard-us", "pinyin"]);

    // All-keyboard list with a trailing engine keeps it after all keyboards.
    let mut all_kb = vec![
        "keyboard-us".to_string(),
        "keyboard-jp".to_string(),
        "mozc".to_string(),
    ];
    promote_im_to_default(&mut all_kb, "mozc");
    assert_eq!(all_kb, vec!["keyboard-us", "keyboard-jp", "mozc"]);

    // "keyboard" (no trailing hyphen) is treated as a non-keyboard engine.
    let mut prefix_edge = vec![
        "keyboard-".to_string(),
        "pinyin".to_string(),
        "keyboard".to_string(),
    ];
    promote_im_to_default(&mut prefix_edge, "keyboard");
    assert_eq!(prefix_edge, vec!["keyboard-", "keyboard", "pinyin"]);

    // Sandwiched keyboard: first non-keyboard slot is index 0.
    let mut sandwiched = vec![
        "pinyin".to_string(),
        "keyboard-us".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut sandwiched, "rime");
    assert_eq!(sandwiched, vec!["rime", "pinyin", "keyboard-us"]);

    // NOTE: Duplicate target IDs are not deduplicated; only the first matching occurrence moves.
    let mut dupes = vec![
        "keyboard-us".to_string(),
        "pinyin".to_string(),
        "rime".to_string(),
        "rime".to_string(),
    ];
    promote_im_to_default(&mut dupes, "rime");
    assert_eq!(dupes, vec!["keyboard-us", "rime", "pinyin", "rime"]);
}
