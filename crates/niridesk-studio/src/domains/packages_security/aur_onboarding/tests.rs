//! Unit tests verifying single-language copy purity and HTTPS AUR URL validation for
//! `"pkg-aur-onboarding"`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{AurHelperChoice, curated_aur_url_presets};

use super::helpers::{
    format_aur_helper_tile_copy, format_aur_pref_copy, format_aur_status_badge,
    format_toolchain_chip_state, validate_aur_url_input,
};

#[test]
fn aur_onboarding_static_and_formatted_copy_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        for helper in [None, Some("paru"), Some("yay")] {
            let (txt, _) = format_aur_status_badge(helper, loc);
            validate_single_language_copy(loc, &txt)
                .unwrap_or_else(|e| panic!("status badge {txt:?} ({loc}) -> {e}"));
        }

        for ready in [true, false] {
            for is_repo in [true, false] {
                let chip = format_toolchain_chip_state(ready, is_repo, loc);
                validate_single_language_copy(loc, chip)
                    .unwrap_or_else(|e| panic!("chip {chip:?} ({loc}) -> {e}"));
            }
        }

        for choice in [AurHelperChoice::ParuBin, AurHelperChoice::YayBin] {
            let (chip, cap, btn) = format_aur_helper_tile_copy(choice, loc);
            for s in [chip, cap, btn] {
                validate_single_language_copy(loc, s)
                    .unwrap_or_else(|e| panic!("tile {s:?} ({loc}) -> {e}"));
            }
        }

        for idx in 0..4 {
            let (title, sub) = format_aur_pref_copy(idx, loc);
            validate_single_language_copy(loc, title).unwrap();
            validate_single_language_copy(loc, sub).unwrap();
        }

        for preset in curated_aur_url_presets() {
            let lbl = if loc.is_zh() {
                preset.label_zh
            } else {
                preset.label_en
            };
            validate_single_language_copy(loc, lbl)
                .unwrap_or_else(|e| panic!("preset {lbl:?} ({loc}) -> {e}"));
        }

        let err = validate_aur_url_input("http://insecure.example.com", loc).unwrap_err();
        validate_single_language_copy(loc, &err)
            .unwrap_or_else(|e| panic!("url err {err:?} ({loc}) -> {e}"));

        for static_copy in [
            tr(loc, "AUR 社区软件源助手", "AUR Helper Onboarding"),
            tr(
                loc,
                "安装 paru 或 yay 后即可在软件商店与仓库搜索中直接安装社区软件，无需手动拉取源码与构建。",
                "Install paru or yay to unlock AUR search and builds without manual git clone or makepkg.",
            ),
            tr(loc, "刷新状态", "Refresh"),
            tr(loc, "自定义 AUR 镜像源地址", "Custom AUR Endpoint URL"),
            tr(
                loc,
                "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
            ),
            tr(loc, "清空恢复默认", "Clear (Default)"),
            tr(loc, "查看配置文件", "View Config File"),
            tr(loc, "保存助手配置", "Save Helper Options"),
            tr(loc, "安装备用 AUR 助手 (yay)", "Install Secondary Helper (yay)"),
            tr(loc, "安装推荐 AUR 助手 (paru)", "Install Recommended Helper (paru)"),
            tr(
                loc,
                "留空使用官方源，或输入 HTTPS 镜像站完整地址",
                "Leave blank for official AUR, or enter https://...",
            ),
        ] {
            validate_single_language_copy(loc, static_copy)
                .unwrap_or_else(|e| panic!("static {static_copy:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn aur_url_input_validation_accepts_blank_or_https_and_rejects_http() {
    assert_eq!(validate_aur_url_input("   ", UiLocale::ZhCn), Ok(None));
    assert_eq!(
        validate_aur_url_input("https://aur.archlinux.org/", UiLocale::EnUs),
        Ok(Some("https://aur.archlinux.org".to_string()))
    );
    assert!(validate_aur_url_input("http://aur.archlinux.org", UiLocale::ZhCn).is_err());
}
