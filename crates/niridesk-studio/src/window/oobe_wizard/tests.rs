//! Unit tests for the OOBE welcome wizard: curated preset lookup integrity and strict
//! single-language (`ZhCn` / `EnUs`) copy compliance across all chrome & shortcut rows.

use niridesk_design::{find_preset, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::steps_readiness_keys::OOBE_SHORTCUTS;
use super::{CURATED_OOBE_PRESETS, OOBE_STEP_COUNT, next_button_label, step_badge_text};

#[test]
fn curated_oobe_presets_all_resolve_in_design_catalog() {
    assert_eq!(CURATED_OOBE_PRESETS.len(), 6);
    for id in CURATED_OOBE_PRESETS {
        let preset = find_preset(id).unwrap_or_else(|| panic!("missing OOBE preset '{id}'"));
        assert_eq!(preset.id, id);
        validate_single_language_copy(UiLocale::ZhCn, preset.label_zh).unwrap();
        validate_single_language_copy(UiLocale::EnUs, preset.label_en).unwrap();
    }
}

#[test]
fn oobe_chrome_and_shortcuts_pass_single_language_audit() {
    assert_eq!(OOBE_SHORTCUTS.len(), 8);
    for loc in UiLocale::ALL {
        let mut samples = vec![
            tr(loc, "欢迎使用 NiriDesk", "Welcome to NiriDesk").to_string(),
            tr(loc, "跳过引导", "Skip").to_string(),
            tr(loc, "上一步", "Back").to_string(),
            tr(
                loc,
                "可随时在系统总览重新打开 · 按 Esc 跳过",
                "Reopen anytime from Overview · Press Esc to skip",
            )
            .to_string(),
            tr(
                loc,
                "选择你偏好的界面语言",
                "Choose Your Display Language",
            )
            .to_string(),
            tr(
                loc,
                "实时预览几何风格与配色主题",
                "Preview Geometry & Theme Live",
            )
            .to_string(),
            tr(
                loc,
                "硬件概览与关键组件就绪检查",
                "Hardware & Readiness Check",
            )
            .to_string(),
            tr(
                loc,
                "核心空间快捷键速览",
                "Core Spatial Shortcuts",
            )
            .to_string(),
            tr(
                loc,
                "欢迎进入 NiriDesk，随时可在系统总览再次打开向导。",
                "Welcome to NiriDesk. You can reopen this guide from Overview anytime.",
            )
            .to_string(),
        ];
        for step in 0..OOBE_STEP_COUNT {
            samples.push(step_badge_text(step, loc));
            samples.push(next_button_label(step, loc).to_string());
        }
        for spec in OOBE_SHORTCUTS {
            samples.push(match loc {
                UiLocale::ZhCn => spec.title_zh.to_string(),
                UiLocale::EnUs => spec.title_en.to_string(),
            });
            samples.push(match loc {
                UiLocale::ZhCn => spec.desc_zh.to_string(),
                UiLocale::EnUs => spec.desc_en.to_string(),
            });
        }
        for s in samples {
            validate_single_language_copy(loc, &s)
                .unwrap_or_else(|e| panic!("OOBE copy violation ({loc}): {s:?} -> {e}"));
        }
    }
}
