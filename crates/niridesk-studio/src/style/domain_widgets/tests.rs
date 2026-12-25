//! Unit tests verifying byte/content parity across the `domain_widgets` submodules and
//! strict GTK 4.12 static flattening compliance (`0 var(--*)`, `0 color-mix()`, `0 :root`,
//! `0 @media`) across all 19 presets × dark/light × 3 structural archetypes.
//!
//! - **Owns**: Unit tests scoped strictly to `style::domain_widgets`.
//! - **Does NOT own**: Full Studio stylesheet tests (`style::tests`).
//! - **Fault-isolation & safety boundaries**: Pure in-memory tests with zero I/O or GTK init.

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, find_gtk416_css_tokens, find_preset,
    flatten_niridesk_css,
};

use super::super::check_css_blacklist;
use super::super::tokens::StyleVars;
use super::{
    append_css, badges_and_telemetry, home_overview, overlays_and_modals, subtabs_and_previews,
};

fn render_flattened(theme: &ResolvedTheme) -> String {
    let vars = StyleVars::from_theme(theme);
    let mut raw = String::with_capacity(24 * 1024);
    append_css(&mut raw, &vars);
    flatten_niridesk_css(&raw, theme)
}

#[test]
fn domain_widgets_flattened_css_has_zero_gtk416_or_web_only_tokens() {
    for preset in niridesk_design::all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile in [
                CornerProfile::ArchitecturalCrisp,
                CornerProfile::SoftTactile,
                CornerProfile::TechnicalChamfer,
            ] {
                for reduced_motion in [false, true] {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, reduced_motion)
                        .with_corner_profile(profile);
                    let flat = render_flattened(&theme);
                    let lower = flat.to_ascii_lowercase();
                    assert!(
                        !lower.contains("var(--"),
                        "var(-- leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    assert!(
                        !lower.contains("color-mix("),
                        "color-mix( leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    assert!(
                        find_gtk416_css_tokens(&flat).is_empty(),
                        "GTK 4.16+ token leaked in {} {mode:?} {profile:?} rm={reduced_motion}",
                        preset.id
                    );
                    let blacklist = check_css_blacklist(&flat);
                    assert!(
                        blacklist.is_empty(),
                        "{} {mode:?} {profile:?} rm={reduced_motion}: {blacklist:?}",
                        preset.id
                    );
                    assert_eq!(
                        flat.matches('{').count(),
                        flat.matches('}').count(),
                        "unbalanced braces in {} {mode:?} {profile:?}",
                        preset.id
                    );
                }
            }
        }
    }
}

#[test]
fn domain_widgets_append_css_matches_submodule_concatenation_and_order() {
    let Some(preset) = find_preset("miku_snow") else {
        panic!("built-in preset miku_snow missing");
    };
    let theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let vars = StyleVars::from_theme(&theme);

    let mut combined = String::new();
    append_css(&mut combined, &vars);

    let mut manual = String::new();
    badges_and_telemetry::append_css(&mut manual, &vars);
    let end_badges = manual.len();
    overlays_and_modals::append_css(&mut manual, &vars);
    let end_overlays = manual.len();
    home_overview::append_css(&mut manual, &vars);
    let end_home = manual.len();
    subtabs_and_previews::append_css(&mut manual, &vars);

    assert_eq!(combined, manual, "facade output drifted from submodule concatenation");
    assert!(!combined.contains("\n\n\n"), "extra blank separator line in domain_widgets CSS");
    assert!(end_badges > 0 && end_overlays > end_badges && end_home > end_overlays);
    assert!(manual.len() > end_home);

    let anchors = [
        ".nd-badge {",
        ".nd-badge-err-card {",
        ".nd-metric-big {",
        ".nd-code-scroll {",
        ".nd-jump-scrim {",
        ".nd-revert-dialog {",
        ".nd-oobe-step-dot.done {",
        ".nd-home-stat-btn,",
        ".nd-autofix-banner.jump-flash {",
        ".nd-onboarding-strip.collapsed {",
        "button.nd-quick-tile.active {",
        ".nd-subtab-bar {",
        ".nd-preview-stage-wrap {",
        ".nd-terminal-preview-body {",
    ];
    let mut prev_pos = 0;
    for anchor in anchors {
        let Some(pos) = combined.find(anchor) else {
            panic!("missing CSS anchor: {anchor}");
        };
        assert!(
            pos >= prev_pos,
            "CSS anchor out of original cascade order: {anchor} ({pos} < {prev_pos})"
        );
        prev_pos = pos;
    }
}

#[test]
fn domain_widgets_flattened_css_respects_archetype_spine_and_reduced_motion() {
    let Some(preset) = find_preset("miku_snow") else {
        panic!("built-in preset miku_snow missing");
    };
    let crisp = preset
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_corner_profile(CornerProfile::ArchitecturalCrisp);
    let soft_rm = preset
        .resolve(ColorMode::Light, EyeCareMode::Comfort, true)
        .with_corner_profile(CornerProfile::SoftTactile);

    let crisp_css = render_flattened(&crisp);
    let soft_css = render_flattened(&soft_rm);

    assert!(crisp_css.contains("border-left: 3px solid"));
    assert!(crisp_css.contains("transform: scale(0.985);"));
    assert!(soft_css.contains("transition: none;"));
    assert!(!soft_css.contains("transform: scale(0.985);"));

    let soft_quick_active = soft_css
        .split("button.nd-quick-tile.active {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or_default();
    assert!(
        !soft_quick_active.contains("border-left:"),
        "SoftTactile must omit vertical side spine on active quick tiles"
    );

    assert_ne!(crisp_css, soft_css, "dark crisp and light soft CSS must differ");
}
