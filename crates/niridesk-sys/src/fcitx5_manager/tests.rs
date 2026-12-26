//! Unit Tests for `fcitx5_manager` (Bundles, IM Scan, Lossless Patchers & Isolated Presets).

use super::*;
use crate::system_ops::{SystemOpsError, create_unique_stage_dir};
use std::fs;
use std::os::unix::fs::symlink;

const BIDI_ALL: &str = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

#[test]
fn bundle_presets_contain_verified_official_packages() {
    for preset in Fcitx5BundlePreset::ALL {
        let pkgs = preset.packages();
        assert!(pkgs.contains(&"fcitx5"));
        assert!(pkgs.contains(&"fcitx5-gtk"));
        assert!(pkgs.contains(&"fcitx5-qt"));
        assert!(pkgs.contains(&"fcitx5-configtool"));
    }
    assert!(
        Fcitx5BundlePreset::ChinesePinyin
            .packages()
            .contains(&"fcitx5-chinese-addons")
    );
    assert!(
        Fcitx5BundlePreset::ChinesePinyin
            .packages()
            .contains(&"fcitx5-pinyin-zhwiki")
    );
    assert!(
        Fcitx5BundlePreset::ChineseRime
            .packages()
            .contains(&"fcitx5-rime")
    );
    assert!(
        Fcitx5BundlePreset::ChineseRime
            .packages()
            .contains(&"rime-luna-pinyin")
    );
    assert!(
        Fcitx5BundlePreset::JapaneseMozc
            .packages()
            .contains(&"fcitx5-mozc")
    );
    assert!(
        Fcitx5BundlePreset::KoreanHangul
            .packages()
            .contains(&"fcitx5-hangul")
    );
}

#[test]
fn scan_available_ims_reads_conf_and_guarantees_keyboard_us() {
    let stage = create_unique_stage_dir("fcitx5-ims").unwrap();
    let missing = scan_available_fcitx5_ims_in(&stage.0.join("does-not-exist"));
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].id, "keyboard-us");

    fs::write(
        stage.0.join("rime.conf"),
        "[InputMethod]\nName=Rime\nName[zh_CN]=中州韵\nLangCode=zh\nAddon=rime\nIcon=fcitx-rime\n",
    )
    .unwrap();
    fs::write(
        stage.0.join("pinyin.conf"),
        "[InputMethod]\nName=Pinyin\nName[zh_CN]=拼音\nLangCode=zh_CN\nAddon=pinyin\n",
    )
    .unwrap();

    let ims = scan_available_fcitx5_ims_in(&stage.0);
    assert_eq!(ims[0].id, "keyboard-us");
    let rime = ims.iter().find(|i| i.id == "rime").unwrap();
    assert_eq!(rime.name_zh_cn.as_deref(), Some("中州韵"));
    assert_eq!(rime.lang_code, "zh");
    assert_eq!(rime.addon, "rime");
    assert_eq!(rime.icon.as_deref(), Some("fcitx-rime"));
    assert!(ims.iter().any(|i| i.id == "pinyin"));
}

#[test]
fn core_and_ui_config_patchers_preserve_unknown_sections_and_keys() {
    let core_existing = "[Hotkey/EnumerateGroupForwardKeys]\n0=Super+space\n\n[Hotkey/TriggerKeys]\n0=Zenkaku_Hankaku\n1=Hangul\n\n[Behavior]\nCustomUnknown=KeepMe\nShareInputState=No\nDefaultPageSize=5\n";
    let core_cfg = Fcitx5CoreConfig {
        trigger_keys: vec!["Control+space".into()],
        share_input_state: Fcitx5ShareInputState::Program,
        page_size: 9,
        preedit_enabled_by_default: true,
        show_im_info_on_focus: false,
        active_by_default: false,
    };
    let core_out = render_fcitx5_core_config(core_existing, &core_cfg).unwrap();
    assert!(core_out.contains("0=Super+space"));
    assert!(core_out.contains("CustomUnknown=KeepMe"));
    assert!(!core_out.contains("Zenkaku_Hankaku"));
    let reparsed_core = parse_fcitx5_core_config(&core_out);
    assert_eq!(reparsed_core, core_cfg);

    let ui_existing = "DarkTheme=my-dark\nTheme=old\nVertical Candidate List=True\n";
    let ui_cfg = Fcitx5UiConfig {
        vertical_candidate_list: false,
        theme: "niridesk".into(),
        font: "JetBrainsMono Nerd Font 11".into(),
        per_screen_dpi: true,
        enable_fractional_scale: true,
        prefer_text_icon: false,
        use_im_lang_for_text: true,
    };
    let ui_out = render_fcitx5_ui_config(ui_existing, &ui_cfg).unwrap();
    assert!(ui_out.contains("DarkTheme=my-dark"));
    assert_eq!(parse_fcitx5_ui_config(&ui_out), ui_cfg);
}

#[test]
fn pinyin_config_roundtrip_preserves_fuzzy_section() {
    let existing_pinyin = "PageSize=5\nCloudPinyinEnabled=False\n\n[Fuzzy]\nC_CH=True\n";
    let existing_cloud = "MinimumPinyinLength=4\nBackend=Google\n";
    let cfg = Fcitx5PinyinConfig {
        pinyin_available: true,
        cloud_pinyin_enabled: true,
        cloud_backend: "Baidu".into(),
        fuzzy_pinyin: true,
        prediction_enabled: true,
        emoji_enabled: false,
        page_size: 8,
    };
    let (p_out, c_out) =
        render_fcitx5_pinyin_configs(existing_pinyin, existing_cloud, &cfg).unwrap();
    assert!(p_out.contains("[Fuzzy]\nC_CH=True"));
    assert!(c_out.contains("MinimumPinyinLength=4"));
    assert!(c_out.contains("Backend=Baidu"));
    let parsed = parse_fcitx5_pinyin_config(Some(&p_out), Some(&c_out), true);
    assert_eq!(parsed, cfg);
}

#[test]
fn profile_writer_always_keeps_keyboard_fallback_and_extra_groups() {
    let existing = "[Groups/0]\nName=默认\nDefault Layout=us\nDefaultIM=rime\n\n[Groups/0/Items/0]\nName=rime\n\n[Groups/1]\nName=Work\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[GroupOrder]\n0=默认\n1=Work\n";
    let out = render_fcitx5_profile_ims(existing, &["pinyin".into()], "us").unwrap();
    assert!(out.contains("Name=默认"));
    assert!(out.contains("Name=keyboard-us"));
    assert!(out.contains("Name=pinyin"));
    assert!(out.contains("DefaultIM=pinyin"));
    assert!(out.contains("[Groups/1]\nName=Work"));
    assert!(out.contains("1=Work"));
    let summary = crate::input_devices::parse_fcitx5_profile(&out);
    assert_eq!(summary.configured_ims, vec!["keyboard-us", "pinyin"]);
}

#[test]
fn electron_wayland_ime_flags_block_is_isolated_and_reversible() {
    let stage = create_unique_stage_dir("fcitx5-electron").unwrap();
    let cfg = stage.0.join("config");
    let bak = stage.0.join("backups");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("electron-flags.conf"),
        "--enable-features=UseOzonePlatform\n--ozone-platform-hint=auto\n",
    )
    .unwrap();

    let on = set_electron_wayland_ime_flags_in(&cfg, &bak, true).unwrap();
    assert!(on.enabled);
    let text_on = fs::read_to_string(cfg.join("electron-flags.conf")).unwrap();
    assert!(text_on.contains("--enable-features=UseOzonePlatform"));
    assert!(text_on.contains(ELECTRON_IME_BEGIN_MARKER));
    assert!(text_on.contains("--enable-wayland-ime"));
    assert!(text_on.contains("--wayland-text-input-version=3"));
    assert!(bak.join("fcitx5_electron-flags_conf").is_dir());

    let off = set_electron_wayland_ime_flags_in(&cfg, &bak, false).unwrap();
    assert!(!off.enabled);
    let text_off = fs::read_to_string(cfg.join("electron-flags.conf")).unwrap();
    assert!(text_off.contains("--enable-features=UseOzonePlatform"));
    assert!(!text_off.contains(ELECTRON_IME_BEGIN_MARKER));
    assert!(!text_off.contains("--enable-wayland-ime"));
}

#[test]
fn ready_preset_and_full_state_work_in_isolated_temp_dirs() {
    let stage = create_unique_stage_dir("fcitx5-preset").unwrap();
    let cfg = stage.0.join("config");
    let bak = stage.0.join("backups");
    let proc_root = stage.0.join("proc");
    let db_root = stage.0.join("pacman-local");
    let im_dir = stage.0.join("inputmethod");
    fs::create_dir_all(&proc_root).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-5.1.12-1")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-rime-5.1.10-1")).unwrap();
    fs::create_dir_all(&im_dir).unwrap();
    fs::write(
        im_dir.join("rime.conf"),
        "[InputMethod]\nName=Rime\nLangCode=zh\nAddon=rime\n",
    )
    .unwrap();

    let (selected, electron) = apply_fcitx5_ready_preset_in(&cfg, &bak, true).unwrap();
    assert_eq!(selected, "rime");
    assert!(electron.enabled);

    let state = probe_fcitx5_full_state_in(&cfg, &proc_root, Some(1000), &db_root, &im_dir);
    assert!(state.installed_packages.fcitx5);
    assert!(state.installed_packages.fcitx5_rime);
    assert_eq!(
        state.diagnostics.profile.configured_ims,
        vec!["keyboard-us", "rime"]
    );
    assert_eq!(state.core.trigger_keys, vec!["Control+space"]);
    assert_eq!(state.core.share_input_state, Fcitx5ShareInputState::Program);
    assert_eq!(state.core.page_size, 7);
    assert_eq!(state.ui.theme, "niridesk");
    assert!(state.ui.per_screen_dpi);
    assert!(state.ui.enable_fractional_scale);
    assert!(state.electron_ime_flags_enabled);
}

#[test]
fn validation_rejects_control_chars_and_invalid_tokens() {
    assert!(render_fcitx5_profile_ims("", &["bad\nim".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["../rime".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["-flag".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["pinyin".into()], "us;bad").is_err());
    for bad_theme in ["evil\nKey=Val", "../etc", "-flag", "a=b", "[Sec]", "a;b"] {
        let bad_ui = Fcitx5UiConfig { theme: bad_theme.into(), ..Default::default() };
        assert!(render_fcitx5_ui_config("", &bad_ui).is_err(), "theme={bad_theme:?}");
    }
    for ch in BIDI_ALL.chars() {
        let bad_ui = Fcitx5UiConfig {
            theme: format!("ok{ch}"),
            ..Default::default()
        };
        assert!(render_fcitx5_ui_config("", &bad_ui).is_err(), "bidi U+{:04X}", ch as u32);
        let bad_core = Fcitx5CoreConfig {
            trigger_keys: vec![format!("Control+space{ch}")],
            ..Default::default()
        };
        assert!(render_fcitx5_core_config("", &bad_core).is_err(), "bidi U+{:04X}", ch as u32);
    }
    let bad_core = Fcitx5CoreConfig {
        trigger_keys: vec!["Control=space".into()],
        ..Default::default()
    };
    assert!(render_fcitx5_core_config("", &bad_core).is_err());

    let poisoned_profile = "[Groups/0]\nName=默认\r\u{202E}\x07\n[Groups/1]\nName=Work\r\x00\n";
    let cleaned = render_fcitx5_profile_ims(poisoned_profile, &["pinyin".into()], "us").unwrap();
    assert!(cleaned.contains("Name=默认\n"));
    assert!(!cleaned.contains('\r') && !cleaned.contains('\0') && !cleaned.contains('\u{202E}'));

    let ui_other_sec = "Font=OldTop\n\n[Custom]\nFont=KeepSectionFont\n";
    let ui_empty_font = Fcitx5UiConfig {
        font: String::new(),
        ..Default::default()
    };
    let ui_out = render_fcitx5_ui_config(ui_other_sec, &ui_empty_font).unwrap();
    assert!(!ui_out.contains("Font=OldTop"));
    assert!(ui_out.contains("[Custom]\nFont=KeepSectionFont"));

    let p_cfg = parse_fcitx5_pinyin_config(None, Some("Backend=Google\u{202E}\x1b\n"), true);
    assert_eq!(p_cfg.cloud_backend, "Google");
}

#[test]
fn profile_last_keyboard_guard_handles_empty_dedup_custom_layout_and_stale_items() {
    let empty_default = render_fcitx5_profile_ims("", &[], "   ").unwrap();
    assert!(empty_default.contains("Name=Default\n"));
    assert!(empty_default.contains("Default Layout=us\n"));
    assert!(empty_default.contains("DefaultIM=keyboard-us\n"));
    assert!(empty_default.contains("[Groups/0/Items/0]\nName=keyboard-us\n"));

    let empty_jp = render_fcitx5_profile_ims("", &[], " jp ").unwrap();
    assert!(empty_jp.contains("Default Layout=jp\n"));
    assert!(empty_jp.contains("DefaultIM=keyboard-jp\n"));
    assert!(empty_jp.contains("[Groups/0/Items/0]\nName=keyboard-jp\n"));

    let dedup_ims = vec!["  pinyin ".into(), String::new(), "   ".into(), "pinyin".into(), "rime".into()];
    let dedup_out = render_fcitx5_profile_ims("", &dedup_ims, "us").unwrap();
    let dedup_sum = crate::input_devices::parse_fcitx5_profile(&dedup_out);
    assert_eq!(
        dedup_sum.configured_ims,
        vec!["keyboard-us", "pinyin", "rime"]
    );
    assert_eq!(dedup_sum.default_im.as_deref(), Some("pinyin"));

    let custom_kbd =
        render_fcitx5_profile_ims("", &["keyboard-de".into(), "mozc".into()], "us").unwrap();
    assert!(!custom_kbd.contains("keyboard-us"));
    let custom_sum = crate::input_devices::parse_fcitx5_profile(&custom_kbd);
    assert_eq!(custom_sum.configured_ims, vec!["keyboard-de", "mozc"]);
    assert_eq!(custom_sum.default_im.as_deref(), Some("mozc"));

    let only_kbd = render_fcitx5_profile_ims("", &["keyboard-fr".into()], "us").unwrap();
    assert!(only_kbd.contains("DefaultIM=keyboard-fr\n"));
    assert!(!only_kbd.contains("keyboard-us"));

    let existing = "[Groups/0]\r\nName=\u{202E}\x07\r\nDefault Layout=us\r\nDefaultIM=rime\r\n\r\n[Groups/0/Items/0]\r\nName=keyboard-us\r\n[Groups/0/Items/1]\r\nName=rime\r\n[Groups/0/Items/2]\r\nName=stale-im\r\n\r\n[Groups/1]\r\n# keep work comment\r\nName=Work\r\nDefault Layout=us\r\nDefaultIM=keyboard-us\r\n[Groups/1/Items/0]\r\nName=keyboard-us\r\n\r\n[GroupOrder]\r\n0=OldDefault\r\n1=Work\r\n2=JP\x00\r\n";
    let patched = render_fcitx5_profile_ims(existing, &["pinyin".into()], "us").unwrap();
    assert!(patched.contains("[Groups/0]\nName=Default\n"));
    assert!(!patched.contains("stale-im"));
    assert!(!patched.contains("Items/2"));
    assert!(patched.contains("# keep work comment\n"));
    assert!(patched.contains("[Groups/1/Items/0]\nName=keyboard-us\n"));
    assert!(patched.contains("0=Default\n1=Work\n2=JP\n"));
    assert!(!patched.contains('\r') && !patched.contains('\0'));
}

#[test]
fn core_config_codec_preserves_comments_unknown_sections_and_numeric_trigger_order() {
    let raw = concat!(
        "# top comment\r\n",
        "[Hotkey/EnumerateForwardKeys]\r\n",
        "0=Super+Tab\r\n",
        "\r\n",
        "[Hotkey/TriggerKeys]\r\n",
        "10=Alt+Shift_L\r\n",
        "2=Shift_L\r\n",
        "0=Control+space\r\n",
        "foo=Ignored\r\n",
        "3=\u{202E}\x07\r\n",
        "\r\n",
        "[Behavior]\r\n",
        "# keep hash comment\r\n",
        "; keep semicolon comment\r\n",
        "UnknownBehavior=Stay\r\n",
        "ShareInputState=PerProgram\r\n",
        "DefaultPageSize=99\r\n",
        "PreeditEnabledByDefault=maybe\r\n",
        "ShowInputMethodInformation=0\r\n",
        "ActiveByDefault=yes\r\n",
        "\r\n",
        "[Hotkey/TriggerKeys]\r\n",
        "0=Hangul\r\n",
        "\r\n",
        "[Behavior/Extra]\r\n",
        "Custom=1\r\n",
    );
    let parsed = parse_fcitx5_core_config(raw);
    assert_eq!(
        parsed.trigger_keys,
        vec!["Hangul", "Shift_L", "Alt+Shift_L"]
    );
    assert_eq!(parsed.share_input_state, Fcitx5ShareInputState::Program);
    assert_eq!(parsed.page_size, 10);
    assert!(parsed.preedit_enabled_by_default);
    assert!(!parsed.show_im_info_on_focus);
    assert!(parsed.active_by_default);

    let rendered = render_fcitx5_core_config(raw, &parsed).unwrap();
    assert_eq!(rendered.matches("[Hotkey/TriggerKeys]").count(), 1);
    assert!(rendered.contains("0=Hangul\n"));
    assert!(!rendered.contains('\r'));
    assert!(rendered.contains("# top comment\n"));
    assert!(rendered.contains("0=Super+Tab\n"));
    assert!(rendered.contains("# keep hash comment\n"));
    assert!(rendered.contains("; keep semicolon comment\n"));
    assert!(rendered.contains("UnknownBehavior=Stay\n"));
    assert!(rendered.contains("[Behavior/Extra]\nCustom=1\n"));
    assert_eq!(parse_fcitx5_core_config(&rendered), parsed);

    let many = Fcitx5CoreConfig {
        trigger_keys: (0..12).map(|i| format!("Super+F{}", i + 1)).collect(),
        share_input_state: Fcitx5ShareInputState::from_fcitx_value("yes"),
        page_size: 1,
        preedit_enabled_by_default: false,
        show_im_info_on_focus: true,
        active_by_default: false,
    };
    let clean_many = many.sanitized().unwrap();
    assert_eq!(clean_many.trigger_keys.len(), 8);
    assert_eq!(clean_many.page_size, 3);
    assert_eq!(clean_many.share_input_state, Fcitx5ShareInputState::All);

    let empty_keys = Fcitx5CoreConfig {
        trigger_keys: vec![String::new(), "   ".into()],
        share_input_state: Fcitx5ShareInputState::from_fcitx_value("unknown"),
        ..Default::default()
    };
    let clean_empty = empty_keys.sanitized().unwrap();
    assert_eq!(clean_empty.trigger_keys, vec!["Control+space"]);
    assert_eq!(clean_empty.share_input_state, Fcitx5ShareInputState::No);

    assert_eq!(Fcitx5HotkeyPreset::from_fcitx_value("Ctrl+space"), Fcitx5HotkeyPreset::CtrlSpace);
    assert_eq!(Fcitx5HotkeyPreset::from_fcitx_value("Super+Space").as_fcitx_value(), "Super+space");
    assert_eq!(Fcitx5HotkeyPreset::from_fcitx_value("Shift_L"), Fcitx5HotkeyPreset::ShiftL);
    assert_eq!(Fcitx5HotkeyPreset::from_fcitx_value("Alt+Shift_L"), Fcitx5HotkeyPreset::AltShiftL);
    assert_eq!(Fcitx5HotkeyPreset::from_fcitx_value("Meta+Z"), Fcitx5HotkeyPreset::Custom("Meta+Z".into()));
    assert_eq!(parse_fcitx5_core_config("[Behavior]\nDefaultPageSize=1\n").page_size, 3);
    assert_eq!(parse_fcitx5_core_config("[Behavior]\nDefaultPageSize=bad\n").page_size, 7);
}

#[test]
fn classicui_codec_preserves_comments_sections_font_escaping_and_section_scope() {
    let raw = concat!(
        "# classicui header\n",
        "; secondary comment\n",
        "DarkTheme=my-dark\n",
        "FontFamily=KeepMe\n",
        "Font = OldSpaced 10\n",
        "Theme=\"niridesk\"\n",
        "Vertical Candidate List=1\n",
        "PerScreenDPI=invalid\n",
        "\n",
        "[Menu]\n",
        "Theme=Shadowed\n",
        "Font=ShadowedFont\n",
    );
    let parsed = parse_fcitx5_ui_config(raw);
    assert_eq!(parsed.theme, "niridesk");
    assert_eq!(parsed.font, "OldSpaced 10");
    assert!(parsed.vertical_candidate_list);
    assert!(parsed.per_screen_dpi);

    let complex_font = "Noto Sans \"Mono\" \\ Test 11".to_string();
    let cfg = Fcitx5UiConfig {
        vertical_candidate_list: false,
        theme: "   ".into(),
        font: complex_font.clone(),
        per_screen_dpi: false,
        enable_fractional_scale: true,
        prefer_text_icon: true,
        use_im_lang_for_text: false,
    };
    let rendered = render_fcitx5_ui_config(raw, &cfg).unwrap();
    assert!(rendered.contains("# classicui header\n"));
    assert!(rendered.contains("; secondary comment\n"));
    assert!(rendered.contains("DarkTheme=my-dark\n"));
    assert!(rendered.contains("FontFamily=KeepMe\n"));
    assert!(rendered.contains("Theme=default\n"));
    assert!(rendered.contains("Font=\"Noto Sans \\\"Mono\\\" \\\\ Test 11\"\n"));
    assert!(rendered.contains("[Menu]\nTheme=Shadowed\nFont=ShadowedFont\n"));

    let menu_pos = rendered.find("[Menu]").unwrap();
    let frac_pos = rendered.find("EnableFractionalScale=True").unwrap();
    assert!(frac_pos < menu_pos);

    let roundtrip = parse_fcitx5_ui_config(&rendered);
    assert_eq!(roundtrip.theme, "default");
    assert_eq!(roundtrip.font, complex_font);
    assert!(!roundtrip.per_screen_dpi);
    assert!(roundtrip.prefer_text_icon);
    assert!(!roundtrip.use_im_lang_for_text);

    let cleared = render_fcitx5_ui_config(raw, &Fcitx5UiConfig::default()).unwrap();
    assert!(!cleared.contains("Font = OldSpaced 10"));
    assert!(cleared.contains("FontFamily=KeepMe\n"));
    assert!(cleared.contains("[Menu]\nTheme=Shadowed\nFont=ShadowedFont\n"));

    assert_eq!(ini_primitives::unquote_fcitx_value(r#""a\nb\""#), r#"a\nb\"#);
    assert_eq!(ini_primitives::unquote_fcitx_value(r#""tail\""#), "tail\\");
    assert_eq!(ini_primitives::unquote_fcitx_value("  plain  "), "plain");
}

#[test]
fn pinyin_and_cloudpinyin_codecs_preserve_comments_sections_and_normalize_backend() {
    let default_cfg = parse_fcitx5_pinyin_config(None, None, false);
    assert!(!default_cfg.pinyin_available);
    assert_eq!(default_cfg.cloud_backend, "Baidu");
    assert_eq!(default_cfg.page_size, 7);

    let existing_pinyin = concat!(
        "# pinyin header\n",
        "[Pinyin]\n",
        "; keep pinyin comment\n",
        "UnknownPinyin=Yes\n",
        "PageSize=2\n",
        "EmojiEnabled=0\n",
        "\n",
        "[Fuzzy]\n",
        "C_CH=True\n",
        "PageSize=99\n",
        "\n",
        "[ForgetWord]\n",
        "0=Control+7\n",
    );
    let existing_cloud = concat!(
        "# cloud header\n",
        "MinimumPinyinLength=4\n",
        "Backend=Google\n",
        "\n",
        "[Extra]\n",
        "Proxy=http://127.0.0.1:8080\n",
    );
    let parsed = parse_fcitx5_pinyin_config(Some(existing_pinyin), Some(existing_cloud), true);
    assert_eq!(parsed.page_size, 3);
    assert!(!parsed.emoji_enabled);
    assert_eq!(parsed.cloud_backend, "Google");

    let cfg = Fcitx5PinyinConfig {
        pinyin_available: true,
        cloud_pinyin_enabled: false,
        cloud_backend: "GOOGLECN".into(),
        fuzzy_pinyin: true,
        prediction_enabled: true,
        emoji_enabled: true,
        page_size: 99,
    };
    let (p_out, c_out) =
        render_fcitx5_pinyin_configs(existing_pinyin, existing_cloud, &cfg).unwrap();
    let fuzzy_pos = p_out.find("[Fuzzy]").unwrap();
    let pred_pos = p_out.find("Prediction=True").unwrap();
    assert!(pred_pos < fuzzy_pos);
    assert!(p_out.contains("# pinyin header\n"));
    assert!(p_out.contains("; keep pinyin comment\n"));
    assert!(p_out.contains("UnknownPinyin=Yes\n"));
    assert!(p_out.contains("PageSize=10\n"));
    assert!(p_out.contains("[Fuzzy]\nC_CH=True\nPageSize=99\n"));
    assert!(p_out.contains("[ForgetWord]\n0=Control+7\n"));
    assert!(c_out.contains("# cloud header\n"));
    assert!(c_out.contains("MinimumPinyinLength=4\n"));
    assert!(c_out.contains("Backend=GoogleCN\n"));
    assert!(c_out.contains("[Extra]\nProxy=http://127.0.0.1:8080\n"));

    let injected = Fcitx5PinyinConfig {
        cloud_backend: "evil\nInject=1".into(),
        page_size: 0,
        ..Default::default()
    };
    let (_, c_sanitized) = render_fcitx5_pinyin_configs("", "", &injected).unwrap();
    assert_eq!(c_sanitized, "Backend=Baidu\n");
    assert_eq!(injected.sanitized().unwrap().page_size, 3);

    let sectioned_cloud = "# Backend=Ignored\n[CloudPinyin]\nBackend=google\u{202E}\x07\n";
    let parsed_cloud = parse_fcitx5_pinyin_config(None, Some(sectioned_cloud), true);
    assert_eq!(parsed_cloud.cloud_backend, "google");
}

#[test]
fn electron_wayland_ime_marker_block_edge_cases_and_unbalanced_safety() {
    let expected_block = format!(
        "{ELECTRON_IME_BEGIN_MARKER}\n--enable-wayland-ime\n--wayland-text-input-version=3\n{ELECTRON_IME_END_MARKER}\n"
    );
    assert_eq!(patch_electron_wayland_ime_flags_text("", true), expected_block);
    assert_eq!(patch_electron_wayland_ime_flags_text("", false), "");

    let sandwiched = format!(
        "--before=1\r\n{ELECTRON_IME_BEGIN_MARKER}\r\n--stale-flag\r\n{ELECTRON_IME_END_MARKER}\r\n--after=2\r\n"
    );
    let replaced = patch_electron_wayland_ime_flags_text(&sandwiched, true);
    assert!(replaced.contains("--before=1\n"));
    assert!(replaced.contains("--after=2\n"));
    assert!(!replaced.contains("--stale-flag"));
    assert!(!replaced.contains('\r'));
    assert_eq!(patch_electron_wayland_ime_flags_text(&replaced, true), replaced);

    let removed = patch_electron_wayland_ime_flags_text(&replaced, false);
    assert_eq!(removed, "--before=1\n--after=2\n");
    assert_eq!(patch_electron_wayland_ime_flags_text(&removed, false), removed);

    let unbalanced = format!("--ozone-platform-hint=auto\n{ELECTRON_IME_BEGIN_MARKER}\n--user-keep=1");
    let safe_off = patch_electron_wayland_ime_flags_text(&unbalanced, false);
    assert_eq!(safe_off, format!("{unbalanced}\n"));
    let safe_on = patch_electron_wayland_ime_flags_text(&unbalanced, true);
    assert!(safe_on.contains("--ozone-platform-hint=auto\n"));
    assert!(safe_on.contains("--user-keep=1\n"));
    assert!(safe_on.ends_with(&expected_block));

    let orphan_end = format!("--keep=1\n{ELECTRON_IME_END_MARKER}\n--keep=2\n");
    assert_eq!(
        patch_electron_wayland_ime_flags_text(&orphan_end, false),
        "--keep=1\n--keep=2\n"
    );

    let stage = create_unique_stage_dir("fcitx5-electron-edge").unwrap();
    let cfg = stage.0.join("config");
    let bak = stage.0.join("backups");
    fs::create_dir_all(&cfg).unwrap();

    let off_missing = set_electron_wayland_ime_flags_in(&cfg, &bak, false).unwrap();
    assert!(!off_missing.enabled);
    assert!(!cfg.join("electron-flags.conf").exists());
    assert_eq!(off_missing.managed_paths.len(), 3);
    assert!(off_missing.managed_paths[0].ends_with("electron-flags.conf"));
    assert!(off_missing.managed_paths[1].ends_with("chromium-flags.conf"));
    assert!(off_missing.managed_paths[2].ends_with("chrome-flags.conf"));

    fs::write(cfg.join("electron-flags.conf"), "--enable-wayland-ime\n").unwrap();
    let partial_flag = probe_electron_wayland_ime_flags_in(&cfg);
    assert!(!partial_flag.electron_flags_enabled);
    assert!(!partial_flag.enabled);

    fs::write(cfg.join("electron-flags.conf"), &expected_block).unwrap();
    let one_file = probe_electron_wayland_ime_flags_in(&cfg);
    assert!(one_file.electron_flags_enabled);
    assert!(!one_file.chromium_flags_enabled);
    assert!(!one_file.chrome_flags_enabled);
    assert!(!one_file.enabled);

    fs::write(cfg.join("chromium-flags.conf"), "").unwrap();
    let _ = set_electron_wayland_ime_flags_in(&cfg, &bak, false).unwrap();
    assert!(!bak.join("fcitx5_chromium-flags_conf").exists());
}

#[test]
fn bidi_control_and_injection_guards_cover_tokens_values_themes_and_triggers() {
    let token_96 = "a".repeat(96);
    let token_97 = "a".repeat(97);
    assert!(ini_primitives::validate_fcitx5_token(&token_96, "id").is_ok());
    assert!(ini_primitives::validate_fcitx5_token(&token_97, "id").is_err());
    assert!(ini_primitives::validate_fcitx5_token("keyboard-us:alt_1.2", "id").is_ok());
    for bad in ["", "-lead", "a..b", "a b", "a/b", "a\\b", "a;b", "a\nb", "中文"] {
        assert!(ini_primitives::validate_fcitx5_token(bad, "id").is_err(), "token={bad:?}");
    }

    let val_160 = "x".repeat(160);
    let val_161 = "x".repeat(161);
    assert!(ini_primitives::validate_fcitx5_value(&val_160, "val").is_ok());
    assert!(ini_primitives::validate_fcitx5_value(&val_161, "val").is_err());
    for ctrl in ['\0', '\n', '\r', '\t', '\x07', '\x1b', '\x7f', '\u{0085}', '\u{009B}'] {
        let s = format!("ok{ctrl}end");
        assert!(ini_primitives::validate_fcitx5_value(&s, "val").is_err());
    }

    assert!(ini_primitives::validate_fcitx5_theme_name("niridesk-dark_v2").is_ok());
    for bad in ["-bad", "a..b", "a/b", "a\\b", "a=b", "[a]", "a;b", "a#b", "a\"b"] {
        assert!(ini_primitives::validate_fcitx5_theme_name(bad).is_err(), "theme={bad:?}");
    }
    assert!(ini_primitives::validate_fcitx5_theme_name(&val_161).is_err());

    assert!(ini_primitives::validate_fcitx5_trigger_key("Control+Shift+ISO_Left_Tab").is_ok());
    assert!(ini_primitives::validate_fcitx5_trigger_key("Super+minus-1").is_ok());
    for bad in ["a=b", "[a]", "a;b", "a#b", "a\\b", "a\"b"] {
        assert!(ini_primitives::validate_fcitx5_trigger_key(bad).is_err(), "key={bad:?}");
    }

    let mixed = format!("  ab{BIDI_ALL}\x07\x1b\u{009B}cd  ");
    assert_eq!(ini_primitives::strip_bidi_and_control(&mixed, 32), "abcd");
    assert_eq!(ini_primitives::strip_bidi_and_control("中文输入法", 7), "中文");

    for t in ["true", "TRUE", " 1 ", "Yes"] {
        assert_eq!(ini_primitives::parse_fcitx_bool(t), Some(true));
    }
    for f in ["false", "False", " 0 ", "NO"] {
        assert_eq!(ini_primitives::parse_fcitx_bool(f), Some(false));
    }
    assert_eq!(ini_primitives::parse_fcitx_bool("maybe"), None);
}

#[test]
fn discovery_theme_im_edge_cases_and_package_bundle_probe() {
    let stage = create_unique_stage_dir("fcitx5-discovery").unwrap();
    let im_dir = stage.0.join("im");
    let user_data = stage.0.join("user-data");
    let sys_themes = stage.0.join("sys-themes");
    let db_root = stage.0.join("pacman-local");
    fs::create_dir_all(&im_dir).unwrap();
    fs::create_dir_all(user_data.join("fcitx5/themes/alpha")).unwrap();
    fs::create_dir_all(user_data.join("fcitx5/themes/no-conf")).unwrap();
    fs::create_dir_all(user_data.join("fcitx5/themes/-bad")).unwrap();
    fs::create_dir_all(user_data.join("fcitx5/themes/bad#name")).unwrap();
    fs::create_dir_all(sys_themes.join("alpha")).unwrap();
    fs::create_dir_all(sys_themes.join("zeta")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-5.1.12-1")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-gtk-5.1.3-1")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-qt-5.1.9-1")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-configtool-5.1.8-1")).unwrap();
    fs::create_dir_all(db_root.join("fcitx5-chinese-addons-5.1.7-1")).unwrap();

    fs::write(im_dir.join("ignore.txt"), "[InputMethod]\nName=Nope\n").unwrap();
    fs::write(im_dir.join("-bad.conf"), "[InputMethod]\nName=Bad\n").unwrap();
    fs::write(im_dir.join("bad..id.conf"), "[InputMethod]\nName=Bad\n").unwrap();
    fs::write(im_dir.join("has space.conf"), "[InputMethod]\nName=Bad\n").unwrap();
    fs::write(
        im_dir.join("keyboard-jp.conf"),
        "[Other]\nName=Wrong\n[InputMethod]\nLangCode=ja\nAddon=keyboard\n",
    )
    .unwrap();
    fs::write(
        im_dir.join("mozc.conf"),
        "[InputMethod]\nName=Mozc\u{202E}\x07\nName[zh_CN]=日文\u{200B}\nLangCode=ja\nAddon=mozc\n",
    )
    .unwrap();
    let outside = stage.0.join("outside.conf");
    fs::write(&outside, "[InputMethod]\nName=SymlinkIm\n").unwrap();
    symlink(&outside, im_dir.join("evil.conf")).unwrap();

    let ims = scan_available_fcitx5_ims_in(&im_dir);
    let ids: Vec<&str> = ims.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["keyboard-jp", "keyboard-us", "mozc"]);
    assert_eq!(ims[0].name, "keyboard-jp");
    assert_eq!(ims[2].name, "Mozc");
    assert_eq!(ims[2].name_zh_cn.as_deref(), Some("日文"));

    fs::write(user_data.join("fcitx5/themes/alpha/theme.conf"), "[Metadata]\n").unwrap();
    fs::write(user_data.join("fcitx5/themes/-bad/theme.conf"), "[Metadata]\n").unwrap();
    fs::write(user_data.join("fcitx5/themes/bad#name/theme.conf"), "[Metadata]\n").unwrap();
    fs::write(sys_themes.join("alpha/theme.conf"), "[Metadata]\n").unwrap();
    fs::write(sys_themes.join("zeta/theme.conf"), "[Metadata]\n").unwrap();
    fs::write(sys_themes.join("plain-file"), "not a dir").unwrap();
    assert_eq!(
        scan_available_fcitx5_themes_in(&user_data, &sys_themes),
        vec!["alpha", "zeta"]
    );

    let empty_pkgs = probe_fcitx5_installed_packages_in(&stage.0.join("missing-db"));
    assert!(empty_pkgs.all_installed.is_empty());
    assert!(!empty_pkgs.is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin));

    let partial = probe_fcitx5_installed_packages_in(&db_root);
    assert!(partial.fcitx5_chinese_addons);
    assert!(!partial.is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin));
    fs::create_dir_all(db_root.join("fcitx5-pinyin-zhwiki-0.2.5-1")).unwrap();
    let complete = probe_fcitx5_installed_packages_in(&db_root);
    assert!(complete.is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin));
    assert!(!complete.is_bundle_installed(Fcitx5BundlePreset::ChineseRime));
}

#[test]
fn save_ops_reject_symlink_targets_and_skip_unchanged_backups() {
    let stage = create_unique_stage_dir("fcitx5-symlink").unwrap();
    let cfg = stage.0.join("config");
    let bak = stage.0.join("backups");
    let secret = stage.0.join("secret.txt");
    fs::create_dir_all(cfg.join("fcitx5/conf")).unwrap();
    fs::write(&secret, "do-not-touch").unwrap();

    symlink(&secret, cfg.join("fcitx5/profile")).unwrap();
    symlink(&secret, cfg.join("fcitx5/config")).unwrap();
    symlink(&secret, cfg.join("fcitx5/conf/classicui.conf")).unwrap();
    symlink(&secret, cfg.join("fcitx5/conf/pinyin.conf")).unwrap();
    symlink(&secret, cfg.join("electron-flags.conf")).unwrap();

    assert!(matches!(
        save_fcitx5_profile_ims_in(&cfg, &bak, &["pinyin".into()], "us"),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        save_fcitx5_core_config_in(&cfg, &bak, &Fcitx5CoreConfig::default()),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        save_fcitx5_ui_config_in(&cfg, &bak, &Fcitx5UiConfig::default()),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        save_fcitx5_pinyin_config_in(&cfg, &bak, &Fcitx5PinyinConfig::default()),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        set_electron_wayland_ime_flags_in(&cfg, &bak, true),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(set_electron_wayland_ime_flags_in(&cfg, &bak, false).is_ok());
    assert_eq!(fs::read_to_string(&secret).unwrap(), "do-not-touch");

    let clean_cfg = stage.0.join("clean-config");
    let clean_bak = stage.0.join("clean-backups");
    let core = Fcitx5CoreConfig::default();
    save_fcitx5_core_config_in(&clean_cfg, &clean_bak, &core).unwrap();
    let updated = Fcitx5CoreConfig {
        page_size: 9,
        ..core
    };
    save_fcitx5_core_config_in(&clean_cfg, &clean_bak, &updated).unwrap();
    let count_after_change = fs::read_dir(clean_bak.join("fcitx5_config"))
        .unwrap()
        .count();
    save_fcitx5_core_config_in(&clean_cfg, &clean_bak, &updated).unwrap();
    let count_after_noop = fs::read_dir(clean_bak.join("fcitx5_config"))
        .unwrap()
        .count();
    assert_eq!(count_after_change, 1);
    assert_eq!(count_after_noop, 1);
}
