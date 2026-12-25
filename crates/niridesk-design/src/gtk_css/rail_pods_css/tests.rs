//! Unit tests verifying `rail_pods_css` byte-for-byte parity with the pre-split template,
//! cohesive chunk assembly, and warning-free GTK 4.12 static flattening across all 19 presets
//! × dark/light modes.

use super::{
    RAIL_PODS_AND_TELEM_CSS, calendar, notif_tooltip, power_osd, rail_telemetry,
};
use crate::css_flatten::find_gtk416_css_tokens;
use crate::gtk_css::generate_shell_gtk4_css;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

const EXPECTED_TEMPLATE_LEN: usize = 12_309;
const EXPECTED_TEMPLATE_FNV1A64: u64 = 0xa3d9_6425_f197_a9c3;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn find_unresolved_placeholder(css: &str) -> Option<&str> {
    let bytes = css.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'{'
            && idx + 1 < bytes.len()
            && (bytes[idx + 1].is_ascii_alphabetic() || bytes[idx + 1] == b'_')
            && let Some(end_rel) = css[idx + 1..].find('}')
        {
            return Some(&css[idx..=idx + 1 + end_rel]);
        }
    }
    None
}

#[test]
fn rail_pods_css_matches_presplit_bytes_and_chunk_concat() {
    let mut manual = String::with_capacity(EXPECTED_TEMPLATE_LEN);
    manual.push_str(rail_telemetry::RAIL_TELEMETRY_CSS);
    manual.push_str(notif_tooltip::NOTIF_TOOLTIP_CSS);
    manual.push_str(calendar::CALENDAR_CSS);
    manual.push_str(power_osd::POWER_OSD_CSS);

    assert_eq!(RAIL_PODS_AND_TELEM_CSS, manual);
    assert_eq!(RAIL_PODS_AND_TELEM_CSS.len(), EXPECTED_TEMPLATE_LEN);
    assert_eq!(
        fnv1a64(RAIL_PODS_AND_TELEM_CSS.as_bytes()),
        EXPECTED_TEMPLATE_FNV1A64,
        "RAIL_PODS_AND_TELEM_CSS bytes diverged from pre-split baseline"
    );
    assert_eq!(
        RAIL_PODS_AND_TELEM_CSS.matches("color-mix(").count(),
        1,
        "expected exactly 1 raw color-mix() declaration (.nd-caps-banner) in template"
    );
}

#[test]
fn rail_pods_css_flattened_across_all_presets_has_no_web_or_gtk416_tokens() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let css = generate_shell_gtk4_css(&theme);

            assert!(
                !css.contains("var(--"),
                "preset={} mode={:?} leaked unflattened var(--*)",
                preset.id,
                mode
            );
            assert!(
                !css.contains("color-mix("),
                "preset={} mode={:?} leaked unflattened color-mix()",
                preset.id,
                mode
            );
            assert!(
                !css.contains(":root") && !css.contains("@media"),
                "preset={} mode={:?} leaked Web-only :root/@media rule",
                preset.id,
                mode
            );
            let forbidden = find_gtk416_css_tokens(&css);
            assert!(
                forbidden.is_empty(),
                "preset={} mode={:?} leaked GTK 4.16+/Web CSS tokens: {forbidden:?}",
                preset.id,
                mode
            );
            assert!(
                !css.contains("{{") && !css.contains("}}"),
                "preset={} mode={:?} left unescaped double braces",
                preset.id,
                mode
            );
            assert_eq!(
                find_unresolved_placeholder(&css),
                None,
                "preset={} mode={:?} left unresolved template placeholder",
                preset.id,
                mode
            );
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "preset={} mode={:?} has unbalanced CSS braces",
                preset.id,
                mode
            );
        }
    }
}

#[test]
fn rail_pods_css_sections_present_and_caps_banner_flattened_to_solid_color() {
    let required_selectors = [
        ".nd-rail-divider",
        ".nd-telemetry-pod",
        "button.nd-telemetry-monitor",
        ".nd-controls-pod",
        ".nd-notif-stack-wrap.selected > .nd-notif-card",
        ".nd-rail-tooltip-pill",
        "button.nd-calendar-cell.today.selected",
        ".nd-cal-reminder-row.done",
        "button.nd-power-card.confirming.nd-action-danger",
        ".nd-caps-banner",
        "levelbar.nd-osd-level.overamp block.filled",
    ];

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let css = generate_shell_gtk4_css(&theme);

            for selector in required_selectors {
                assert!(
                    css.contains(selector),
                    "preset={} mode={:?} missing selector {selector}",
                    preset.id,
                    mode
                );
            }

            let banner_start = css.find(".nd-caps-banner {").unwrap_or_else(|| {
                panic!(
                    "preset={} mode={:?} missing .nd-caps-banner block",
                    preset.id, mode
                )
            });
            let banner_rel_end = css[banner_start..].find('}').unwrap_or_else(|| {
                panic!(
                    "preset={} mode={:?} unterminated .nd-caps-banner block",
                    preset.id, mode
                )
            });
            let banner_block = &css[banner_start..=banner_start + banner_rel_end];
            assert!(
                banner_block.contains("background-color: #")
                    || banner_block.contains("background-color: rgb"),
                "preset={} mode={:?} .nd-caps-banner was not flattened to concrete color: {banner_block}",
                preset.id,
                mode
            );
        }
    }
}
