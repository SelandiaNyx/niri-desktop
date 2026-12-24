//! Unit tests for Domain 6 (`performance_gaming`) labels, hero badges, and i18n copy guards.
//!
//! - **What this file owns**: Pure unit assertions covering `subtab_labels`,
//!   `format_perf_hero_badge`, and `format_perf_hero_desc` across `zh_CN` and `en_US`.
//! - **Explicitly does NOT touch**: Never instantiates GTK widgets or probes host hardware.
//! - **Fault-isolation & safety boundaries**: Test-only module compiled under `#[cfg(test)]`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::{format_perf_hero_badge, format_perf_hero_desc, subtab_labels};

#[test]
fn subtab_labels_and_hero_copy_pass_strict_single_language_rules() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (slug, label, _icon) in subtab_labels(loc) {
            assert!(!slug.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, label),
                Ok(()),
                "subtab label failed ({loc:?}): {label:?}"
            );
        }
        for s in [
            tr(loc, "硬件调度、传感器与进程", "KERNEL, SILICON & HARDWARE"),
            tr(loc, "性能与硬件", "Performance & Hardware"),
        ] {
            assert_eq!(validate_single_language_copy(loc, s), Ok(()));
        }
    }
}

#[test]
fn format_perf_hero_badge_reflects_mode_and_auto_state_in_both_locales() {
    let zh_on = format_perf_hero_badge("游戏性能", true, UiLocale::ZhCn);
    assert_eq!(zh_on, "游戏性能 · 自动游戏：开启");
    let zh_off = format_perf_hero_badge("均衡模式", false, UiLocale::ZhCn);
    assert_eq!(zh_off, "均衡模式 · 自动游戏：关闭");

    let en_on = format_perf_hero_badge("Gaming", true, UiLocale::EnUs);
    assert_eq!(en_on, "Gaming · Auto-Gaming: On");
    let en_off = format_perf_hero_badge("Balanced", false, UiLocale::EnUs);
    assert_eq!(en_off, "Balanced · Auto-Gaming: Off");
}

#[test]
fn perf_hero_desc_uses_dynamic_or_universal_gpu_label_and_passes_i18n() {
    for sample in [None, Some(""), Some("AMD Radeon RX 7900 XTX"), Some("Intel Arc B580")] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let desc = format_perf_hero_desc(sample, loc);
            assert!(
                validate_single_language_copy(loc, &desc).is_ok(),
                "invalid hero desc for {sample:?} ({loc:?}): {desc}"
            );
        }
    }
    assert!(format_perf_hero_desc(None, UiLocale::ZhCn).contains("显卡设备"));
    assert!(format_perf_hero_desc(None, UiLocale::EnUs).contains("GPU"));
    assert!(
        format_perf_hero_desc(Some("AMD Radeon RX 7900 XTX"), UiLocale::EnUs)
            .contains("AMD Radeon RX 7900 XTX")
    );
}
