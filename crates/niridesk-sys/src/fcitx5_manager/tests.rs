//! Unit Tests for `fcitx5_manager` (Bundles, IM Scan, Lossless Patchers & Isolated Presets).

use super::*;
use crate::system_ops::create_unique_stage_dir;
use std::fs;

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
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert!(render_fcitx5_profile_ims("", &["bad\nim".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["../rime".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["-flag".into()], "us").is_err());
    assert!(render_fcitx5_profile_ims("", &["pinyin".into()], "us;bad").is_err());
    for bad_theme in ["evil\nKey=Val", "../etc", "-flag", "a=b", "[Sec]", "a;b"] {
        let bad_ui = Fcitx5UiConfig {
            theme: bad_theme.into(),
            ..Default::default()
        };
        assert!(render_fcitx5_ui_config("", &bad_ui).is_err(), "theme={bad_theme:?}");
    }
    for ch in bidi_all.chars() {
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
