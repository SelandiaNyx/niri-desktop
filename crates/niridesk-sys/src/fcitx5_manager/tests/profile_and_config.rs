//! Unit tests for `fcitx5_manager` bundles, IM scanning, profile/pinyin codecs, presets, and safe writes.
//!
//! - **Owns**: Tests for bundle presets, IM scanning, profile & pinyin/cloudpinyin configs, presets, and symlink guards.
//! - **Does NOT own**: Hotkey/core/classicui/theme/electron flag tests (see `hotkeys_and_theme.rs`).
//! - **Safety boundary**: Zero host mutations; tests operate on isolated temp directories.

use super::super::*;
use crate::system_ops::{SystemOpsError, create_unique_stage_dir};
use std::fs;
use std::os::unix::fs::symlink;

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
fn pinyin_and_cloudpinyin_codecs_preserve_comments_sections_and_normalize_backend() {
    let default_cfg = parse_fcitx5_pinyin_config(None, None, false);
    assert!(!default_cfg.pinyin_available);
    assert!(!default_cfg.cloud_pinyin_enabled);
    assert!(default_cfg.cloud_backend.is_empty());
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
    assert_eq!(c_out,existing_cloud);
    assert!(c_out.contains("[Extra]\nProxy=http://127.0.0.1:8080\n"));

    let injected = Fcitx5PinyinConfig {
        cloud_backend: "evil\nInject=1".into(),
        page_size: 0,
        ..Default::default()
    };
    let (_, c_sanitized) = render_fcitx5_pinyin_configs("", "", &injected).unwrap();
    assert_eq!(c_sanitized, "");
    assert!(render_fcitx5_pinyin_configs("", "", &Fcitx5PinyinConfig{
        cloud_pinyin_enabled:true,..injected.clone()
    }).is_err());
    assert_eq!(injected.sanitized().unwrap().page_size, 3);

    let sectioned_cloud = "# Backend=Ignored\n[CloudPinyin]\nBackend=google\u{202E}\x07\n";
    let parsed_cloud = parse_fcitx5_pinyin_config(None, Some(sectioned_cloud), true);
    assert_eq!(parsed_cloud.cloud_backend, "google");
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
    assert!(matches!(
        set_electron_wayland_ime_flags_in(&cfg, &bak, false),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(!cfg.join("chromium-flags.conf").exists());
    assert!(!cfg.join("chrome-flags.conf").exists());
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
